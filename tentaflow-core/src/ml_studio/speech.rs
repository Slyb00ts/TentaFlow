// ============ File: speech.rs - Opt-in STT samples and supervised speech training ============
use super::{db, repository};
use crate::flow_engine::dispatcher::FlowOrigin;
use anyhow::{ensure, Context, Result};
use base64::{engine::general_purpose::STANDARD, Engine};
use rusqlite::{params, OptionalExtension};
use serde::Deserialize;
use serde_json::{json, Value};
use std::sync::Arc;

#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
pub enum Command {
    Settings,
    Configure {
        project: String,
        meeting: bool,
        chat: bool,
    },
    List {
        project: String,
        state: String,
        before: i64,
    },
    Audio {
        project: String,
        id: i64,
    },
    Review {
        project: String,
        id: i64,
        revision: i64,
        text: String,
        state: String,
    },
    Delete {
        project: String,
        id: i64,
        revision: i64,
    },
    Train {
        project: String,
        model: String,
        epochs: u8,
        language: String,
    },
    Runs {
        project: String,
    },
}

impl Command {
    pub fn project(&self) -> Option<&str> {
        match self {
            Self::Settings
            | Self::Configure {
                meeting: false,
                chat: false,
                ..
            } => None,
            Self::Configure { project, .. }
            | Self::List { project, .. }
            | Self::Audio { project, .. }
            | Self::Review { project, .. }
            | Self::Delete { project, .. }
            | Self::Train { project, .. }
            | Self::Runs { project } => Some(project),
        }
    }
}

fn eligible(p: &super::models::ProjectSummary, org: &str) -> bool {
    p.project.project_type == "ft_vision_audio"
        && p.project.status == "active"
        && p.project.org_id == org
        && matches!(p.role.as_str(), "owner" | "editor")
}

pub struct Capture {
    generation: String,
    user: String,
    project: String,
    source: &'static str,
    audio: Arc<[u8]>,
    comparison_model: Option<String>,
    comparison_text: Option<String>,
    model: String,
    language: String,
}

impl Capture {
    pub fn begin(
        ctx: &crate::services::runtime::context::ExecutionContext,
        req: &crate::api::openai::types::TranscriptionRequest,
    ) -> Option<Self> {
        let source = match ctx.origin {
            FlowOrigin::Meeting => "meeting",
            FlowOrigin::Chat => "chat",
            _ => return None,
        };
        if ctx.actor.kind() != crate::auth::actor::ActorKind::User {
            return None;
        }
        let user = ctx.actor.user_id()?;
        let pool = db::pool().ok()?;
        let conn = pool.read().ok()?;
        conn.query_row(
            "SELECT project_id,generation FROM speech_capture WHERE user_id=?1
            AND ((?2='meeting' AND meeting=1) OR (?2='chat' AND chat=1))",
            params![user, source],
            |r| {
                Ok(Self {
                    generation: r.get(1)?,
                    project: r.get(0)?,
                    user: user.to_owned(),
                    source,
                    audio: req.file.clone(),
                    comparison_model: None,
                    comparison_text: None,
                    model: req.model.clone(),
                    language: req.language.clone().unwrap_or_default(),
                })
            },
        )
        .optional()
        .unwrap_or_else(|e| {
            tracing::warn!(%e,"speech capture lookup failed");
            None
        })
    }

    pub fn set_streaming_result(&mut self, reference: Option<String>) {
        self.comparison_model = Some(std::mem::replace(
            &mut self.model,
            crate::meeting::flow_turn::NEMOTRON_MODEL.to_owned(),
        ));
        self.comparison_text = reference;
    }

    pub fn save(self, text: &str, detected: Option<&str>) {
        let text = text.to_owned();
        let language = detected
            .filter(|l| !l.is_empty())
            .unwrap_or(&self.language)
            .to_owned();
        tokio::task::spawn_blocking(move || {
            if let Err(e) = self.store(&text, &language) {
                tracing::warn!(%e, "could not collect ML Studio speech sample");
            }
        });
    }

    fn store(self, text: &str, language: &str) -> Result<()> {
        let core = crate::db::global_pool().context("core database unavailable")?;
        let Some((addon, true)) = crate::db::repository::get_package_instance(&core, "ml-studio")?
        else {
            return Ok(());
        };
        let checker = crate::addon::permissions::global_permission_checker()
            .context("permission service unavailable")?;
        if !checker
            .check(&addon, &self.user, "mlstudio.write", None)
            .is_granted()
            || !matches!(
                repository::member_role(&self.project, &self.user)?.as_deref(),
                Some("owner" | "editor")
            )
        {
            return Ok(());
        }
        let wav = crate::stt::audio::to_wav_16k_mono(&self.audio)?;
        let duration = wav.len().saturating_sub(44) / 32;
        ensure!(duration > 0, "empty speech sample");
        let pool = db::pool()?;
        let conn = pool.write()?;
        // A disabled or retargeted collector invalidates in-flight transcriptions.
        conn.execute("INSERT INTO speech_samples(project_id,source,captured_by,model,language,original,transcript,duration_ms,wav,comparison_model,comparison_text)
          SELECT p.project_id,?1,c.user_id,?2,?3,?4,?4,?5,?6,?10,?11 FROM speech_capture c
          JOIN projects p ON p.project_id=c.project_id
          JOIN project_members m ON m.project_id=p.project_id AND m.user_id=c.user_id
          WHERE c.user_id=?7 AND c.generation=?8 AND p.project_id=?9 AND p.status='active'
          AND p.project_type='ft_vision_audio' AND m.status='active' AND m.role IN ('owner','editor')",
          params![self.source,self.model,language,text,duration as i64,wav,self.user,self.generation,self.project,self.comparison_model,self.comparison_text])?;
        Ok(())
    }
}

pub fn execute(command: Command, user: &str, org: &str) -> Result<Value> {
    let pool = db::pool()?;
    if let Some(id) = command.project() {
        ensure!(
            repository::get_project(user, id)?.is_some_and(|p| eligible(&p, org)),
            "Projekt audio niedostępny"
        );
    }
    match command {
        Command::Settings => {
            let projects = repository::list_projects(user)?
                .into_iter()
                .filter(|p| eligible(p, org))
                .map(|p| json!({"id":p.project.project_id,"name":p.project.name}))
                .collect::<Vec<_>>();
            let conn = pool.read()?;
            let settings=conn.query_row("SELECT project_id,meeting,chat FROM speech_capture WHERE user_id=?1",[user],
                |r|Ok(json!({"project":r.get::<_,String>(0)?,"meeting":r.get::<_,bool>(1)?,"chat":r.get::<_,bool>(2)?}))).optional()?;
            Ok(json!({"projects":projects,"settings":settings}))
        }
        Command::Configure {
            project,
            meeting,
            chat,
        } => {
            let conn = pool.write()?;
            if !meeting && !chat {
                conn.execute("DELETE FROM speech_capture WHERE user_id=?1", [user])?;
            } else {
                conn.execute("INSERT INTO speech_capture(user_id,project_id,meeting,chat,generation) VALUES (?1,?2,?3,?4,?5)
                    ON CONFLICT(user_id) DO UPDATE SET project_id=excluded.project_id,meeting=excluded.meeting,chat=excluded.chat,generation=excluded.generation",
                    params![user,project,meeting,chat,uuid::Uuid::new_v4().to_string()])?;
            }
            Ok(json!({}))
        }
        Command::List {
            project,
            state,
            before,
        } => {
            ensure!(
                matches!(state.as_str(), "all" | "pending" | "approved" | "rejected"),
                "Nieprawidłowy filtr"
            );
            let conn = pool.read()?;
            let mut stmt=conn.prepare("SELECT id,source,captured_at,model,language,original,transcript,state,revision,duration_ms,comparison_model,comparison_text FROM speech_samples
                WHERE project_id=?1 AND (?2='all' OR state=?2) AND (?3=0 OR id<?3) ORDER BY id DESC LIMIT 21")?;
            let mut rows=stmt.query_map(params![project,state,before],|r|Ok(json!({
                "id":r.get::<_,i64>(0)?,"source":r.get::<_,String>(1)?,"at":r.get::<_,String>(2)?,
                "model":r.get::<_,String>(3)?,"language":r.get::<_,String>(4)?,"original":r.get::<_,String>(5)?,
                "text":r.get::<_,String>(6)?,"state":r.get::<_,String>(7)?,"revision":r.get::<_,i64>(8)?,
                "ms":r.get::<_,i64>(9)?,"comparisonModel":r.get::<_,Option<String>>(10)?,
                "comparisonText":r.get::<_,Option<String>>(11)?
            })))?.collect::<rusqlite::Result<Vec<_>>>()?;
            let more = rows.len() > 20;
            rows.truncate(20);
            let counts=conn.query_row("SELECT count(*),count(*) FILTER(WHERE state='pending'),count(*) FILTER(WHERE state='approved') FROM speech_samples WHERE project_id=?1",[project],
                |r|Ok(json!({"total":r.get::<_,i64>(0)?,"pending":r.get::<_,i64>(1)?,"approved":r.get::<_,i64>(2)?})))?;
            Ok(json!({"rows":rows,"more":more,"counts":counts}))
        }
        Command::Audio { project, id } => {
            let conn = pool.read()?;
            let wav: Vec<u8> = conn.query_row(
                "SELECT wav FROM speech_samples WHERE project_id=?1 AND id=?2",
                params![project, id],
                |r| r.get(0),
            )?;
            Ok(json!({"wav":STANDARD.encode(wav)}))
        }
        Command::Review {
            project,
            id,
            revision,
            text,
            state,
        } => {
            ensure!(
                matches!(state.as_str(), "pending" | "approved" | "rejected")
                    && text.len() <= 16384
                    && (state != "approved" || !text.trim().is_empty()),
                "Sprawdź treść transkrypcji"
            );
            let conn = pool.write()?;
            ensure!(conn.execute("UPDATE speech_samples SET transcript=?1,state=?2,revision=revision+1,reviewed_by=?3 WHERE project_id=?4 AND id=?5 AND revision=?6",
             params![text.trim(),state,user,project,id,revision])?==1,"Fragment zmieniono lub usunięto. Odśwież listę.");
            Ok(json!({}))
        }
        Command::Delete {
            project,
            id,
            revision,
        } => {
            ensure!(
                pool.write()?.execute(
                    "DELETE FROM speech_samples WHERE project_id=?1 AND id=?2 AND revision=?3",
                    params![project, id, revision]
                )? == 1,
                "Odśwież listę fragmentów"
            );
            Ok(json!({}))
        }
        Command::Train {
            project,
            model,
            epochs,
            language,
        } => train(project, model, epochs, language),
        Command::Runs { project } => {
            let conn = pool.read()?;
            let approved: i64 = conn.query_row(
                "SELECT count(*) FROM speech_samples WHERE project_id=?1 AND state='approved'",
                [&project],
                |r| r.get(0),
            )?;
            let mut stmt=conn.prepare("SELECT t.run_id,t.status,t.started_at,t.config_json,m.metrics_json FROM training_runs t LEFT JOIN models m ON m.model_id=t.model_id
                WHERE t.project_id=?1 AND json_extract(t.config_json,'$.kind')='speech' ORDER BY t.rowid DESC LIMIT 20")?;
            let runs=stmt.query_map([project],|r|Ok(json!({"id":r.get::<_,String>(0)?,"status":r.get::<_,String>(1)?,"at":r.get::<_,String>(2)?,
                "config":r.get::<_,String>(3)?,"metrics":r.get::<_,Option<String>>(4)?})))?.collect::<rusqlite::Result<Vec<_>>>()?;
            Ok(json!({"approved":approved,"runs":runs}))
        }
    }
}

fn train(project: String, model: String, epochs: u8, language: String) -> Result<Value> {
    use super::live_view;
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
    let run = uuid::Uuid::new_v4().to_string();
    {
        let conn = pool.write()?;
        let tx = conn.unchecked_transaction()?;
        let busy:bool=tx.query_row("SELECT EXISTS(SELECT 1 FROM training_runs WHERE status='running' AND json_extract(config_json,'$.kind')='speech')",[],|r|r.get(0))?;
        ensure!(!busy, "Trening mowy jest już uruchomiony na tym węźle");
        let (count,longest):(i64,i64)=tx.query_row("SELECT count(*),coalesce(max(duration_ms),0) FROM speech_samples WHERE project_id=?1 AND state='approved'",[&project],|r|Ok((r.get(0)?,r.get(1)?)))?;
        ensure!(count > 0, "Brak zatwierdzonych fragmentów");
        ensure!(
            longest <= 30000,
            "Whisper przyjmuje do 30 sekund. Odrzuć dłuższe fragmenty przed treningiem."
        );
        let config = json!({"kind":"speech","base_model":model,"epochs":epochs,"language":language,"samples":count});
        tx.execute("INSERT INTO training_runs(run_id,project_id,status,config_json,started_at) VALUES(?1,?2,'running',?3,datetime('now'))",params![run,project,config.to_string()])?;
        tx.execute("INSERT INTO speech_run_samples(run_id,sample_id,revision) SELECT ?1,id,revision FROM speech_samples WHERE project_id=?2 AND state='approved'",params![run,project])?;
        tx.commit()?;
    }
    let id = run.clone();
    live_view::register_local_run(&run);
    tokio::spawn(async move {
        let result = run_training(&project, &run, &model, epochs, &language).await;
        let status = match result {
            Ok(()) => "succeeded",
            Err(_) if live_view::is_cancel_requested(&run) => "cancelled",
            Err(e) => {
                if let Err(err) = repository::set_training_run_error(&run, &format!("{e:#}")) {
                    tracing::error!(%err,"speech training error persistence failed");
                }
                "failed"
            }
        };
        if let Err(e) = repository::update_training_run_status(&run, status) {
            tracing::error!(%e,"speech training status persistence failed");
        }
        live_view::forget_local_run(&run);
        live_view::clear_cancel(&run);
    });
    Ok(json!({"id":id}))
}

fn prepare_samples(run: &str, project: &str, dir: &std::path::Path) -> Result<()> {
    use std::io::Write;
    let pool = db::pool()?;
    let mut manifest = std::io::BufWriter::new(std::fs::File::create(dir.join("train.jsonl"))?);
    let mut cursor = 0i64;
    loop {
        // Release the writer between clips on installations with a single connection.
        let row=pool.read()?.query_row("SELECT r.sample_id,s.wav,s.transcript,s.duration_ms FROM speech_run_samples r
            LEFT JOIN speech_samples s ON s.id=r.sample_id AND s.revision=r.revision AND s.project_id=?1 AND s.state='approved'
            WHERE r.run_id=?2 AND r.sample_id>?3 ORDER BY r.sample_id LIMIT 1",params![project,run,cursor],
            |r|Ok((r.get::<_,i64>(0)?,r.get::<_,Vec<u8>>(1)?,r.get::<_,String>(2)?,r.get::<_,i64>(3)?))).optional().context("Zmieniono próbkę w trakcie przygotowywania zbioru")?;
        let Some((id, wav, text, ms)) = row else {
            break;
        };
        ensure!(!super::live_view::is_cancel_requested(run), "cancelled");
        let name = format!("{id}.wav");
        std::fs::write(dir.join(&name), wav)?;
        writeln!(
            manifest,
            "{}",
            json!({"audio_filepath":name,"text":text,"duration":ms as f64/1000.0})
        )?;
        cursor = id;
    }
    manifest.flush()?;
    ensure!(cursor > 0, "Brak próbek");
    Ok(())
}

async fn run_training(
    project: &str,
    run: &str,
    model: &str,
    epochs: u8,
    language: &str,
) -> Result<()> {
    use std::process::Stdio;
    let root = crate::paths::data_dir().join("speech-training");
    std::fs::create_dir_all(&root)?;
    let dir = tempfile::Builder::new()
        .prefix("samples-")
        .tempdir_in(&root)?;
    let run_id = run.to_owned();
    let pid = project.to_owned();
    let dir = tokio::task::spawn_blocking(move || -> Result<_> {
        prepare_samples(&run_id, &pid, dir.path())?;
        Ok(dir)
    })
    .await??;
    let script = dir.path().join("train_speech.py");
    std::fs::write(&script, include_str!("train_speech.py"))?;
    let output = dir.path().join("adapter");
    let mut child = tokio::process::Command::new("uv")
        .args(["run", "--no-project", "--python", "3.12", "--script"])
        .arg(&script)
        .arg(dir.path())
        .arg(model)
        .arg(epochs.to_string())
        .arg(language)
        .arg(&output)
        .env("HF_HUB_DISABLE_TELEMETRY", "1")
        .env("HF_HUB_DISABLE_XET", "1")
        .env("PYTHONNOUSERSITE", "1")
        .env_remove("PYTHONPATH")
        .stdin(Stdio::null())
        .stdout(Stdio::from(std::fs::File::create(
            dir.path().join("metrics"),
        )?))
        .stderr(Stdio::from(std::fs::File::create(
            dir.path().join("errors"),
        )?))
        .kill_on_drop(true)
        .spawn()
        .context("Nie można uruchomić uv na węźle")?;
    let status = loop {
        tokio::select! {
            result=child.wait()=>break result?,
            _=tokio::time::sleep(std::time::Duration::from_secs(1))=>{
                if super::live_view::is_cancel_requested(run) {
                    child.kill().await?;
                    anyhow::bail!("cancelled");
                }
            }
        }
    };
    if !status.success() {
        let errors = std::fs::read_to_string(dir.path().join("errors"))?;
        anyhow::bail!(
            "Trening zakończony błędem ({status}). {}",
            errors
                .lines()
                .last()
                .unwrap_or("")
                .chars()
                .take(350)
                .collect::<String>()
        );
    }
    ensure!(
        output.join("adapter_model.safetensors").is_file(),
        "Brak wag adaptera"
    );
    let mut loss = None;
    for line in std::fs::read_to_string(dir.path().join("metrics"))?.lines() {
        let Ok(value) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        if let (Some(epoch), Some(l)) = (value["epoch"].as_i64(), value["loss"].as_f64()) {
            repository::record_training_metric(run, epoch, "train_loss", l)?;
            loss = Some(l);
        }
    }
    let target = root.join(run);
    std::fs::rename(output, &target)?;
    let metrics = json!({"artifact_path":target,"train_loss":loss,"language":language});
    let id = repository::insert_model(
        project,
        &format!("Whisper LoRA · {}", &run[..8]),
        "whisper-lora",
        model,
        &metrics.to_string(),
        None,
        Some(run),
    )?;
    repository::set_training_run_model(run, &id)?;
    Ok(())
}
