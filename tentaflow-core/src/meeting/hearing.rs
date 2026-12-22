// ============ File: hearing.rs - Let the bot's own models listen only under a permission Core gives first, and keep account of what they heard. ============

use super::Identity;
use crate::api::openai::types::TranscriptionRequest;
use crate::compliance::governance::{material::Sound, policy};
use crate::db::{repository, DbPool};
use crate::inference::artifact::{Version, Weights};
use crate::services::deploy::required_assets;
use crate::services::runtime::executor::ExecutorError;
use crate::services::runtime::protection::{native_media, Access, Payload};
use anyhow::{anyhow, ensure, Context, Result};
use parking_lot::Mutex;
use std::{
    collections::{BTreeMap, VecDeque},
    path::PathBuf,
    sync::Arc,
    time::{Duration, Instant},
};
use tentaflow_protocol::{HeardSound, HearingModel, HearingOutcome, HearingReply, HearingStep};
use tracing::warn;

/// How long the bot may listen without hearing from Core. It asks again well within this time.
const LEASE: Duration = Duration::from_secs(6);
/// Recognitions kept for turns that are still on their way. The bot queues half as many.
const WAITING: usize = 32;

const VOICE_ACTIVITY: &str = "speech.activity";
const VOICE_ACTIVITY_WEIGHTS: &str = "VAD_MODEL_PATH";
/// The bot's decoder is set to one language and reports none.
pub(super) const RECOGNIZER_LANGUAGE: &str = "pl";

/// The models a bot is started with. It gets only their files and cannot vouch for a version.
#[derive(Debug)]
pub(crate) struct Ears {
    voice: Weights,
    recognizer: Option<Weights>,
}

impl Ears {
    /// Taken before the bot runs, so it cannot have opened anything else.
    pub(super) async fn measure(recognizer: Option<PathBuf>) -> Result<Self> {
        let manifest = super::container::bot_manifest()?;
        let asset = manifest
            .required_assets
            .iter()
            .find(|asset| asset.env_var.as_deref() == Some(VOICE_ACTIVITY_WEIGHTS))
            .context("the bot has no voice activity model")?;
        let assets = crate::paths::engine_assets_dir(&manifest.engine.id);
        let path = required_assets::host_path(&assets, asset)
            .context("invalid voice activity model path")?;
        let ears = tokio::task::spawn_blocking(move || -> Result<Self> {
            Ok(Self {
                voice: Weights::measure(&path).context("voice activity model")?,
                recognizer: recognizer
                    .map(|path| Weights::measure(&path).context("speech recognizer"))
                    .transpose()?,
            })
        })
        .await??;
        ensure!(
            ears.voice
                .version()
                .value
                .eq_ignore_ascii_case(&asset.sha256),
            "the voice activity model is not the one the bot was released with"
        );
        Ok(ears)
    }

    /// The bot asks for the first time once it has loaded everything.
    fn unchanged(&self) -> bool {
        self.voice.unchanged() && self.recognizer.as_ref().map_or(true, Weights::unchanged)
    }
}

/// A model at work, on record since before it got its first sample.
struct Operation {
    id: String,
    model: HearingModel,
    access: Access,
    heard: Option<Sound>,
    task: String,
    run: String,
}

impl Operation {
    fn settle(self, status: &str) -> bool {
        match self.access.settle(status, self.heard.as_ref()) {
            Ok(()) => true,
            Err(error) => {
                warn!(target: "meeting::hearing", %error, "listening could not be accounted for");
                false
            }
        }
    }
}

/// A recognized utterance. The turn that brings it continues its task.
#[derive(Debug)]
pub(crate) struct Recognized {
    id: String,
    sound: Sound,
    pub model: HearingModel,
    pub task: String,
    pub run: String,
}

struct Meeting {
    ears: Ears,
    /// Whether the bot loaded what was measured. Settled when it first asks.
    proven: Option<bool>,
    /// The bot has been let to listen, so the sound it brings may be real.
    admitted: bool,
    seen: Instant,
    watched: bool,
    voice: Option<Operation>,
    utterance: Option<Operation>,
    recognized: VecDeque<Recognized>,
    /// The policy that refused a model. Asking again under it changes nothing and is not recorded
    /// again.
    refused: Option<(HearingModel, i64)>,
}

impl Meeting {
    fn new(ears: Ears) -> Self {
        Self {
            ears,
            proven: None,
            admitted: false,
            seen: Instant::now(),
            watched: false,
            voice: None,
            utterance: None,
            recognized: VecDeque::new(),
            refused: None,
        }
    }

    fn step(&mut self, db: &DbPool, key: &str, step: HearingStep) -> HearingReply {
        self.lapse();
        let granted = |id| HearingReply::Granted {
            id,
            lease_ms: LEASE.as_millis() as u32,
        };
        let outcome = match step {
            HearingStep::Begin { model } => self.begin(db, key, model).map(granted),
            HearingStep::Renew { id, heard } => self.renew(&id, heard).map(|()| granted(id)),
            HearingStep::End { id, outcome, heard } => {
                self.end(&id, outcome, heard).map(|()| HearingReply::Ended)
            }
        };
        outcome.unwrap_or_else(|reason| {
            warn!(target: "meeting::hearing", meeting = %key, %reason, "the bot may not listen");
            HearingReply::Refused
        })
    }

    fn begin(&mut self, db: &DbPool, key: &str, model: HearingModel) -> Result<String> {
        let kind = match model {
            HearingModel::VoiceActivity => {
                // Who asks again has lost the permission, and with it everything open under it.
                self.close("unknown");
                let session = repository::transcripts::get_session_by_meeting_key(db, key)?;
                ensure!(
                    session.is_some_and(|session| session.status != "leaving"),
                    "the meeting is being left"
                );
                VOICE_ACTIVITY
            }
            HearingModel::Recognizer => {
                ensure!(self.voice.is_some(), "the bot is not listening");
                if let Some(abandoned) = self.utterance.take() {
                    abandoned.settle("unknown");
                }
                TranscriptionRequest::KIND
            }
        };
        let who = Identity::of(db, key)?;
        let revision = {
            let conn = db.read()?;
            policy::current(&conn, &who.org)
                .map_err(|_| anyhow!("the data policy cannot be read"))?
                .1
        };
        ensure!(
            self.refused != Some((model, revision)),
            "refused before under the same policy"
        );
        let version = self.version(model)?;
        let node = repository::get_setting(db, repository::LOCAL_NODE_ID_SETTING)?
            .context("unknown local node")?;
        let run = format!("meeting-{}", uuid::Uuid::new_v4());
        let mut ctx = who.context(key);
        if model == HearingModel::Recognizer {
            ctx.lineage.run_id = Some(run.clone());
        }
        let access = match native_media(db, &node, &ctx, kind, model.name(), &version, None) {
            Ok(access) => access,
            Err(error) => {
                // A lost membership or a busy database is no property of the policy.
                if !matches!(
                    error,
                    ExecutorError::Protection("access_denied" | "evidence_unavailable")
                ) {
                    self.refused = Some((model, revision));
                }
                return Err(error.into_anyhow());
            }
        };
        let operation = Operation {
            id: ctx.operation_id,
            model,
            access,
            heard: None,
            task: ctx.lineage.task_id,
            run,
        };
        let id = operation.id.clone();
        match model {
            HearingModel::VoiceActivity => {
                self.admitted = true;
                self.seen = Instant::now();
                self.voice = Some(operation);
            }
            HearingModel::Recognizer => self.utterance = Some(operation),
        }
        Ok(id)
    }

    /// Files that changed while the bot was loading leave it unknown what it runs. The call is
    /// then put on record as one without a version, and refused.
    fn version(&mut self, model: HearingModel) -> Result<Version> {
        let weights = match model {
            HearingModel::VoiceActivity => &self.ears.voice,
            HearingModel::Recognizer => self
                .ears
                .recognizer
                .as_ref()
                .context("the bot was given no recognizer")?,
        };
        let proven = *self.proven.get_or_insert_with(|| self.ears.unchanged());
        Ok(if proven {
            weights.version().clone()
        } else {
            Version {
                value: "unresolved".into(),
                source: "unresolved",
            }
        })
    }

    fn renew(&mut self, id: &str, heard: HeardSound) -> Result<()> {
        let voice = self
            .voice
            .as_mut()
            .filter(|voice| voice.id == id)
            .context("unknown operation")?;
        if let Some(sound) = Sound::told(heard.samples, heard.sha256) {
            voice.heard = Some(sound);
        }
        let revoked = [self.voice.as_ref(), self.utterance.as_ref()]
            .into_iter()
            .flatten()
            .find_map(|operation| operation.access.recheck().err());
        if let Some(error) = revoked {
            self.close("cancelled");
            return Err(error.into_anyhow());
        }
        self.seen = Instant::now();
        Ok(())
    }

    fn end(&mut self, id: &str, outcome: HearingOutcome, heard: HeardSound) -> Result<()> {
        let of = |operation: &Option<Operation>| operation.as_ref().is_some_and(|o| o.id == id);
        let utterance = of(&self.utterance);
        let mut operation = if utterance {
            self.utterance.take()
        } else if of(&self.voice) {
            // An utterance never outlives the listening it comes from.
            if let Some(cut) = self.utterance.take() {
                cut.settle("cancelled");
            }
            self.voice.take()
        } else {
            None
        }
        .context("unknown operation")?;
        operation.heard = Sound::told(heard.samples, heard.sha256);
        let status = match outcome {
            HearingOutcome::Completed => "completed",
            HearingOutcome::Failed => "failed",
            HearingOutcome::Discarded => "cancelled",
        };
        let recognized = match (utterance, outcome, &operation.heard) {
            (true, HearingOutcome::Completed, Some(sound)) => Some(Recognized {
                id: operation.id.clone(),
                sound: sound.clone(),
                model: operation.model,
                task: operation.task.clone(),
                run: operation.run.clone(),
            }),
            _ => None,
        };
        // The work is done and goes on record as such. What came out of it is used only if it
        // still may be.
        let allowed = operation.access.recheck();
        ensure!(operation.settle(status), "not on record");
        allowed.map_err(ExecutorError::into_anyhow)?;
        if let Some(recognized) = recognized {
            if self.recognized.len() == WAITING {
                self.recognized.pop_front();
            }
            self.recognized.push_back(recognized);
        }
        Ok(())
    }

    fn close(&mut self, status: &str) {
        for operation in [self.utterance.take(), self.voice.take()]
            .into_iter()
            .flatten()
        {
            operation.settle(status);
        }
    }

    /// Core cannot tell what became of listening it no longer hears about. The bot stops by itself
    /// at the same time, counted from an earlier moment.
    fn lapse(&mut self) {
        if self.voice.is_some() && self.seen.elapsed() > LEASE {
            self.close("unknown");
        }
    }

    fn claim(&mut self, id: Option<&str>, pcm: &[u8]) -> Result<Option<Recognized>, &'static str> {
        if !self.admitted {
            return Err("the bot had no permission to listen");
        }
        match (id, &self.ears.recognizer) {
            (None, None) => Ok(None),
            (Some(id), Some(_)) => {
                let place = self.recognized.iter().position(|done| done.id == id);
                let done = place
                    .and_then(|place| self.recognized.remove(place))
                    .ok_or("the recognition is not on record")?;
                if done.sound != Sound::of(pcm) {
                    return Err("another sound was recognized");
                }
                Ok(Some(done))
            }
            (None, Some(_)) => Err("the sound was not recognized"),
            (Some(_), None) => Err("the bot was given no recognizer"),
        }
    }
}

/// Meetings whose bot was started by this process. A bot of another one gets no permission.
static MEETINGS: Mutex<BTreeMap<String, Arc<Mutex<Meeting>>>> = Mutex::new(BTreeMap::new());

fn find(key: &str) -> Option<Arc<Mutex<Meeting>>> {
    MEETINGS.lock().get(key).cloned()
}

/// Expects a bot. Called before it runs.
pub(super) fn expect(key: &str, ears: Ears) {
    let meeting = Arc::new(Mutex::new(Meeting::new(ears)));
    MEETINGS.lock().insert(key.to_owned(), meeting);
}

/// The bot is gone. What it left open ended in a way nobody saw.
pub(super) fn forget(key: &str) {
    let meeting = MEETINGS.lock().remove(key);
    if let Some(meeting) = meeting {
        meeting.lock().close("unknown");
    }
}

/// What the bot's recognizer did with the sound of a turn, if the bot has one. Each recognition
/// serves one turn.
pub(super) async fn claim(
    key: &str,
    id: Option<String>,
    pcm: Vec<u8>,
) -> Result<Option<Recognized>, &'static str> {
    let meeting = find(key).ok_or("the bot had no permission to listen")?;
    tokio::task::spawn_blocking(move || meeting.lock().claim(id.as_deref(), &pcm))
        .await
        .unwrap_or(Err("the recognition cannot be read"))
}

/// Takes one step of a bot that `lookup_owned_session` has tied to the meeting.
pub(crate) async fn step(db: &DbPool, key: &str, step: HearingStep) -> HearingReply {
    let Some(meeting) = find(key) else {
        return HearingReply::Refused;
    };
    let (db, key, state) = (db.clone(), key.to_owned(), meeting.clone());
    let taken = tokio::task::spawn_blocking(move || {
        let mut state = state.lock();
        let reply = state.step(&db, &key, step);
        let watch = state.voice.is_some() && !state.watched;
        state.watched |= watch;
        (reply, watch)
    })
    .await;
    match taken {
        Ok((reply, watch)) => {
            if watch {
                tokio::spawn(watch_over(meeting));
            }
            reply
        }
        Err(_) => HearingReply::Refused,
    }
}

/// Closes what a silent bot left open, for as long as there is something to close.
async fn watch_over(meeting: Arc<Mutex<Meeting>>) {
    loop {
        tokio::time::sleep(LEASE / 6).await;
        let state = meeting.clone();
        let open = tokio::task::spawn_blocking(move || {
            let mut state = state.lock();
            state.lapse();
            state.watched = state.voice.is_some();
            state.watched
        });
        if !open.await.unwrap_or(false) {
            return;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::compliance::governance::digest;

    const KEY: &str = "meeting";
    const PCM: [u8; 4] = [1, 0, 2, 0];

    struct Room {
        db: DbPool,
        meeting: Meeting,
        files: tempfile::TempDir,
    }

    impl Room {
        /// The meeting of someone who belongs to two organizations and sent the bot in `org-b`.
        fn new() -> Self {
            let files = tempfile::tempdir().unwrap();
            let weights = |name: &str| {
                let path = files.path().join(name);
                std::fs::write(&path, name).unwrap();
                Weights::measure(&path).unwrap()
            };
            let meeting = Meeting::new(Ears {
                voice: weights("voice"),
                recognizer: Some(weights("recognizer")),
            });
            let db = crate::db::init(std::path::Path::new(":memory:")).unwrap();
            let session =
                repository::transcripts::get_or_create_session(&db, KEY, None, None).unwrap();
            db.write()
                .unwrap()
                .execute_batch(&format!(
                    "INSERT OR REPLACE INTO settings(key,value) VALUES ('sync_local_node_id','node');
                     INSERT INTO user_accounts(id,username,password_hash) VALUES ('u','Owner','x');
                     INSERT INTO organizations(org_id,name,slug,status,created_at)
                       VALUES ('org-b','B','b','active','2026-01-01T00:00:00Z');
                     INSERT INTO org_memberships(org_id,user_id,role_id,granted_at,granted_by)
                       SELECT o.org_id,'u',r.role_id,'2026-01-01T00:00:00Z','test'
                       FROM organizations o JOIN roles r ON r.name='dpo';
                     UPDATE meeting_sessions SET owner_user_id='u';
                     INSERT INTO meeting_note_exports(session_id,org_id,note_id)
                       VALUES ({session},'org-b','note');"
                ))
                .unwrap();
            Self { db, meeting, files }
        }

        fn policy(&self, mode: &str, revision: i64) {
            self.db
                .write()
                .unwrap()
                .execute(
                    "INSERT OR REPLACE INTO compliance_data_policy
                       (org_id,enforcement,revision,actor_id,changed_at)
                     VALUES ('org-b',?1,?2,'u','2026-01-01T00:00:00Z')",
                    rusqlite::params![mode, revision],
                )
                .unwrap();
        }

        fn begin(&mut self, model: HearingModel) -> Option<String> {
            match self
                .meeting
                .step(&self.db, KEY, HearingStep::Begin { model })
            {
                HearingReply::Granted { id, .. } => Some(id),
                _ => None,
            }
        }

        fn renew(&mut self, id: &str) -> HearingReply {
            let (id, heard) = (id.to_owned(), heard());
            self.meeting
                .step(&self.db, KEY, HearingStep::Renew { id, heard })
        }

        fn end(&mut self, id: &str, outcome: HearingOutcome) -> HearingReply {
            let (id, heard) = (id.to_owned(), heard());
            let step = HearingStep::End { id, outcome, heard };
            self.meeting.step(&self.db, KEY, step)
        }

        /// Every call on record: what for, how it ended, where the version is from, for whom and
        /// how many sounds it names.
        fn record(&self) -> Vec<String> {
            let conn = self.db.read().unwrap();
            let mut rows = conn
                .prepare(
                    "SELECT o.kind||' '||a.status||' '||a.version_source||' '||a.org_id||' '||
                       (SELECT count(*) FROM ml_job_inputs i WHERE i.attempt_id=a.attempt_id)
                     FROM ml_job_attempts a
                     JOIN ml_job_operations o USING(org_id,task_id,operation_id) ORDER BY a.rowid",
                )
                .unwrap();
            let rows = rows.query_map([], |r| r.get(0)).unwrap();
            rows.map(Result::unwrap).collect()
        }
    }

    fn heard() -> HeardSound {
        HeardSound {
            samples: 2,
            sha256: digest(&PCM),
        }
    }

    #[test]
    fn a_model_is_on_record_before_it_listens_and_its_words_serve_one_turn() {
        let mut room = Room::new();
        assert_eq!(room.begin(HearingModel::Recognizer), None);
        assert!(room.record().is_empty());

        room.begin(HearingModel::VoiceActivity).unwrap();
        let first = room.begin(HearingModel::Recognizer).unwrap();
        assert_eq!(
            room.record(),
            [
                "speech.activity prepared sha256 org-b 0",
                "speech.transcription prepared sha256 org-b 0"
            ]
        );
        assert!(room.meeting.claim(Some(&first), &PCM).is_err());
        assert_eq!(
            room.end(&first, HearingOutcome::Completed),
            HearingReply::Ended
        );
        assert!(room.meeting.claim(None, &PCM).is_err());
        let done = room.meeting.claim(Some(&first), &PCM).unwrap().unwrap();
        assert_eq!(done.model, HearingModel::Recognizer);
        assert!(room.meeting.claim(Some(&first), &PCM).is_err());

        let other = room.begin(HearingModel::Recognizer).unwrap();
        room.end(&other, HearingOutcome::Completed);
        assert!(room.meeting.claim(Some(&other), &[9, 9]).is_err());

        let dropped = room.begin(HearingModel::Recognizer).unwrap();
        room.end(&dropped, HearingOutcome::Discarded);
        assert!(room.meeting.claim(Some(&dropped), &PCM).is_err());
        assert_eq!(
            room.record()[1..],
            [
                "speech.transcription completed sha256 org-b 1",
                "speech.transcription completed sha256 org-b 1",
                "speech.transcription cancelled sha256 org-b 1"
            ]
        );
    }

    #[test]
    fn a_policy_that_changes_during_the_meeting_ends_the_listening() {
        let mut room = Room::new();
        let voice = room.begin(HearingModel::VoiceActivity).unwrap();
        let utterance = room.begin(HearingModel::Recognizer).unwrap();
        assert!(matches!(room.renew(&voice), HearingReply::Granted { .. }));

        room.policy("strict", 1);
        assert_eq!(room.renew(&voice), HearingReply::Refused);
        assert_eq!(
            room.end(&utterance, HearingOutcome::Completed),
            HearingReply::Refused
        );
        // The bot keeps asking. One refusal per policy is on record.
        assert_eq!(room.begin(HearingModel::VoiceActivity), None);
        assert_eq!(room.begin(HearingModel::VoiceActivity), None);
        assert_eq!(
            room.record(),
            [
                "speech.activity cancelled sha256 org-b 1",
                "speech.transcription cancelled sha256 org-b 0",
                "speech.activity rejected sha256 org-b 0"
            ]
        );

        room.policy("local", 2);
        assert!(room.begin(HearingModel::VoiceActivity).is_some());
    }

    #[test]
    fn a_bot_that_went_silent_has_to_ask_again() {
        let mut room = Room::new();
        let voice = room.begin(HearingModel::VoiceActivity).unwrap();
        room.meeting.seen -= LEASE * 2;
        assert_eq!(room.renew(&voice), HearingReply::Refused);
        assert_eq!(room.record(), ["speech.activity unknown sha256 org-b 0"]);
    }

    #[test]
    fn weights_that_changed_while_the_bot_loaded_are_refused() {
        let mut room = Room::new();
        std::fs::write(room.files.path().join("voice"), "another").unwrap();
        assert_eq!(room.begin(HearingModel::VoiceActivity), None);
        assert_eq!(
            room.record(),
            ["speech.activity rejected unresolved org-b 0"]
        );
        assert!(room.meeting.claim(None, &PCM).is_err());
    }
}
