// ============ File: nemotron.rs - Local streaming recognition off the capture loop ============
use anyhow::{ensure, Context, Result};
use std::process::Stdio;
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::sync::{mpsc, oneshot};
use tokio::time::timeout;

pub const MODEL: &str = "nemotron-3.5-asr-streaming-0.6b";
pub type Transcript = oneshot::Receiver<String>;

struct Frame {
    first: bool,
    samples: Vec<i16>,
    finish: Option<oneshot::Sender<String>>,
}

pub struct Decoder {
    tx: mpsc::Sender<Frame>,
    sent: usize,
}

impl Decoder {
    pub async fn start() -> Result<Option<Self>> {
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
        tracing::info!(model = MODEL, "Streaming STT ready");
        let (tx, mut rx) = mpsc::channel::<Frame>(64);
        tokio::spawn(async move {
            while let Some(frame) = rx.recv().await {
                let exchange = async {
                    let flags = u8::from(frame.first) | (u8::from(frame.finish.is_some()) << 1);
                    input.write_u8(flags).await?;
                    input.write_u32_le((frame.samples.len() * 2) as u32).await?;
                    input
                        .write_all(bytemuck::cast_slice(&frame.samples))
                        .await?;
                    input.flush().await?;
                    let reply = output.next_line().await?.context("Nemotron disconnected")?;
                    if let Some(done) = frame.finish {
                        let text: String = serde_json::from_str(&reply)?;
                        tracing::info!(
                            chars = text.chars().count(),
                            "Nemotron transcript finalized"
                        );
                        let _ = done.send(text);
                    } else {
                        let tokens: usize = reply.parse()?;
                        tracing::debug!(tokens, "Nemotron streaming progress");
                    }
                    Ok::<_, anyhow::Error>(())
                };
                match timeout(Duration::from_secs(15), exchange).await {
                    Ok(Ok(())) => {}
                    Ok(Err(e)) => {
                        tracing::error!(%e,"Nemotron failed");
                        break;
                    }
                    Err(_) => {
                        tracing::error!("Nemotron stalled");
                        break;
                    }
                }
            }
            let _ = child.kill().await;
        });
        Ok(Some(Self { tx, sent: 0 }))
    }

    pub fn reset(&mut self) {
        self.sent = 0;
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
        let frame = Frame {
            first: self.sent == 0,
            samples: speech[self.sent..].to_vec(),
            finish: done,
        };
        if self.tx.try_send(frame).is_ok() {
            self.sent = speech.len();
        } else if finish {
            tracing::error!("Cannot queue final Nemotron frame");
        }
        result
    }
}
