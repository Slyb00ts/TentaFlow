// ============ File: passages.rs - Tie the passages that survive retrieval to immutable versions on their own execution branch. ============

use super::{catalog, commit, digest, jobs::Lineage, Error, Result};
use crate::db::DbPool;
use crate::project_studio::knowledge::KnowledgeHit;
use indexmap::IndexSet;
use rusqlite::{params, OptionalExtension, Transaction};
use serde_json::Value;
use tentaflow_protocol::compliance::TaskInput;

/// What a summary of a document has in place of the number of a fragment.
const SUMMARY: u32 = u32::MAX;

/// A call given more fragments than this names their document alone. Each name is an input of the
/// check and of every model tried, and all of them are replicated.
const NAMED: usize = 40;

/// What a call was given of a document, in the form the task card reads.
fn selection(ordinal: u32, characters: usize, sha256: &str) -> String {
    let summary = ordinal == SUMMARY;
    serde_json::json!({
        "kind":if summary {"summary"} else {"passage"},
        "chunk":(!summary).then_some(ordinal),
        "characters":characters,
        "sha256":sha256,
    })
    .to_string()
}

/// Names the `fragments` of the document `asset` that one call is given, in place of the whole
/// document `line` was bound to. The index is not asked: a fragment is embedded before it gets
/// there, and until then an equal one belongs to an earlier version. The document stays named as
/// a whole when the call may hold other data as well.
pub(crate) fn narrow<'a>(
    line: &mut Lineage,
    asset: &str,
    fragments: impl ExactSizeIterator<Item = (u64, &'a str)>,
) {
    let [document] = &line.inputs[..] else {
        return;
    };
    if line.guest
        || line.records.is_some()
        || !line.passages.is_empty()
        || document.asset_id != asset
        || !document.selection.is_empty()
        || !(1..=NAMED).contains(&fragments.len())
    {
        return;
    }
    let named: Option<Vec<_>> = fragments
        .map(|(ordinal, text)| {
            let ordinal = u32::try_from(ordinal).ok().filter(|n| *n != SUMMARY)?;
            Some(TaskInput {
                selection: selection(ordinal, text.chars().count(), &digest(text.as_bytes())),
                ..document.clone()
            })
        })
        .collect();
    if let Some(named) = named {
        line.inputs = named;
    }
}

// This is a local index over the local vector store. The immutable asset/version pairs and the
// record of each use travel in the same replication stream as every other dataset.
pub(crate) fn index<'a>(
    db: &DbPool,
    org: &str,
    source: &TaskInput,
    passages: impl Iterator<Item = (u64, &'a str)>,
) -> Result<()> {
    commit(db, |tx| {
        let mut stmt=tx.prepare(
            "INSERT INTO data_indexed_chunks(org_id,asset_id,version_id,ordinal,content_digest)
             VALUES(?1,?2,?3,?4,?5)
             ON CONFLICT(org_id,asset_id,ordinal,content_digest) DO UPDATE SET version_id=excluded.version_id")?;
        for (ordinal, content) in passages {
            let ordinal = i64::try_from(ordinal).map_err(|_| Error::Invalid("chunk"))?;
            stmt.execute(params![
                org,
                source.asset_id,
                source.version_id,
                ordinal,
                digest(content.as_bytes())
            ])?;
        }
        Ok(())
    })
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) struct Passage {
    handle: String,
    document: String,
    ordinal: u32,
    full_digest: String,
    selected_digest: String,
    characters: usize,
}

pub(crate) type Passages = IndexSet<Passage>;

/// The version of a project file whose content is `sha256`, as the input of a call that is given
/// `chunks` read back from the index. Every one of them must be recorded as a fragment of that
/// very version. `kind` is how the catalogue lists the file: `project_file` or `project_url`.
pub(crate) fn indexed_input(
    db: &DbPool,
    org: &str,
    kind: &str,
    project: &str,
    file: &str,
    sha256: &str,
    chunks: &[(i64, String)],
) -> Result<TaskInput> {
    let asset = catalog::asset_id(org, kind, project, file)?;
    let conn = db.read().map_err(|_| Error::Unavailable)?;
    let version: String = conn
        .query_row(
            "SELECT version_id FROM data_versions
         WHERE org_id=?1 AND asset_id=?2 AND digest=?3 AND source_version=?3",
            params![org, asset, sha256],
            |row| row.get(0),
        )
        .optional()?
        .ok_or(Error::Review("index_version_unknown"))?;
    let mut statement = conn.prepare(
        "SELECT EXISTS(SELECT 1 FROM data_indexed_chunks
           WHERE org_id=?1 AND asset_id=?2 AND version_id=?3 AND ordinal=?4 AND content_digest=?5)",
    )?;
    for (ordinal, text) in chunks {
        if !statement.query_row(
            params![org, asset, version, ordinal, digest(text.as_bytes())],
            |row| row.get::<_, bool>(0),
        )? {
            return Err(Error::Review("index_version_conflict"));
        }
    }
    catalog::input(&conn, org, &asset, &version, "")
}

impl Passage {
    pub(crate) fn selected(hit: &KnowledgeHit, text: &str) -> Self {
        Self::part(&hit.handle, &hit.file_id, hit.chunk_index, &hit.text, text)
    }

    /// `shown` is what a model was given of the stored fragment `full`.
    pub(crate) fn part(
        handle: &str,
        document: &str,
        ordinal: u32,
        full: &str,
        shown: &str,
    ) -> Self {
        Self {
            handle: handle.into(),
            document: document.into(),
            ordinal,
            full_digest: digest(full.as_bytes()),
            selected_digest: digest(shown.as_bytes()),
            characters: shown.chars().count(),
        }
    }

    pub(crate) fn whole(hit: &KnowledgeHit) -> Self {
        Self::selected(hit, &hit.text)
    }

    pub(crate) fn summary(handle: &str, file: &str, text: &str) -> Self {
        let hash = digest(text.as_bytes());
        Self {
            handle: handle.into(),
            document: file.into(),
            ordinal: SUMMARY,
            full_digest: hash.clone(),
            selected_digest: hash,
            characters: text.chars().count(),
        }
    }

    /// A fragment that a flow carries as JSON, when the row names the document it comes from.
    /// `source` is the handle of the only source the run searches, for rows that name none.
    fn carried(row: &Value, source: Option<&str>, shown: &str) -> Option<Self> {
        let field = |key: &str| row[key].as_str().filter(|value| !value.is_empty());
        Some(Self {
            handle: field("handle").or(source)?.to_owned(),
            document: field("doc_id")?.to_owned(),
            ordinal: u32::try_from(row["chunk_index"].as_u64()?).ok()?,
            full_digest: digest(field("text")?.as_bytes()),
            selected_digest: digest(shown.as_bytes()),
            characters: shown.chars().count(),
        })
    }

    /// The stored fragment and the part of it that was shown.
    pub(super) fn digests(&self) -> [&str; 2] {
        [&self.full_digest, &self.selected_digest]
    }

    fn resolve(&self, tx: &Transaction, org: &str) -> Result<TaskInput> {
        let summary = self.ordinal == SUMMARY;
        let selection = selection(self.ordinal, self.characters, &self.selected_digest);
        let mut file: Option<String> = None;
        if let Some(project) = self.handle.strip_prefix("project:") {
            for kind in ["project_file", "project_url"] {
                let asset = catalog::asset_id(org, kind, project, &self.document)?;
                if file.is_none() {
                    file = tx
                        .query_row(
                            "SELECT name FROM data_assets WHERE org_id=?1 AND asset_id=?2",
                            params![org, asset],
                            |row| row.get(0),
                        )
                        .optional()?;
                }
                let version: Option<String> = tx
                    .query_row(
                        "SELECT version_id FROM data_indexed_chunks
                     WHERE org_id=?1 AND asset_id=?2 AND ordinal=?3 AND content_digest=?4",
                        params![org, asset, self.ordinal, self.full_digest],
                        |row| row.get(0),
                    )
                    .optional()?;
                if let Some(version) = version {
                    return catalog::input(tx, org, &asset, &version, &selection);
                }
            }
        }
        // An external source or an older index may have no provable parent file.
        // Fingerprint the actual material instead of assuming it was the current version.
        let source_key = digest(self.handle.as_bytes());
        let doc = digest(self.document.as_bytes());
        let key = format!("{doc}/{}", self.ordinal);
        let place = if summary {
            "Streszczenie".to_owned()
        } else {
            format!("Fragment {}", self.ordinal.saturating_add(1))
        };
        // The catalogue names a project's own file. A document of another source has
        // no name here, and the key it goes by there may hold personal data.
        let label = format!(
            "{place} · {}",
            file.as_deref().unwrap_or("źródło zewnętrzne")
        );
        let mut input = catalog::register_in(
            tx,
            org,
            catalog::Source {
                kind: "knowledge",
                namespace: &source_key,
                native_id: &key,
                name: &label,
                owner: None,
                source_version: &self.full_digest,
                digest: &self.full_digest,
                manifest: &serde_json::json!({"origin":if self.handle.starts_with("addon:"){"addon"}else{"project"},
                 "document":doc,"chunk":(!summary).then_some(self.ordinal)}),
            },
        )?;
        input.selection = selection;
        Ok(input)
    }
}

/// Adds the fragments of `rows` in the wording `shown` gives them. A fragment that is already
/// there came from the search itself, which knew its stored text: a row may hold only a part.
pub(crate) fn carry<'a>(
    passages: &mut Passages,
    rows: impl IntoIterator<Item = (&'a Value, String)>,
    source: Option<&str>,
) {
    for passage in rows
        .into_iter()
        .filter_map(|(row, shown)| Passage::carried(row, source, &shown))
    {
        let there = passages.iter().any(|known| {
            known.ordinal == passage.ordinal
                && known.document == passage.document
                && known.handle == passage.handle
        });
        if !there {
            passages.insert(passage);
        }
    }
}

pub(crate) fn resolve(
    db: &DbPool,
    org: &str,
    reads: &Passages,
    mut inputs: Vec<TaskInput>,
) -> Result<Vec<TaskInput>> {
    if reads.is_empty() {
        return Ok(inputs);
    }
    if reads.len() > 4096 {
        return Err(Error::Review("too_many_inputs"));
    }
    commit(db, |tx| {
        for passage in reads {
            inputs.push(passage.resolve(tx, org)?);
        }
        Ok(inputs)
    })
}
