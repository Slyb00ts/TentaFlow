// ============ File: exports.rs - Page one database snapshot into sealed, single-use, account-bound CSV chunks. ============

use super::{commit, digest, id, jobs, json, now, records, replication, Actor, Error, Result};
use crate::crypto::SettingsCipher;
use crate::db::DbPool;
use crate::services::org_structure::import::export::guard_formula;
use crate::services::rbac::OrgContext;
use parking_lot::Mutex;
use rusqlite::{params, Connection};
use std::collections::{HashMap, HashSet};
use std::fs::File;
use std::io::{Read, Seek, Write};
use std::sync::{Arc, LazyLock};
use std::time::{Duration, Instant};
use tentaflow_protocol::compliance::{
    DataFilter, DataResult, RegisterKind, RegisterRow, TaskAttempt, TaskInput, TaskRow,
};
use zeroize::Zeroizing;

const CHUNK: usize = 128 * 1024;
const LIFETIME: Duration = Duration::from_secs(120);
static FILES: LazyLock<Mutex<HashMap<String, Download>>> = LazyLock::new(Default::default);

struct Download {
    db: std::sync::Weak<crate::db::Db>,
    actor: String,
    org: String,
    permissions: HashSet<String>,
    kind: String,
    key: String,
    file: File,
    cipher: SettingsCipher,
    buffered: Zeroizing<String>,
    chunks: u64,
    consumed: u64,
    entries: u64,
    rows: u64,
    expires: Instant,
}

impl Download {
    fn new(db: &DbPool, actor: &Actor, kind: &str) -> Result<Self> {
        let mut secret = Zeroizing::new([0u8; 32]);
        getrandom::fill(secret.as_mut()).map_err(|_| Error::Unavailable)?;
        Ok(Self {
            db: Arc::downgrade(db),
            actor: actor.id.into(),
            org: actor.org.into(),
            permissions: actor.permissions.clone(),
            kind: kind.into(),
            key: id(),
            file: tempfile::tempfile()?,
            cipher: SettingsCipher::new(&secret),
            buffered: Zeroizing::new("\u{feff}".to_owned()),
            chunks: 0,
            consumed: 0,
            entries: 0,
            rows: 0,
            expires: Instant::now() + LIFETIME,
        })
    }

    fn flush(&mut self) -> Result<()> {
        if self.buffered.is_empty() {
            return Ok(());
        }
        let context = format!("{}:{}", self.key, self.chunks);
        let sealed = self
            .cipher
            .encrypt_bound(&self.buffered, context.as_bytes())?;
        self.file.write_all(&(sealed.len() as u32).to_le_bytes())?;
        self.file.write_all(sealed.as_bytes())?;
        self.buffered = Zeroizing::new(String::new());
        self.chunks += 1;
        Ok(())
    }

    fn line(&mut self, cells: &[&str]) -> Result<()> {
        let mut csv = csv::WriterBuilder::new()
            .delimiter(b';')
            .quote_style(csv::QuoteStyle::Always)
            .terminator(csv::Terminator::CRLF)
            .from_writer(Vec::new());
        csv.write_record(cells.iter().map(|t| guard_formula(t)))?;
        let bytes = Zeroizing::new(csv.into_inner().map_err(|error| error.into_error())?);
        self.append(std::str::from_utf8(&bytes).map_err(|_| Error::Invalid("CSV encoding"))?)
    }

    fn append(&mut self, mut line: &str) -> Result<()> {
        while !line.is_empty() {
            let mut end = (CHUNK - self.buffered.len()).min(line.len());
            while !line.is_char_boundary(end) {
                end -= 1;
            }
            self.buffered.push_str(&line[..end]);
            line = &line[end..];
            if !line.is_empty() || self.buffered.len() == CHUNK {
                self.flush()?;
            }
        }
        Ok(())
    }

    fn record(&mut self, row: &RegisterRow) -> Result<()> {
        let entry = &row.entry;
        let d = &entry.details;
        self.line(&[
            &entry.entry_id,
            &entry.title,
            &entry.description,
            &entry.status,
            entry.owner_id.as_deref().unwrap_or(""),
            row.owner.as_ref().map_or("", |o| o.name.as_str()),
            &entry.asset_ids.join("|"),
            &entry.revision.to_string(),
            &row.created_at,
            &row.updated_at,
            &d.legal_basis,
            &d.categories,
            &d.subjects,
            &d.recipients,
            &d.transfers,
            &d.erasure,
            &d.safeguards,
            &d.source,
            &d.detected_at,
            &d.severity,
            &d.impact,
            &d.measures,
            &d.dpa_notified_at,
            &d.subjects_notified_at,
        ])?;
        self.entries += 1;
        self.rows += 1;
        Ok(())
    }

    /// `raised` is when the assessment was made that marked the task after its calls.
    fn task(
        &mut self,
        t: &TaskRow,
        raised: &str,
        inputs: &[TaskInput],
        a: Option<&TaskAttempt>,
    ) -> Result<()> {
        let p = &t.privacy;
        let (reference, activity) = match (&p.activity_id, &p.external_ref) {
            (Some(i), _) => ("internal", i.as_str()),
            (_, Some(e)) => ("external", e.as_str()),
            _ => ("", ""),
        };
        let inputs = json(&inputs)?;
        let purpose_revision = t
            .purpose_revision
            .filter(|v| *v > 0)
            .map(|v| v.to_string())
            .unwrap_or_default();
        let mut cells = vec![
            t.task_id.as_str(),
            t.actor_kind.as_str(),
            &t.actor_id,
            &t.actor_name,
            &t.started_at,
            &t.operation,
            &t.origin,
            &t.status,
            &p.personal,
            &t.personal_source,
            &p.purpose,
            &purpose_revision,
            reference,
            activity,
            &inputs,
        ];
        if let Some(a) = a {
            let by = a.performer.as_ref();
            cells.extend_from_slice(&[
                &a.operation_id,
                &a.kind,
                &a.attempt_id,
                &a.started_at,
                a.finished_at.as_deref().unwrap_or(""),
                &a.status,
                &a.model_id,
                &a.model_version,
                &a.model_role,
                &a.version_source,
                &a.node_id,
                by.map_or("", |by| &by.kind),
                by.map_or("", |by| &by.id),
                by.map_or("", |by| &by.name),
            ]);
        } else {
            cells.extend_from_slice(&[""; 14]);
        }
        cells.push(raised);
        self.line(&cells)?;
        self.rows += 1;
        Ok(())
    }

    fn next(mut self) -> Result<DataResult> {
        let mut size = [0; 4];
        self.file.read_exact(&mut size)?;
        let size = u32::from_le_bytes(size) as usize;
        if size > 2 * CHUNK {
            return Err(Error::Unavailable);
        }
        let mut sealed = vec![0; size];
        self.file.read_exact(&mut sealed)?;
        let context = format!("{}:{}", self.key, self.consumed);
        let plain = self.cipher.decrypt_bound(
            std::str::from_utf8(&sealed).map_err(|_| Error::Unavailable)?,
            context.as_bytes(),
        )?;
        if !plain.bound {
            return Err(Error::Unavailable);
        }
        self.consumed += 1;
        let (entries, rows) = (self.entries, self.rows);
        let ticket = if self.consumed < self.chunks {
            Some(issue(self)?)
        } else {
            None
        };
        Ok(DataResult::File {
            ticket,
            data: plain.value,
            entries,
            rows,
        })
    }
}

fn issue(mut file: Download) -> Result<String> {
    let token = uuid::Uuid::new_v4().to_string();
    file.expires = Instant::now() + LIFETIME;
    let mut tickets = FILES.lock();
    tickets.retain(|_, f| f.expires > Instant::now());
    if tickets.len() >= 64 {
        return Err(Error::Unavailable);
    }
    tickets.insert(token.clone(), file);
    drop(tickets);
    if let Ok(runtime) = tokio::runtime::Handle::try_current() {
        let key = token.clone();
        runtime.spawn(async move {
            tokio::time::sleep(LIFETIME).await;
            FILES.lock().remove(&key);
        });
    }
    Ok(token)
}

fn allowed(actor: &Actor, kind: &str) -> Result<Option<RegisterKind>> {
    let reg = match kind {
        "activity" => RegisterKind::Activity,
        "breach" => RegisterKind::Breach,
        "jobs" => {
            actor.require("compliance.jobs.read")?;
            actor.require("compliance.jobs.export")?;
            return Ok(None);
        }
        _ => return Err(Error::Invalid("export kind")),
    };
    actor.register(reg, "read")?;
    actor.register(reg, "export")?;
    Ok(Some(reg))
}

fn generate(
    conn: &Connection,
    actor: &Actor,
    file: &mut Download,
    mut filter: DataFilter,
) -> Result<()> {
    let reg = allowed(actor, &file.kind)?;
    if replication::incomplete(conn, actor.org)? {
        return Err(Error::Unavailable);
    }
    filter.offset = 0;
    filter.limit = 100;
    if reg.is_some() {
        file.line(&[
            "entry_id",
            "title",
            "description",
            "status",
            "owner_id",
            "owner_name",
            "asset_ids",
            "revision",
            "created_at",
            "updated_at",
            "legal_basis",
            "categories",
            "subjects",
            "recipients",
            "transfers",
            "erasure",
            "safeguards",
            "source",
            "detected_at",
            "severity",
            "impact",
            "measures",
            "dpa_notified_at",
            "subjects_notified_at",
        ])?;
    } else {
        file.line(&[
            "task_id",
            "actor_kind",
            "actor_id",
            "actor_name",
            "started_at",
            "operation",
            "origin",
            "status",
            "personal",
            "personal_source",
            "purpose",
            "purpose_revision",
            "reference_type",
            "activity_id",
            "inputs",
            "operation_id",
            "operation_kind",
            "attempt_id",
            "attempt_started_at",
            "attempt_finished_at",
            "attempt_status",
            "model_id",
            "model_version",
            "model_role",
            "version_source",
            "node_id",
            "performer_kind",
            "performer_id",
            "performer_name",
            "personal_assessed_at",
        ])?;
    }
    loop {
        let total = if let Some(kind) = reg {
            let DataResult::Records { rows, total, .. } =
                records::list(conn, actor, kind, &filter)?
            else {
                return Err(Error::Unavailable);
            };
            for row in rows {
                file.record(&row)?;
            }
            total
        } else {
            let (rows, total) = jobs::query(conn, actor, &filter, "")?;
            for matched in rows {
                let t = matched.row;
                let raised = jobs::raised(conn, actor.org, &t)?.map_or(String::new(), |(_, at)| at);
                let mut count = 0;
                for start in (0..t.attempts).step_by(40) {
                    for a in jobs::attempts(conn, actor, &t.task_id, start, 40)? {
                        if matched.attempts.contains(&a.attempt_id) {
                            file.task(&t, &raised, &a.inputs, Some(&a))?;
                            count += 1;
                        }
                    }
                }
                // Work that ended before its first model, or none of whose models matched, is
                // still a task on known data. Its line names no call and no model.
                if t.matching == 0 {
                    let run = jobs::run(conn, actor, &t.task_id)?;
                    file.task(
                        &t,
                        &raised,
                        run.as_ref().map_or(&[][..], |run| run.inputs.as_slice()),
                        None,
                    )?;
                }
                if count != t.matching {
                    return Err(Error::Unavailable);
                }
                file.entries += 1;
            }
            total
        };
        if file.entries == total {
            break;
        }
        if file.entries <= u64::from(filter.offset) {
            return Err(Error::Unavailable);
        }
        filter.offset = file.entries.try_into().map_err(|_| Error::Unavailable)?;
    }
    file.flush()?;
    file.file.rewind()?;
    Ok(())
}

pub(super) fn start(
    db: &DbPool,
    scope: &OrgContext,
    node: &str,
    kind: &str,
    filter: DataFilter,
) -> Result<DataResult> {
    let digest = digest(json(&filter)?.as_bytes());
    let file = {
        let conn = db.read().map_err(|_| Error::Unavailable)?;
        let snapshot = conn.unchecked_transaction()?;
        let actor = Actor::load(&snapshot, scope, node)?;
        allowed(&actor, kind)?;
        let mut file = Download::new(db, &actor, kind)?;
        generate(&snapshot, &actor, &mut file, filter)?;
        snapshot.commit()?;
        file
    };
    commit(db, |tx| {
        let actor = Actor::load(tx, scope, node)?;
        if actor.permissions != file.permissions {
            return Err(Error::Denied);
        }
        tx.execute("INSERT INTO compliance_export_log (export_id,org_id,actor_id,kind,scope_digest,entries,rows,created_at)
            VALUES (?1,?2,?3,?4,?5,?6,?7,?8)",
            params![file.key,file.org,file.actor,file.kind,digest,file.entries as i64,file.rows as i64,now()])?;
        Ok(())
    })?;
    let (entries, rows) = (file.entries, file.rows);
    Ok(DataResult::File {
        ticket: Some(issue(file)?),
        data: String::new(),
        entries,
        rows,
    })
}

pub(super) fn preview(db: &DbPool, actor: &Actor, identity: &str, text: &str) -> Result<String> {
    let mut file = Download::new(db, actor, identity)?;
    file.buffered.clear();
    file.append(text)?;
    file.flush()?;
    if file.chunks == 0 {
        return Err(Error::Unavailable);
    }
    file.file.rewind()?;
    issue(file)
}

fn take(db: &DbPool, org: &str, user: &str, ticket: &str) -> Result<Download> {
    {
        let mut files = FILES.lock();
        let valid = files.get(ticket).is_some_and(|f| {
            f.expires > Instant::now()
                && f.actor == user
                && f.org == org
                && f.db.ptr_eq(&Arc::downgrade(db))
        });
        if !valid {
            return Err(Error::Denied);
        }
        files.remove(ticket).ok_or(Error::Denied)
    }
}

pub(super) fn preview_page(
    db: &DbPool,
    actor: &Actor,
    identity: &str,
    ticket: &str,
) -> Result<DataResult> {
    let file = take(db, actor.org, actor.id, ticket)?;
    if file.kind != identity || file.permissions != actor.permissions {
        return Err(Error::Denied);
    }
    file.next()
}

pub(super) fn download(
    db: &DbPool,
    scope: &OrgContext,
    node: &str,
    ticket: &str,
) -> Result<DataResult> {
    let file = take(db, &scope.org_id, &scope.user_id, ticket)?;
    let finished = file.consumed + 1 == file.chunks;
    let key = file.key.clone();
    {
        let conn = db.read().map_err(|_| Error::Unavailable)?;
        let actor = Actor::load(&conn, scope, node)?;
        allowed(&actor, &file.kind)?;
        if file.permissions != actor.permissions {
            return Err(Error::Denied);
        }
        if replication::incomplete(&conn, actor.org)? {
            return Err(Error::Unavailable);
        }
    }
    let next = file.next()?;
    if finished {
        commit(db, |tx| {
            let actor = Actor::load(tx, scope, node)?;
            if tx.execute(
                "UPDATE compliance_export_log SET delivered_at=?4 WHERE export_id=?1 AND org_id=?2
                AND actor_id=?3 AND delivered_at IS NULL",
                params![key, actor.org, actor.id, now()],
            )? != 1
            {
                return Err(Error::Denied);
            }
            Ok(())
        })?;
    }
    Ok(next)
}
