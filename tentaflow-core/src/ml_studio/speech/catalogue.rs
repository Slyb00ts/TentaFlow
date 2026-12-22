// ============ File: catalogue.rs - Give every speech sample its own version and decision in the data catalogue ============
use crate::compliance::governance::{
    catalog::{self, Source},
    commit, id, now,
    training::voice::KIND,
    Error, Result,
};
use crate::db::DbPool;
use chrono::{Local, NaiveDateTime};
use rusqlite::{params, OptionalExtension};
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet};
use tentaflow_protocol::compliance::{AssetAssessment, TaskInput};

/// A voice may identify a person whatever was said, and nothing here listens to it. The rule only
/// keeps a recording from passing for checked data until a person decides about its version.
const RULE: &str = "rule/voice-recording";
const COMPONENT: &str = "catalog.ml_studio";

pub(super) struct Clip {
    pub id: i64,
    pub revision: i64,
    pub ms: i64,
    at: String,
    project: String,
    org: String,
    owner: String,
    project_name: String,
    source: String,
    language: String,
    digest: Option<String>,
}

struct Known {
    asset: String,
    version: String,
    digest: String,
    name: String,
    owner: Option<String>,
}

type Listed = HashMap<(String, String), Known>;

/// The moment of a recording as this node's clock shows it. SQLite keeps it in UTC.
pub(super) fn moment(at: &str) -> String {
    NaiveDateTime::parse_from_str(at, "%Y-%m-%d %H:%M:%S").map_or_else(
        |_| at.to_owned(),
        |utc| {
            let local = utc.and_utc().with_timezone(&Local);
            local.format("%Y-%m-%d %H:%M:%S").to_string()
        },
    )
}

/// One version covers the voice and everything written down about it, so a corrected transcript
/// makes another version and an approval alone does not. The recording is part of the digest:
/// without it nobody can confirm a guessed text.
pub(super) fn digest(wav: &[u8], texts: [Option<&str>; 4]) -> String {
    let mut state = Sha256::new();
    state.update(b"TentaFlow.SpeechSample\0");
    state.update(Sha256::digest(wav));
    for text in texts {
        state.update([u8::from(text.is_some())]);
        let text = text.unwrap_or_default();
        state.update((text.len() as u64).to_le_bytes());
        state.update(text.as_bytes());
    }
    hex::encode(state.finalize())
}

/// The recordings this node keeps: those approved in one project, or all of them.
pub(super) fn clips(pool: &DbPool, approved_in: Option<&str>) -> Result<Vec<Clip>> {
    let conn = pool.read().map_err(|_| Error::Unavailable)?;
    let mut statement = conn.prepare(
        "SELECT s.id,s.revision,s.duration_ms,s.captured_at,s.project_id,p.org_id,p.owner_user_id,p.name,
           s.source,s.language,c.digest FROM speech_samples s JOIN projects p ON p.project_id=s.project_id
         LEFT JOIN speech_changes c ON c.sample_id=s.id AND c.revision=s.revision
         WHERE ?1 IS NULL OR (s.project_id=?1 AND s.state='approved') ORDER BY s.id",
    )?;
    let clips = statement
        .query_map([approved_in], |r| {
            Ok(Clip {
                id: r.get(0)?,
                revision: r.get(1)?,
                ms: r.get(2)?,
                at: r.get(3)?,
                project: r.get(4)?,
                org: r.get(5)?,
                owner: r.get(6)?,
                project_name: r.get(7)?,
                source: r.get(8)?,
                language: r.get(9)?,
                digest: r.get(10)?,
            })
        })?
        .collect::<rusqlite::Result<_>>()?;
    Ok(clips)
}

/// What the catalogue shows of the recordings of this node.
fn listed(db: &DbPool, node: &str) -> Result<Listed> {
    let conn = db.read().map_err(|_| Error::Unavailable)?;
    let mut statement = conn.prepare(
        "SELECT a.org_id,a.native_id,a.asset_id,v.version_id,v.digest,a.name,a.owner_id FROM data_assets a
         JOIN data_versions v ON v.org_id=a.org_id AND v.asset_id=a.asset_id AND v.version_id=a.current_version
         WHERE a.kind=?1 AND a.removed_at IS NULL AND json_extract(v.manifest,'$.node')=?2",
    )?;
    let listed = statement
        .query_map([KIND, node], |r| {
            let known = Known {
                asset: r.get(2)?,
                version: r.get(3)?,
                digest: r.get(4)?,
                name: r.get(5)?,
                owner: r.get(6)?,
            };
            Ok(((r.get(0)?, r.get(1)?), known))
        })?
        .collect::<rusqlite::Result<_>>()?;
    Ok(listed)
}

impl Clip {
    /// The digest of this revision, measured once and kept with its entry in the history.
    fn measured(&self, pool: &DbPool) -> Result<String> {
        if let Some(digest) = &self.digest {
            return Ok(digest.clone());
        }
        let conn = pool.write().map_err(|_| Error::Unavailable)?;
        let digest = conn
            .query_row(
                "SELECT wav,language,original,transcript,comparison_text FROM speech_samples
                 WHERE id=?1 AND revision=?2",
                [self.id, self.revision],
                |r| {
                    let texts: [Option<String>; 4] = [r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?];
                    let wav = r.get_ref(0)?.as_blob()?;
                    Ok(digest(wav, texts.each_ref().map(Option::as_deref)))
                },
            )
            .optional()?
            .ok_or(Error::Conflict)?;
        conn.execute(
            "UPDATE speech_changes SET digest=?1 WHERE sample_id=?2 AND revision=?3",
            params![digest, self.id, self.revision],
        )?;
        Ok(digest)
    }

    /// The recording as an input of a model, at exactly this version.
    fn register(
        &self,
        pool: &DbPool,
        db: &DbPool,
        node: &str,
        listed: &Listed,
    ) -> Result<TaskInput> {
        let digest = self.measured(pool)?;
        let native = self.id.to_string();
        let name = format!("{} · {}", self.project_name, moment(&self.at));
        let known = listed.get(&(self.org.clone(), native.clone()));
        if let Some(known) = known.filter(|known| {
            known.digest == digest
                && known.name == name
                && known.owner.as_deref() == Some(self.owner.as_str())
        }) {
            let conn = db.read().map_err(|_| Error::Unavailable)?;
            return catalog::input(&conn, &self.org, &known.asset, &known.version, "");
        }
        commit(db, |tx| {
            let manifest = serde_json::json!({"node":node,"source":self.source,
                "language":self.language,"duration_ms":self.ms});
            let source = Source {
                kind: KIND,
                namespace: &self.project,
                native_id: &native,
                name: &name,
                owner: Some(&self.owner),
                source_version: &digest,
                digest: &digest,
                manifest: &manifest,
            };
            let input = catalog::register_in(tx, &self.org, source)?;
            if input.assessment_id.is_some() {
                return Ok(input);
            }
            let decision = AssetAssessment {
                assessment_id: id(),
                version_id: input.version_id.clone(),
                status: "uncertain".into(),
                categories: vec![],
                reason: "voice_recording".into(),
                detector: Some(RULE.into()),
                task_id: None,
                actor_id: COMPONENT.into(),
                created_at: now(),
            };
            catalog::assess(tx, &self.org, &input, decision, None)?;
            catalog::input(tx, &self.org, &input.asset_id, &input.version_id, "")
        })
    }
}

pub(super) fn inputs(
    pool: &DbPool,
    db: &DbPool,
    node: &str,
    clips: &[Clip],
) -> Result<Vec<TaskInput>> {
    let listed = listed(db, node)?;
    clips
        .iter()
        .map(|clip| clip.register(pool, db, node, &listed))
        .collect()
}

/// Brings the catalogue up to date with the recordings of this node. One that cannot be read now
/// is tried again with the next sweep and holds back no other.
pub(super) fn sweep(pool: &DbPool, db: &DbPool, node: &str) -> Result<()> {
    let listed = listed(db, node)?;
    let mut kept = HashSet::new();
    for clip in clips(pool, None)? {
        if let Err(error) = clip.register(pool, db, node, &listed) {
            tracing::warn!(sample = clip.id, %error, "speech sample not catalogued yet");
        }
        kept.insert((clip.org, clip.id.to_string()));
    }
    for (key, known) in listed {
        if !kept.contains(&key) {
            commit(db, |tx| {
                catalog::remove(tx, &key.0, &known.asset, &known.version)
            })?;
        }
    }
    Ok(())
}
