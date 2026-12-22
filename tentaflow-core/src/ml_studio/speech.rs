// ============ File: speech.rs - Opt-in STT samples and supervised speech training ============
mod catalogue;
mod trainer;
mod weights;

use super::{db, repository};
use crate::compliance::governance::{self, discovery};
use crate::db::DbPool;
use crate::dispatch::HandlerContext;
use crate::flow_engine::dispatcher::FlowOrigin;
use crate::services::rbac::OrgContext;
use anyhow::{ensure, Context, Result};
use base64::{engine::general_purpose::STANDARD, Engine};
use rusqlite::{params, Connection, OptionalExtension};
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
    History {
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
            | Self::History { project, .. }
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

    /// The sample carries the words of `model`. The model that was asked for is what they are
    /// compared with.
    pub fn set_streaming_result(&mut self, model: String, reference: Option<String>) {
        self.comparison_model = Some(std::mem::replace(&mut self.model, model));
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
        let mut conn = pool.write()?;
        let tx = conn.transaction()?;
        // A disabled or retargeted collector invalidates in-flight transcriptions.
        let kept = tx.execute("INSERT INTO speech_samples(project_id,source,captured_by,model,language,original,transcript,duration_ms,wav,comparison_model,comparison_text)
          SELECT p.project_id,?1,c.user_id,?2,?3,?4,?4,?5,?6,?10,?11 FROM speech_capture c
          JOIN projects p ON p.project_id=c.project_id
          JOIN project_members m ON m.project_id=p.project_id AND m.user_id=c.user_id
          WHERE c.user_id=?7 AND c.generation=?8 AND p.project_id=?9 AND p.status='active'
          AND p.project_type='ft_vision_audio' AND m.status='active' AND m.role IN ('owner','editor')",
          params![self.source,self.model,language,text,duration as i64,wav,self.user,self.generation,self.project,self.comparison_model,self.comparison_text])?;
        if kept == 1 {
            let id = tx.last_insert_rowid();
            tx.execute(
                "INSERT INTO speech_changes(project_id,sample_id,revision,state,transcript,actor_id,at)
                 SELECT project_id,id,revision,state,transcript,captured_by,captured_at
                 FROM speech_samples WHERE id=?1",
                [id],
            )?;
        }
        Ok(tx.commit()?)
    }
}

/// Keeps the catalogue and the disk in step with the recordings of this node.
pub(crate) fn reconcile(db: &DbPool, node: &str) -> governance::Result<()> {
    let pool = db::pool()?;
    trainer::clear_interrupted(&pool, &trainer::root());
    catalogue::sweep(&pool, db, node)
}

struct Reviewed<'a> {
    project: &'a str,
    id: i64,
    revision: i64,
    text: &'a str,
    state: &'a str,
}

fn review(conn: &mut Connection, change: Reviewed<'_>, user: &str) -> Result<()> {
    let Reviewed {
        project,
        id,
        revision,
        text,
        state,
    } = change;
    let tx = conn.transaction()?;
    let changed = tx.execute(
        "UPDATE speech_samples SET transcript=?1,state=?2,revision=revision+1,reviewed_by=?3
         WHERE project_id=?4 AND id=?5 AND revision=?6",
        params![text, state, user, project, id, revision],
    )?;
    ensure!(
        changed == 1,
        "Fragment zmieniono lub usunięto. Odśwież listę."
    );
    tx.execute(
        "INSERT INTO speech_changes(project_id,sample_id,revision,state,transcript,actor_id,at)
         VALUES(?1,?2,?3,?4,?5,?6,datetime('now'))",
        params![project, id, revision + 1, state, text, user],
    )?;
    Ok(tx.commit()?)
}

/// Removes the recording with every wording it ever had. The history keeps who did what and when.
fn erase(conn: &mut Connection, project: &str, id: i64, revision: i64, user: &str) -> Result<()> {
    // Without it the freed pages would keep the voice and the texts readable in the file.
    conn.pragma_update(None, "secure_delete", "ON")?;
    let tx = conn.transaction()?;
    let removed = tx.execute(
        "DELETE FROM speech_samples WHERE project_id=?1 AND id=?2 AND revision=?3",
        params![project, id, revision],
    )?;
    ensure!(removed == 1, "Odśwież listę fragmentów");
    tx.execute(
        "UPDATE speech_changes SET transcript=NULL WHERE sample_id=?1",
        [id],
    )?;
    tx.execute(
        "INSERT INTO speech_changes(project_id,sample_id,revision,state,actor_id,at)
         VALUES(?1,?2,?3,'deleted',?4,datetime('now'))",
        params![project, id, revision + 1, user],
    )?;
    Ok(tx.commit()?)
}

struct Entry {
    id: i64,
    sample: i64,
    state: String,
    text: Option<String>,
    actor: String,
    at: Option<String>,
}

/// Entries of the history under the names the people have now. An account that is gone has none.
fn entries(pool: &DbPool, filter: &str, args: impl rusqlite::Params) -> Result<Vec<Value>> {
    let entries = {
        let conn = pool.read()?;
        let mut statement = conn.prepare(&format!(
            "SELECT id,sample_id,state,transcript,actor_id,at FROM speech_changes WHERE {filter}"
        ))?;
        let entries = statement
            .query_map(args, |r| {
                Ok(Entry {
                    id: r.get(0)?,
                    sample: r.get(1)?,
                    state: r.get(2)?,
                    text: r.get(3)?,
                    actor: r.get(4)?,
                    at: r.get(5)?,
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        entries
    };
    let actors: Vec<_> = entries.iter().map(|entry| entry.actor.clone()).collect();
    let names = repository::resolve_display_names(&actors);
    let shown = entries.into_iter().map(|entry| {
        json!({"id":entry.id,"sample":entry.sample,"state":entry.state,"text":entry.text,
            "by":names.get(&entry.actor),"at":entry.at})
    });
    Ok(shown.collect())
}

fn runs(pool: &DbPool, project: &str) -> Result<Vec<Value>> {
    type Row = (String, String, String, String, Option<String>);
    let rows: Vec<Row> = {
        let conn = pool.read()?;
        let mut statement = conn.prepare(
            "SELECT t.run_id,t.status,t.started_at,t.config_json,m.metrics_json FROM training_runs t
             LEFT JOIN models m ON m.model_id=t.model_id
             WHERE t.project_id=?1 AND json_extract(t.config_json,'$.kind')='speech'
             ORDER BY t.rowid DESC LIMIT 20",
        )?;
        let rows = statement
            .query_map([project], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?))
            })?
            .collect::<rusqlite::Result<_>>()?;
        rows
    };
    let mut runs = Vec::with_capacity(rows.len());
    for (id, status, at, config, metrics) in rows {
        let config: Value = serde_json::from_str(&config)?;
        let metrics: Value =
            metrics.map_or(Ok(Value::Null), |metrics| serde_json::from_str(&metrics))?;
        let by = config["initiated_by"]
            .as_str()
            .unwrap_or_default()
            .to_owned();
        let by = repository::resolve_display_names(std::slice::from_ref(&by)).remove(&by);
        runs.push(json!({"id":id,"status":status,"at":at,"by":by,"model":config["base_model"],
            "revision":config["base_revision"],"epochs":config["epochs"],"samples":config["samples"],
            "language":config["language"],"seed":config["seed"],"error":config["error"],
            "loss":metrics["train_loss"],"adapter":metrics["artifact_path"],
            "weights":metrics["weights_sha256"],"device":metrics["device"],"libraries":metrics["libraries"]}));
    }
    Ok(runs)
}

pub fn execute(ctx: &HandlerContext, scope: &OrgContext, command: Command) -> Result<Value> {
    let (user, org) = (&*scope.user_id, &*scope.org_id);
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
                matches!(
                    state.as_str(),
                    "all" | "pending" | "approved" | "rejected" | "deleted"
                ),
                "Nieprawidłowy filtr"
            );
            let gone =
                "project_id=?1 AND state='deleted' AND (?2=0 OR id<?2) ORDER BY id DESC LIMIT 21";
            let erased = match state.as_str() {
                "deleted" => Some(entries(&pool, gone, params![project, before])?),
                _ => None,
            };
            let conn = pool.read()?;
            let mut stmt=conn.prepare("SELECT id,source,captured_at,model,language,original,transcript,state,revision,duration_ms,comparison_model,comparison_text FROM speech_samples
                WHERE project_id=?1 AND (?2='all' OR state=?2) AND (?3=0 OR id<?3) ORDER BY id DESC LIMIT 21")?;
            let kept=stmt.query_map(params![project,state,before],|r|Ok(json!({
                "id":r.get::<_,i64>(0)?,"source":r.get::<_,String>(1)?,"at":r.get::<_,String>(2)?,
                "model":r.get::<_,String>(3)?,"language":r.get::<_,String>(4)?,"original":r.get::<_,String>(5)?,
                "text":r.get::<_,String>(6)?,"state":r.get::<_,String>(7)?,"revision":r.get::<_,i64>(8)?,
                "ms":r.get::<_,i64>(9)?,"comparisonModel":r.get::<_,Option<String>>(10)?,
                "comparisonText":r.get::<_,Option<String>>(11)?
            })))?.collect::<rusqlite::Result<Vec<_>>>()?;
            let mut rows = erased.unwrap_or(kept);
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
            let change = Reviewed {
                project: &project,
                id,
                revision,
                text: text.trim(),
                state: &state,
            };
            review(&mut *pool.write()?, change, user)?;
            discovery::changed();
            Ok(json!({}))
        }
        Command::Delete {
            project,
            id,
            revision,
        } => {
            erase(&mut *pool.write()?, &project, id, revision, user)?;
            // The log of the database still holds the pages as they were.
            if let Err(error) = db::checkpoint_wal() {
                tracing::warn!(%error, "log of deleted speech samples not cleared yet");
            }
            discovery::changed();
            Ok(json!({}))
        }
        Command::History { project, id } => {
            let of = "project_id=?1 AND sample_id=?2 ORDER BY revision DESC";
            Ok(json!({"rows":entries(&pool, of, params![project, id])?}))
        }
        Command::Train {
            project,
            model,
            epochs,
            language,
        } => trainer::start(ctx, project, model, epochs, language),
        Command::Runs { project } => {
            let approved: i64 = pool.read()?.query_row(
                "SELECT count(*) FROM speech_samples WHERE project_id=?1 AND state='approved'",
                [&project],
                |r| r.get(0),
            )?;
            Ok(json!({"approved":approved,"runs":runs(&pool, &project)?}))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::compliance::governance::{training::Training, Error};
    use crate::db::repository::{create_user_account_with_rights, NewUserAccount};
    use crate::dispatch::{app_gate::test_support, state::AppState, test_handler_context};
    use crate::hub::model_store::{sha256_from, ModelStore};
    use crate::services::{org::DEFAULT_ORG_ID, rbac::resolve_org_context};

    const COMMIT: &str = "0123456789abcdef0123456789abcdef01234567";
    const MODEL: &str = "openai/whisper-tiny";
    const SAID: &str = "Zażółcam-gęślą-jaźń";

    fn studio() -> (HandlerContext, DbPool, String, String) {
        let home = tempfile::tempdir().unwrap();
        // The pool is global: whichever test opens it first keeps its file for all the others.
        db::init(&home.path().join("ml_studio.db")).unwrap();
        std::mem::forget(home);
        let state = AppState::for_test();
        test_support::install_app(&state, "ml-studio", &["mlstudio.read", "mlstudio.write"]);
        let account = NewUserAccount {
            username: "trener",
            password_hash: "x",
            display_name: "Trener",
            email: "",
            role: "user",
        };
        let user = create_user_account_with_rights(&state.db, &account, &[]).unwrap();
        let scope = resolve_org_context(&state.db, &user, Some(DEFAULT_ORG_ID)).unwrap();
        let name = format!("Mowa {user}");
        let project =
            repository::create_project(&user, DEFAULT_ORG_ID, &name, "", "ft_vision_audio")
                .unwrap()
                .project
                .project_id;
        let ctx = test_handler_context(state, None, Some(scope));
        (ctx, db::pool().unwrap(), project, user)
    }

    fn sample(conn: &Connection, project: &str, user: &str, voice: &[u8]) -> i64 {
        conn.execute(
            "INSERT INTO speech_samples(project_id,source,captured_by,model,language,original,transcript,duration_ms,wav)
             VALUES(?1,'chat',?2,'stt','pl',?3,?3,1000,?4)",
            params![project, user, SAID, voice],
        )
        .unwrap();
        let id = conn.last_insert_rowid();
        conn.execute(
            "INSERT INTO speech_changes(project_id,sample_id,revision,state,transcript,actor_id,at)
             VALUES(?1,?2,0,'pending',?3,?4,datetime('now'))",
            params![project, id, SAID, user],
        )
        .unwrap();
        id
    }

    fn decide(pool: &DbPool, project: &str, id: i64, revision: i64, text: &str, user: &str) {
        let change = Reviewed {
            project,
            id,
            revision,
            text,
            state: "approved",
        };
        review(&mut pool.write().unwrap(), change, user).unwrap();
    }

    fn count(db: &DbPool, sql: &str, key: &str) -> i64 {
        let conn = db.read().unwrap();
        conn.query_row(sql, [key], |r| r.get(0)).unwrap()
    }

    #[test]
    fn a_training_names_each_recording_and_stops_when_one_of_them_changes() {
        let (ctx, pool, project, user) = studio();
        let (db, node) = (&ctx.state.db, &ctx.state.local_node_id);
        let [first, second, left_out] =
            [b"one", b"two", b"six"].map(|v| sample(&pool.write().unwrap(), &project, &user, v));
        catalogue::sweep(&pool, db, node).unwrap();
        decide(&pool, &project, first, 0, SAID, &user);
        decide(&pool, &project, second, 0, SAID, &user);

        let clips = catalogue::clips(&pool, Some(&project)).unwrap();
        let inputs = catalogue::inputs(&pool, db, node, &clips).unwrap();
        let versions = "SELECT count(*) FROM data_versions v JOIN data_assets a
            ON a.org_id=v.org_id AND a.asset_id=v.asset_id WHERE a.namespace_id=?1";
        assert_eq!(count(db, versions, &project), 3);
        let training = Training::on_recordings(
            &ctx,
            &project,
            inputs,
            MODEL,
            || Ok(COMMIT.into()),
            |training| trainer::enlist(&pool, &training.id, &project, &json!({}), &clips),
        )
        .unwrap();

        let run = training.id.clone();
        let evidence: (String, String, String, String, i64, i64) = {
            let conn = db.read().unwrap();
            conn.query_row(
                "SELECT j.actor_id,j.personal,a.model_version,a.version_source,a.input_count,
                   (SELECT count(DISTINCT s.asset_id) FROM ml_job_inputs i JOIN data_assessments s
                    ON s.org_id=i.org_id AND s.assessment_id=i.assessment_id
                    WHERE i.task_id=j.task_id AND s.status='uncertain' AND s.reason='voice_recording')
                 FROM ml_jobs j JOIN ml_job_attempts a ON a.org_id=j.org_id AND a.task_id=j.task_id
                 WHERE j.task_id=?1",
                [&run],
                |r| {
                    let proof = (r.get(2)?, r.get(3)?);
                    Ok((r.get(0)?, r.get(1)?, proof.0, proof.1, r.get(4)?, r.get(5)?))
                },
            )
            .unwrap()
        };
        let [unknown, commit, by] = ["unknown", COMMIT, "revision"].map(str::to_owned);
        assert_eq!(evidence, (user.clone(), unknown, commit, by, 2, 2));

        let recorded = training.recordings().unwrap();
        let known: Vec<_> = recorded.keys().cloned().collect();
        assert_eq!(known, [first.to_string(), second.to_string()]);
        let dir = tempfile::tempdir().unwrap();
        trainer::lay_out(&pool, &run, recorded.clone(), dir.path()).unwrap();
        assert!(!dir.path().join(format!("{left_out}.wav")).exists());

        decide(&pool, &project, second, 1, "inna treść", &user);
        let stopped = trainer::lay_out(&pool, &run, recorded, dir.path()).unwrap_err();
        assert!(matches!(
            stopped.downcast_ref::<Error>(),
            Some(Error::Review("evidence_conflict"))
        ));
        training.refuse("evidence_conflict");
        let refused = "SELECT count(*) FROM ml_job_attempts WHERE task_id=?1 AND status='rejected'";
        assert_eq!(count(db, refused, &run), 1);

        erase(&mut pool.write().unwrap(), &project, first, 1, &user).unwrap();
        catalogue::sweep(&pool, db, node).unwrap();
        assert_eq!(count(db, versions, &project), 4);
        let gone =
            "SELECT count(*) FROM data_assets WHERE namespace_id=?1 AND removed_at IS NOT NULL";
        assert_eq!(count(db, gone, &project), 1);
        let told = "SELECT count(*) FROM compliance_changes WHERE instr(body,?1)";
        assert_eq!(count(db, told, SAID), 0);
        assert_eq!(count(db, told, "inna treść"), 0);
    }

    #[test]
    fn a_strict_policy_refuses_a_voice_before_the_hub_is_asked() {
        let (ctx, pool, project, user) = studio();
        let (db, node) = (&ctx.state.db, &ctx.state.local_node_id);
        let id = sample(&pool.write().unwrap(), &project, &user, b"voice");
        decide(&pool, &project, id, 0, SAID, &user);
        db.write()
            .unwrap()
            .execute(
                "INSERT INTO compliance_data_policy(org_id,enforcement,revision,actor_id,changed_at)
                 VALUES(?1,'strict',1,'u','2026-01-01T00:00:00Z')",
                [DEFAULT_ORG_ID],
            )
            .unwrap();
        let clips = catalogue::clips(&pool, Some(&project)).unwrap();
        let inputs = catalogue::inputs(&pool, db, node, &clips).unwrap();
        let refused = Training::on_recordings(
            &ctx,
            &project,
            inputs,
            MODEL,
            || panic!("the hub was asked"),
            |_| panic!("a run was stored"),
        );
        assert!(matches!(
            refused.err().unwrap().downcast_ref::<Error>(),
            Some(Error::Review("voice_has_no_copy"))
        ));
        let kept = "SELECT count(*) FROM ml_jobs WHERE operation=?1 AND status='rejected'";
        assert_eq!(count(db, kept, "training.speech"), 1);
    }

    #[test]
    fn an_erased_sample_leaves_neither_voice_nor_text_in_the_database_file() {
        let home = tempfile::tempdir().unwrap();
        let file = home.path().join("speech.db");
        let mut conn = Connection::open(&file).unwrap();
        conn.execute_batch(
            "CREATE TABLE projects(project_id TEXT PRIMARY KEY);
             CREATE TABLE training_runs(run_id TEXT PRIMARY KEY);
             INSERT INTO projects VALUES('p');",
        )
        .unwrap();
        conn.execute_batch(include_str!("speech.sql")).unwrap();
        conn.execute_batch(
            "ALTER TABLE speech_samples ADD COLUMN comparison_model TEXT;
             ALTER TABLE speech_samples ADD COLUMN comparison_text TEXT;",
        )
        .unwrap();
        conn.execute_batch(include_str!("speech_changes.sql"))
            .unwrap();
        let voice = b"spoken-by-somebody ".repeat(2000);
        let id = sample(&conn, "p", "u", &voice);
        let holds = |text: &[u8]| {
            let bytes = std::fs::read(&file).unwrap();
            bytes.windows(text.len()).any(|part| part == text)
        };
        assert!(holds(b"spoken-by-somebody") && holds(SAID.as_bytes()));

        erase(&mut conn, "p", id, 0, "u").unwrap();
        assert!(!holds(b"spoken-by-somebody") && !holds(SAID.as_bytes()));
        let kept: Vec<String> = conn
            .prepare(
                "SELECT state||':'||ifnull(transcript,'-') FROM speech_changes ORDER BY revision",
            )
            .unwrap()
            .query_map([], |r| r.get(0))
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap();
        assert_eq!(kept, ["pending:-", "deleted:-"]);
    }

    #[tokio::test]
    async fn weights_are_taken_only_as_the_commit_names_them() {
        let home = tempfile::tempdir().unwrap();
        let store = ModelStore::new(home.path().join("hub"));
        let repo = store.repo_dir(MODEL);
        let snapshot = repo.join("snapshots").join(COMMIT);
        for dir in [&snapshot, &repo.join("blobs"), &repo.join("refs")] {
            std::fs::create_dir_all(dir).unwrap();
        }
        std::fs::write(repo.join("refs/main"), COMMIT).unwrap();
        for file in weights::FILES {
            let name = match file {
                weights::WEIGHTS => sha256_from(file.as_bytes()).unwrap(),
                _ => crate::code_studio::fs::blob_sha(file.as_bytes()),
            };
            let blob = repo.join("blobs").join(name);
            std::fs::write(&blob, file).unwrap();
            std::fs::hard_link(&blob, snapshot.join(file)).unwrap();
        }
        assert_eq!(weights::commit(&store, MODEL).await.unwrap(), COMMIT);
        let dir = home.path().join("base");
        assert_eq!(
            weights::place(&store, MODEL, COMMIT, &dir).unwrap(),
            sha256_from(weights::WEIGHTS.as_bytes()).unwrap()
        );
        std::fs::write(snapshot.join("vocab.json"), "damaged").unwrap();
        weights::place(&store, MODEL, COMMIT, &dir).unwrap_err();
        let blob = crate::code_studio::fs::blob_sha(b"vocab.json");
        assert!(!snapshot.join("vocab.json").exists() && !repo.join("blobs").join(blob).exists());
    }
}
