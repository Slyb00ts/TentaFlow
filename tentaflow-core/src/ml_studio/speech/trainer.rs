// ============ File: trainer.rs - Train on exactly the recordings and weights the evidence names ============
use super::{catalogue, weights};
use crate::compliance::governance::{
    training::{voice, Training},
    Error,
};
use crate::db::DbPool;
use crate::dispatch::HandlerContext;
use crate::hub::model_store::ModelStore;
use crate::ml_studio::{db, live_view, repository};
use anyhow::{bail, ensure, Context, Result};
use rusqlite::{params, OptionalExtension};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;
use tempfile::TempDir;

/// Fixed, so that the same recordings, weights and libraries are met in the same order again.
const SEED: u32 = 42;
const WORK: &str = "samples-";
const PER_CLIP_MS: i64 = 30_000;

#[derive(Clone)]
struct Job {
    run: String,
    project: String,
    model: String,
    commit: String,
    epochs: u8,
    language: String,
}

struct Prepared {
    dir: TempDir,
    weights_sha256: String,
}

pub(super) fn root() -> PathBuf {
    crate::paths::data_dir().join("speech-training")
}

const BUSY: &str =
    "SELECT EXISTS(SELECT 1 FROM training_runs WHERE status='running' AND json_extract(config_json,'$.kind')='speech')";

pub(super) fn start(
    ctx: &HandlerContext,
    project: String,
    model: String,
    epochs: u8,
    language: String,
) -> Result<Value> {
    ensure!(
        matches!(
            model.as_str(),
            "openai/whisper-tiny"
                | "openai/whisper-base"
                | "openai/whisper-small"
                | "openai/whisper-large-v3-turbo"
        ) && (1..=10).contains(&epochs),
        "Nieprawidłowe parametry treningu"
    );
    ensure!(
        language.len() == 2 && language.bytes().all(|c| c.is_ascii_lowercase()),
        "Podaj kod języka ISO 639-1"
    );
    let pool = db::pool()?;
    let busy: bool = pool.read()?.query_row(BUSY, [], |r| r.get(0))?;
    ensure!(!busy, "Trening mowy jest już uruchomiony na tym węźle");
    let clips = catalogue::clips(&pool, Some(&project))?;
    ensure!(!clips.is_empty(), "Brak zatwierdzonych fragmentów");
    ensure!(
        clips.iter().all(|clip| clip.ms <= PER_CLIP_MS),
        "Whisper przyjmuje do 30 sekund. Odrzuć dłuższe fragmenty przed treningiem."
    );
    ensure!(
        clips.len() <= voice::MAX_RECORDINGS,
        "too many speech samples (have {}, limit {})",
        clips.len(),
        voice::MAX_RECORDINGS
    );
    let node = &ctx.state.local_node_id;
    let recordings = catalogue::inputs(&pool, &ctx.state.db, node, &clips)?;
    let store = ModelStore::shared();
    let runtime = tokio::runtime::Handle::try_current()?;
    let training = Training::on_recordings(
        ctx,
        &project,
        recordings,
        &model,
        || runtime.block_on(weights::commit(&store, &model)),
        |training| {
            let config = json!({"kind":"speech","base_model":model,"base_revision":training.version().0,
                "epochs":epochs,"language":language,"samples":clips.len(),"seed":SEED,
                "initiated_by":ctx.org_context.as_ref().map(|org| &org.user_id)});
            enlist(&pool, &training.id, &project, &config, &clips)
        },
    )?;
    let job = Job {
        run: training.id.clone(),
        commit: training.version().0.to_owned(),
        project,
        model,
        epochs,
        language,
    };
    let id = job.run.clone();
    let ctx = ctx.clone();
    tokio::spawn(async move {
        let run = job.run.clone();
        let status = match job.carry_out(ctx, training).await {
            Ok(()) => "succeeded",
            Err(_) if live_view::is_cancel_requested(&run) => "cancelled",
            Err(error) => {
                if let Err(error) = repository::set_training_run_error(&run, &format!("{error:#}"))
                {
                    tracing::error!(%error, "speech training error persistence failed");
                }
                "failed"
            }
        };
        if let Err(error) = repository::update_training_run_status(&run, status) {
            tracing::error!(%error, "speech training status persistence failed");
        }
        live_view::forget_local_run(&run);
        live_view::clear_cancel(&run);
    });
    Ok(json!({"id":id}))
}

/// Stores the run with the revisions it was given. One that changed meanwhile stops it here.
pub(super) fn enlist(
    pool: &DbPool,
    run: &str,
    project: &str,
    config: &Value,
    clips: &[catalogue::Clip],
) -> Result<()> {
    let mut conn = pool.write()?;
    let tx = conn.transaction()?;
    let busy: bool = tx.query_row(BUSY, [], |r| r.get(0))?;
    ensure!(!busy, "Trening mowy jest już uruchomiony na tym węźle");
    tx.execute(
        "INSERT INTO training_runs(run_id,project_id,status,config_json,started_at)
         VALUES(?1,?2,'running',?3,datetime('now'))",
        params![run, project, config.to_string()],
    )?;
    for clip in clips {
        let kept = tx.execute(
            "INSERT INTO speech_run_samples(run_id,sample_id,revision) SELECT ?1,id,revision
             FROM speech_samples WHERE id=?2 AND revision=?3 AND state='approved'",
            params![run, clip.id, clip.revision],
        )?;
        if kept != 1 {
            return Err(Error::Conflict.into());
        }
    }
    // Before the row can be read, as in `repository::create_training_run`.
    live_view::register_local_run(run);
    tx.commit()
        .inspect_err(|_| live_view::forget_local_run(run))?;
    Ok(())
}

async fn cancelled(run: &str) {
    while !live_view::is_cancel_requested(run) {
        tokio::time::sleep(Duration::from_secs(1)).await;
    }
}

/// Only the node's own account may look into it while the voices lie there.
fn work_dir(root: &Path, run: &str) -> Result<TempDir> {
    std::fs::create_dir_all(root)?;
    let prefix = format!("{WORK}{run}.");
    let mut builder = tempfile::Builder::new();
    builder.prefix(&prefix);
    #[cfg(unix)]
    builder.permissions(std::os::unix::fs::PermissionsExt::from_mode(0o700));
    Ok(builder.tempdir_in(root)?)
}

/// Removes the recordings a node left on disk when it stopped in the middle of a training. The row
/// of a run is written before its directory, so a directory without a running run is abandoned.
pub(super) fn clear_interrupted(pool: &DbPool, root: &Path) {
    for entry in std::fs::read_dir(root).into_iter().flatten().flatten() {
        let name = entry.file_name();
        let Some(rest) = name.to_str().and_then(|name| name.strip_prefix(WORK)) else {
            continue;
        };
        let run = rest.split('.').next().unwrap_or_default();
        let running = pool.read().map_err(anyhow::Error::from).and_then(|conn| {
            Ok(conn.query_row(
                "SELECT EXISTS(SELECT 1 FROM training_runs WHERE run_id=?1 AND status='running')",
                [run],
                |r| r.get::<_, bool>(0),
            )?)
        });
        if matches!(running, Ok(false)) {
            if let Err(error) = std::fs::remove_dir_all(entry.path()) {
                tracing::warn!(%error, "recordings of an interrupted speech training not removed");
            }
        }
    }
}

/// Writes the recordings of a run for the trainer. Each is measured again on the way out and has
/// to be the version the evidence names, still approved.
pub(super) fn lay_out(
    pool: &DbPool,
    run: &str,
    mut recorded: BTreeMap<String, String>,
    dir: &Path,
) -> Result<()> {
    use std::io::Write;
    let mut manifest = std::io::BufWriter::new(std::fs::File::create(dir.join("train.jsonl"))?);
    let mut cursor = 0i64;
    loop {
        ensure!(!live_view::is_cancel_requested(run), "cancelled");
        // Release the writer between clips on installations with a single connection.
        let next: Option<i64> = pool.read()?.query_row(
            "SELECT min(sample_id) FROM speech_run_samples WHERE run_id=?1 AND sample_id>?2",
            params![run, cursor],
            |r| r.get(0),
        )?;
        let Some(id) = next else { break };
        let clip = pool
            .read()?
            .query_row(
                "SELECT s.wav,s.transcript,s.duration_ms,s.language,s.original,s.comparison_text
                 FROM speech_run_samples r JOIN speech_samples s ON s.id=r.sample_id AND s.revision=r.revision
                 WHERE r.run_id=?1 AND r.sample_id=?2 AND s.state='approved'",
                params![run, id],
                |r| {
                    let wav: Vec<u8> = r.get(0)?;
                    let (text, language): (String, String) = (r.get(1)?, r.get(3)?);
                    let (original, compared): (String, Option<String>) = (r.get(4)?, r.get(5)?);
                    let texts = [Some(&*language), Some(&*original), Some(&*text), compared.as_deref()];
                    let digest = catalogue::digest(&wav, texts);
                    Ok((wav, text, r.get::<_, i64>(2)?, digest))
                },
            )
            .optional()?;
        let known = recorded.remove(&id.to_string());
        let (wav, text, ms) = match clip {
            Some((wav, text, ms, digest)) if known.as_ref() == Some(&digest) => (wav, text, ms),
            _ => return Err(Error::Review("evidence_conflict").into()),
        };
        let name = format!("{id}.wav");
        std::fs::write(dir.join(&name), wav)?;
        let row = json!({"id":id,"audio_filepath":name,"text":text,"duration":ms as f64/1000.0});
        writeln!(manifest, "{row}")?;
        cursor = id;
    }
    manifest.flush()?;
    if !recorded.is_empty() || cursor == 0 {
        return Err(Error::Review("evidence_conflict").into());
    }
    Ok(())
}

impl Job {
    async fn carry_out(self, ctx: HandlerContext, training: Training) -> Result<()> {
        let recorded = training.recordings()?;
        let prepared = match self.prepare(ctx, recorded).await {
            Ok(prepared) => prepared,
            Err(error) => {
                // The trainer got nothing, so a refusal is the outcome of the attempt itself.
                if let Some(Error::Review(rule)) = error.downcast_ref::<Error>() {
                    return Err(training.refuse(*rule).into());
                }
                training.scheduled();
                return Err(error);
            }
        };
        training.scheduled();
        self.train(prepared).await
    }

    async fn prepare(
        &self,
        ctx: HandlerContext,
        recorded: BTreeMap<String, String>,
    ) -> Result<Prepared> {
        let store = ModelStore::shared();
        tokio::select! {
            fetched = weights::fetch(&store, &self.model, &self.commit) => fetched?,
            _ = cancelled(&self.run) => bail!("cancelled"),
        }
        let job = self.clone();
        tokio::task::spawn_blocking(move || {
            let dir = work_dir(&root(), &job.run)?;
            let base = dir.path().join("base");
            std::fs::create_dir(&base)?;
            let weights_sha256 = weights::place(&store, &job.model, &job.commit, &base)?;
            lay_out(&db::pool()?, &job.run, recorded, dir.path())?;
            voice::authorize(&ctx, &job.project).map_err(|error| match error {
                Error::Denied => Error::Review("access_denied"),
                other => other,
            })?;
            Ok(Prepared {
                dir,
                weights_sha256,
            })
        })
        .await?
    }

    async fn train(&self, prepared: Prepared) -> Result<()> {
        let dir = prepared.dir.path();
        let script = dir.join("train_speech.py");
        std::fs::write(&script, include_str!("../train_speech.py"))?;
        let output = dir.join("adapter");
        let mut child = tokio::process::Command::new("uv")
            .args(["run", "--no-project", "--python", "3.12", "--script"])
            .arg(&script)
            .arg(dir)
            .arg(&self.model)
            .arg(&self.commit)
            .arg(self.epochs.to_string())
            .arg(&self.language)
            .arg(SEED.to_string())
            // The weights are already here; nothing the trainer does may reach the hub.
            .env("HF_HUB_OFFLINE", "1")
            .env("TRANSFORMERS_OFFLINE", "1")
            .env("HF_HUB_DISABLE_TELEMETRY", "1")
            .env("CUBLAS_WORKSPACE_CONFIG", ":4096:8")
            .env("PYTHONNOUSERSITE", "1")
            .env_remove("PYTHONPATH")
            .stdin(Stdio::null())
            .stdout(Stdio::from(std::fs::File::create(dir.join("metrics"))?))
            .stderr(Stdio::from(std::fs::File::create(dir.join("errors"))?))
            .kill_on_drop(true)
            .spawn()
            .context("Nie można uruchomić uv na węźle")?;
        let status = tokio::select! {
            status = child.wait() => status?,
            _ = cancelled(&self.run) => {
                child.kill().await?;
                bail!("cancelled");
            }
        };
        let report = std::fs::read_to_string(dir.join("metrics"))?;
        let report: Vec<Value> = report
            .lines()
            .filter_map(|line| serde_json::from_str(line).ok())
            .collect();
        if !status.success() {
            return Err(self.stopped(&report, dir)?);
        }
        ensure!(
            output.join("adapter_model.safetensors").is_file(),
            "Brak wag adaptera"
        );
        let mut loss = None;
        for line in &report {
            if let (Some(epoch), Some(l)) = (line["epoch"].as_i64(), line["loss"].as_f64()) {
                repository::record_training_metric(&self.run, epoch, "train_loss", l)?;
                loss = Some(l);
            }
        }
        let target = root().join(&self.run);
        std::fs::rename(output, &target)?;
        let ran = report.first().cloned().unwrap_or_default();
        let metrics = json!({"artifact_path":target,"train_loss":loss,"language":self.language,
            "base_revision":self.commit,"weights_sha256":prepared.weights_sha256,"seed":SEED,
            "device":ran["device"],"libraries":ran["libraries"]});
        let id = repository::insert_model(
            &self.project,
            &format!(
                "Whisper LoRA · {}",
                chrono::Local::now().format("%Y-%m-%d %H:%M:%S")
            ),
            "whisper-lora",
            &self.model,
            &metrics.to_string(),
            None,
            Some(&self.run),
        )?;
        repository::set_training_run_model(&self.run, &id)
    }

    /// Why the process ended without an adapter. The script reports a code and never a message,
    /// which could repeat a transcript or a path.
    fn stopped(&self, report: &[Value], dir: &Path) -> Result<anyhow::Error> {
        let Some(end) = report.iter().find(|line| line["stopped"].is_string()) else {
            if !report.is_empty() {
                return Ok(anyhow::anyhow!("speech trainer was stopped by the system"));
            }
            let errors = std::fs::read_to_string(dir.join("errors"))?;
            let mut said = errors.lines().rev().map(without_paths);
            return Ok(match said.find(|line| !line.is_empty()) {
                Some(last) => anyhow::anyhow!("speech training environment not ready ({last})"),
                None => anyhow::anyhow!("speech trainer was stopped by the system"),
            });
        };
        Ok(match end["stopped"].as_str().unwrap_or_default() {
            "transcript_too_long" => {
                let at: Option<String> = db::pool()?
                    .read()?
                    .query_row(
                        "SELECT captured_at FROM speech_samples WHERE id=?1",
                        [end["id"].as_i64()],
                        |r| r.get(0),
                    )
                    .optional()?;
                let at = at.map(|at| catalogue::moment(&at)).unwrap_or_default();
                anyhow::anyhow!("speech transcript too long (recording {at})")
            }
            "out_of_memory" => anyhow::anyhow!("speech training ran out of memory"),
            other => anyhow::anyhow!("speech trainer failed ({other})"),
        })
    }
}

/// The tool that prepares the libraries names files of this machine in its messages. What follows
/// the first of them is left out: a directory may hold a space and go on in the next word.
fn without_paths(line: &str) -> String {
    let path = |word: &&str| {
        let rooted = |at: usize| !word[..at].ends_with(|c: char| c.is_alphanumeric() || c == ':');
        word.find('/').is_some_and(rooted) || word.contains(":\\")
    };
    let words: Vec<&str> = line
        .split_whitespace()
        .take_while(|word| !path(word))
        .collect();
    words.join(" ").chars().take(350).collect()
}
