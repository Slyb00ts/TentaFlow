// ============ File: nemotron.rs - Local streaming recognition off the capture loop ============
use anyhow::{ensure, Context, Result};
use std::process::Stdio;
use std::time::Duration;
use tentaflow_protocol::{HearingModel, HearingOutcome};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader, Lines};
use tokio::process::{ChildStdin, ChildStdout};
use tokio::sync::{mpsc, oneshot};
use tokio::time::timeout;

use crate::hearing::Hearing;

/// What was said in a segment, and the operation Core has it on record under.
pub struct Recognition {
    pub id: String,
    pub text: String,
}

pub type Transcript = oneshot::Receiver<Recognition>;

enum Step {
    Listen {
        first: bool,
        samples: Vec<i16>,
        finish: Option<oneshot::Sender<Recognition>>,
    },
    /// The segment was dropped.
    Discard,
}

pub struct Decoder {
    tx: mpsc::Sender<Step>,
    sent: usize,
}

impl Decoder {
    pub async fn start(hearing: Hearing) -> Result<Option<Self>> {
        let Some(path) = std::env::var_os("TENTAFLOW_NEMOTRON_MLX") else {
            return Ok(None);
        };
        let mut child = tokio::process::Command::new("uv")
            .args([
                "run",
                "--no-project",
                "--python",
                "3.12",
                "--with",
                "mlx-audio==0.6.12",
                "--with",
                "mlx==0.33.0",
                "--with",
                "scipy==1.17.1",
                "--with",
                "soundfile==0.14.0",
                "python",
                "-I",
                "-u",
                "-c",
                include_str!("nemotron.py"),
            ])
            .arg(path)
            .env_remove("BOT_SECRET_KEY_HEX")
            .env_remove("MEETING_URL")
            .env("HF_HUB_OFFLINE", "1")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .context("Starting Nemotron MLX with uv")?;
        let mut input = child.stdin.take().context("missing decoder stdin")?;
        let mut output =
            BufReader::new(child.stdout.take().context("missing decoder stdout")?).lines();
        ensure!(
            timeout(Duration::from_secs(60), output.next_line())
                .await??
                .as_deref()
                == Some("ready"),
            "Nemotron failed to load"
        );
        tracing::info!(
            model = HearingModel::Recognizer.name(),
            "Streaming STT ready"
        );
        let (tx, mut rx) = mpsc::channel::<Step>(64);
        tokio::spawn(async move {
            // What the recognizer has begun, by the permission that Core gave for it.
            let mut open = None;
            while let Some(step) = rx.recv().await {
                let Step::Listen {
                    first,
                    samples,
                    finish,
                } = step
                else {
                    if let Some(dropped) = open.take() {
                        hearing
                            .end_utterance(dropped, HearingOutcome::Discarded)
                            .await;
                    }
                    continue;
                };
                if first {
                    if let Some(dropped) = open.take() {
                        hearing
                            .end_utterance(dropped, HearingOutcome::Discarded)
                            .await;
                    }
                    open = hearing.begin_utterance().await;
                }
                // Without a permission the segment ends unrecognized: `finish` is dropped here.
                let Some(mut utterance) = open.take() else {
                    continue;
                };
                if !hearing.admit_to(&mut utterance, &samples) {
                    hearing
                        .end_utterance(utterance, HearingOutcome::Discarded)
                        .await;
                    continue;
                }
                let exchange = exchange(&mut input, &mut output, first, &samples, finish.is_some());
                let failure = match timeout(Duration::from_secs(15), exchange).await {
                    Ok(Ok(None)) => {
                        open = Some(utterance);
                        continue;
                    }
                    Ok(Ok(Some(text))) => {
                        let recorded = hearing
                            .end_utterance(utterance, HearingOutcome::Completed)
                            .await;
                        if let (Some(id), Some(finish)) = (recorded, finish) {
                            let _ = finish.send(Recognition { id, text });
                        }
                        continue;
                    }
                    Ok(Err(e)) => format!("{e:#}"),
                    Err(_) => "stalled".to_owned(),
                };
                tracing::error!(%failure, "Nemotron failed");
                hearing
                    .end_utterance(utterance, HearingOutcome::Failed)
                    .await;
                break;
            }
            let _ = child.kill().await;
        });
        Ok(Some(Self { tx, sent: 0 }))
    }

    pub fn reset(&mut self) {
        // With a full queue the next segment, or the end of the listening, closes this one.
        if std::mem::take(&mut self.sent) > 0 {
            let _ = self.tx.try_send(Step::Discard);
        }
    }

    pub fn feed(&mut self, speech: &[i16], finish: bool) -> Option<Transcript> {
        if !finish && self.sent == speech.len() {
            return None;
        }
        let (done, result) = if finish {
            let (tx, rx) = oneshot::channel();
            (Some(tx), Some(rx))
        } else {
            (None, None)
        };
        // A full queue leaves the cursor in place so the next frame includes the backlog.
        let step = Step::Listen {
            first: self.sent == 0,
            samples: speech[self.sent..].to_vec(),
            finish: done,
        };
        if self.tx.try_send(step).is_ok() {
            // A finished segment leaves nothing to drop.
            self.sent = if finish { 0 } else { speech.len() };
        } else if finish {
            tracing::error!("Cannot queue final Nemotron frame");
        }
        result
    }
}

/// Gives the decoder the next samples. Returns the text once the segment is finished.
async fn exchange(
    input: &mut ChildStdin,
    output: &mut Lines<BufReader<ChildStdout>>,
    first: bool,
    samples: &[i16],
    finish: bool,
) -> Result<Option<String>> {
    let flags = u8::from(first) | (u8::from(finish) << 1);
    input.write_u8(flags).await?;
    input.write_u32_le((samples.len() * 2) as u32).await?;
    input.write_all(bytemuck::cast_slice(samples)).await?;
    input.flush().await?;
    let reply = output.next_line().await?.context("disconnected")?;
    if finish {
        let text: String = serde_json::from_str(&reply)?;
        tracing::info!(
            chars = text.chars().count(),
            "Nemotron transcript finalized"
        );
        Ok(Some(text))
    } else {
        let tokens: usize = reply.parse()?;
        tracing::debug!(tokens, "Nemotron streaming progress");
        Ok(None)
    }
}
