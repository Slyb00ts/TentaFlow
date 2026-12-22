// ============ File: hearing.rs - Listen only while Core allows it, and tell Core what was heard ============

use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::Result;
use parking_lot::Mutex;
use sha2::{Digest, Sha256};
use tentaflow_protocol::{HeardSound, HearingModel, HearingOutcome, HearingReply, HearingStep};
use tokio::sync::oneshot;
use tokio::task::JoinHandle;
use tokio::time::{sleep, timeout};

use crate::quic_server::RouterClient;

/// Core refused. It may allow it later, once its data policy changes.
const RETRY: Duration = Duration::from_secs(15);
/// Core cannot be reached.
const RECONNECT: Duration = Duration::from_millis(500);
/// Core answers from its own database. Past this it hangs.
const ANSWER: Duration = Duration::from_secs(5);

type Router = Arc<tokio::sync::Mutex<Option<Arc<RouterClient>>>>;

/// How much a model was given, and its digest. The sound itself is not kept.
#[derive(Clone, Default)]
struct Heard {
    samples: u64,
    digest: Sha256,
}

impl Heard {
    fn add(&mut self, samples: &[i16]) {
        self.samples += samples.len() as u64;
        self.digest.update(bytemuck::cast_slice::<i16, u8>(samples));
    }

    fn told(self) -> HeardSound {
        HeardSound {
            samples: self.samples,
            sha256: hex::encode(self.digest.finalize()),
        }
    }
}

/// What Core has given the bot to listen under.
struct Lease {
    id: String,
    until: Instant,
    heard: Heard,
    failed: bool,
}

#[derive(Default)]
struct State {
    lease: Option<Lease>,
    /// Counts the permissions. What was collected under one is not used under another.
    permission: u64,
}

impl State {
    fn grant(&mut self, id: String, until: Instant) {
        self.permission += 1;
        self.lease = Some(Lease {
            id,
            until,
            heard: Heard::default(),
            failed: false,
        });
    }

    /// The lease, unless its time has run out.
    fn live(&mut self) -> Option<&mut Lease> {
        self.lease.take_if(|lease| lease.until <= Instant::now());
        self.lease.as_mut()
    }
}

/// An utterance that the recognizer may take in.
pub struct Utterance {
    id: String,
    permission: u64,
    heard: Heard,
}

#[derive(Clone)]
pub struct Hearing {
    state: Arc<Mutex<State>>,
    router: Router,
}

/// The listening of one meeting.
pub struct Listening {
    stop: oneshot::Sender<()>,
    task: JoinHandle<()>,
}

impl Listening {
    /// Ends it and gives Core the account.
    pub async fn stop(self) {
        let _ = self.stop.send(());
        if let Err(e) = self.task.await {
            tracing::error!("Listening task failed: {e}");
        }
    }
}

impl Hearing {
    pub fn new(router: Router) -> Self {
        Self {
            state: Arc::default(),
            router,
        }
    }

    /// Asks Core for the permission and keeps it for as long as Core renews it.
    pub fn start(&self) -> Listening {
        let (stop, stopped) = oneshot::channel();
        let hearing = self.clone();
        Listening {
            stop,
            task: tokio::spawn(async move { hearing.keep(stopped).await }),
        }
    }

    /// Counts a chunk of the meeting's audio in, if the voice activity model may have it. The
    /// number names the permission.
    pub fn admit(&self, samples: &[i16]) -> Option<u64> {
        let mut state = self.state.lock();
        state.live()?.heard.add(samples);
        Some(state.permission)
    }

    /// The voice activity model could not process what it was given.
    pub fn failed(&self) {
        if let Some(lease) = self.state.lock().live() {
            lease.failed = true;
        }
    }

    /// Asks Core to let the recognizer have an utterance.
    pub async fn begin_utterance(&self) -> Option<Utterance> {
        let permission = {
            let mut state = self.state.lock();
            state.live()?;
            state.permission
        };
        let client = self.client().await?;
        let begin = HearingStep::Begin {
            model: HearingModel::Recognizer,
        };
        match ask(&client, begin).await {
            Ok(HearingReply::Granted { id, .. }) => Some(Utterance {
                id,
                permission,
                heard: Heard::default(),
            }),
            Ok(_) => {
                tracing::warn!("Core does not let the recognizer listen");
                None
            }
            Err(e) => {
                tracing::warn!("Core did not answer for the recognizer: {e:#}");
                None
            }
        }
    }

    /// Counts samples of the utterance in, if the recognizer may still have them.
    pub fn admit_to(&self, utterance: &mut Utterance, samples: &[i16]) -> bool {
        let mut state = self.state.lock();
        let allowed = state.live().is_some() && state.permission == utterance.permission;
        if allowed {
            utterance.heard.add(samples);
        }
        allowed
    }

    /// Gives Core the account of an utterance. The words may be used only under the returned id.
    pub async fn end_utterance(
        &self,
        utterance: Utterance,
        outcome: HearingOutcome,
    ) -> Option<String> {
        let client = self.client().await?;
        let end = HearingStep::End {
            id: utterance.id.clone(),
            outcome,
            heard: utterance.heard.told(),
        };
        match ask(&client, end).await {
            Ok(HearingReply::Ended) => Some(utterance.id),
            Ok(_) => {
                tracing::warn!("Core withdrew the permission for an utterance");
                None
            }
            Err(e) => {
                tracing::warn!("Core did not take the end of an utterance: {e:#}");
                None
            }
        }
    }

    async fn client(&self) -> Option<Arc<RouterClient>> {
        self.router.lock().await.clone()
    }

    async fn keep(&self, mut stopped: oneshot::Receiver<()>) {
        loop {
            let client = self.client().await;
            let wait = match &client {
                Some(client) => self.renew(client).await,
                None => RECONNECT,
            };
            let gone = async {
                if let Some(client) = &client {
                    client.closed().await;
                }
            };
            tokio::select! {
                _ = &mut stopped => break,
                () = gone => {
                    self.state.lock().lease = None;
                    sleep(RECONNECT).await;
                }
                () = sleep(wait) => {}
            }
        }
        self.finish().await;
    }

    /// Renews the permission or asks for a new one. Returns when to ask again.
    async fn renew(&self, client: &RouterClient) -> Duration {
        let held = self
            .state
            .lock()
            .live()
            .map(|lease| (lease.id.clone(), lease.heard.clone()));
        if let Some((id, heard)) = held {
            let asked = Instant::now();
            let heard = heard.told();
            match ask(client, HearingStep::Renew { id, heard }).await {
                Ok(HearingReply::Granted { lease_ms, .. }) => {
                    let lease = Duration::from_millis(lease_ms.into());
                    if let Some(held) = self.state.lock().live() {
                        held.until = asked + lease;
                    }
                    return lease / 3;
                }
                Ok(_) => {
                    tracing::warn!("Core withdrew the permission to listen");
                    self.state.lock().lease = None;
                }
                // The lease runs out by itself unless Core answers in time.
                Err(e) => {
                    tracing::warn!("Core did not renew the permission to listen: {e:#}");
                    return RECONNECT;
                }
            }
        }
        let asked = Instant::now();
        let begin = HearingStep::Begin {
            model: HearingModel::VoiceActivity,
        };
        match ask(client, begin).await {
            Ok(HearingReply::Granted { id, lease_ms }) => {
                let lease = Duration::from_millis(lease_ms.into());
                self.state.lock().grant(id, asked + lease);
                tracing::info!("Core lets the bot listen");
                lease / 3
            }
            Ok(_) => {
                tracing::warn!("Core does not let the bot listen");
                RETRY
            }
            Err(e) => {
                tracing::warn!("Core did not answer whether the bot may listen: {e:#}");
                RECONNECT
            }
        }
    }

    async fn finish(&self) {
        let Some(lease) = self.state.lock().lease.take() else {
            return;
        };
        let Some(client) = self.client().await else {
            return;
        };
        let end = HearingStep::End {
            id: lease.id,
            outcome: if lease.failed {
                HearingOutcome::Failed
            } else {
                HearingOutcome::Completed
            },
            heard: lease.heard.told(),
        };
        match ask(&client, end).await {
            Ok(HearingReply::Ended) => {}
            Ok(_) => tracing::warn!("Core had already closed the listening"),
            Err(e) => tracing::warn!("Core did not take the end of listening: {e:#}"),
        }
    }
}

async fn ask(client: &RouterClient, step: HearingStep) -> Result<HearingReply> {
    timeout(ANSWER, client.hearing(step)).await?
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hearing() -> Hearing {
        Hearing::new(Router::default())
    }

    #[test]
    fn nothing_is_heard_without_a_live_permission_and_none_carries_over() {
        let hearing = hearing();
        let sound = [1i16; 8];
        assert_eq!(hearing.admit(&sound), None);

        let until = Instant::now() + Duration::from_secs(60);
        hearing.state.lock().grant("a".into(), until);
        let first = hearing.admit(&sound).unwrap();
        let mut utterance = Utterance {
            id: "u".into(),
            permission: first,
            heard: Heard::default(),
        };
        assert!(hearing.admit_to(&mut utterance, &sound));

        hearing.state.lock().live().unwrap().until = Instant::now();
        assert_eq!(hearing.admit(&sound), None);
        assert!(!hearing.admit_to(&mut utterance, &sound));

        hearing.state.lock().grant("b".into(), until);
        assert_ne!(hearing.admit(&sound), Some(first));
        assert!(!hearing.admit_to(&mut utterance, &sound));
        assert_eq!(utterance.heard.samples, 8);
    }

    #[test]
    fn the_account_names_the_bytes_that_core_gets() {
        let mut heard = Heard::default();
        heard.add(&[1, -2]);
        heard.add(&[300]);
        let whole = Sha256::digest([1u8, 0, 0xfe, 0xff, 0x2c, 0x01]);
        let told = heard.told();
        assert_eq!((told.samples, told.sha256), (3, hex::encode(whole)));
    }
}
