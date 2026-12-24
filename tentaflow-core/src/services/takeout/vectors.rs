// ===== File: services/takeout/vectors.rs - the step that takes the vectors of one search index =====
//
// An index cannot say what it holds. The database beside it can: it names every
// document with its fragments, and so every vector.

use std::collections::BTreeMap;
use std::io::Write;
use std::ops::Bound;
use std::path::PathBuf;

use anyhow::Result;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use tentaflow_sdk_spec::FieldValue;

use super::rows::Snapshot;
use super::run::{Rest, Run};
use super::state::Lost;
use super::tables::Group;
use crate::services::vector::backend::StoredVector;
use crate::services::vector::doc_vectors::ref_id_for;

/// Vectors read in one go.
const READ: usize = 512;
/// A file is closed after the document that filled it to this.
const FILE: u64 = 256 << 20;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Source {
    pub group: Group,
    /// Folder inside the folder of the group.
    pub under: String,
    pub org: String,
    pub scope: String,
    pub namespace: String,
    pub named: Named,
    pub database: PathBuf,
    /// About how many bytes the files will have.
    pub bytes: u64,
}

impl Source {
    pub fn place(&self) -> String {
        format!("{}/{}/vectors", self.group.folder(), self.under)
    }
}

/// Which tables of the database name the vectors.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Named {
    /// Files of the sources of a project.
    Project,
    /// The fragments a module writes down with the number of their vector.
    Module,
}

/// What the description says about one file with vectors.
#[derive(Debug, Serialize, Deserialize)]
struct Part {
    about: String,
    number: u32,
    /// The last document in it.
    last: String,
    vectors: u64,
}

pub fn take(run: &mut Run, step: i64, source: &Source) -> Result<Value> {
    let place = source.place();
    let mut note = json!({
        "folder": place,
        "about": "Fragments of documents with their vectors, for searching",
    });
    let opened = listed(source).and_then(|documents| {
        let (org, scope, namespace) = (&source.org, &source.scope, &source.namespace);
        let fields = run.indexes.declared_fields(org, scope, namespace)?;
        let fields: Vec<String> = fields.into_iter().map(|field| field.name).collect();
        Ok((documents, fields, run.indexes.get(org, scope, namespace)?))
    });
    let (documents, fields, index) = match opened {
        Ok(opened) => opened,
        Err(e) => {
            tracing::warn!(scope = source.scope, "takeout: {e:#}");
            run.state.miss(step, &place, Lost::Unreadable)?;
            return Ok(note);
        }
    };
    note["numbers_in_a_vector"] = index.dim().into();
    note["compared_by"] = index.metric().as_str().into();

    let mut pace = run.pace(Rest::Long, None);
    let start = format!("{place}/{}-", source.namespace);
    let mut before: Option<Part> = match run.state.last_about(&start)? {
        Some(about) => Some(serde_json::from_str(&about)?),
        None => None,
    };
    loop {
        let after = match &before {
            Some(part) => Bound::Excluded(part.last.as_str()),
            None => Bound::Unbounded,
        };
        let mut left = documents
            .range::<str, _>((after, Bound::Unbounded))
            .peekable();
        if left.peek().is_none() {
            break;
        }
        let mut part = Part {
            about: "Fragments of documents with their vectors".into(),
            number: before.as_ref().map_or(1, |part| part.number + 1),
            last: String::new(),
            vectors: 0,
        };
        let path = format!("{start}{:04}.jsonl", part.number);
        run.show(source.group, &path);
        let mut draft = run.draft()?;
        for (document, refs) in left {
            let mut found = 0;
            for some in refs.chunks(READ) {
                let read = match index.fetch(some, &fields) {
                    Ok(read) => read,
                    Err(e) => {
                        tracing::warn!(scope = source.scope, document, "takeout: {e}");
                        break;
                    }
                };
                for vector in read {
                    let line = line(vector)?;
                    draft.write_all(&line).map_err(|e| run.blocked(&e))?;
                    found += 1;
                    pace.beat(line.len())?;
                }
            }
            if found < refs.len() {
                run.state
                    .miss(step, &format!("{place}/{document}"), Lost::Unreadable)?;
            }
            part.vectors += found as u64;
            part.last = document.clone();
            if draft.size() >= FILE {
                break;
            }
        }
        run.keep(step, source.group, &path, &path, draft, &part)?;
        before = Some(part);
    }
    note["documents"] = documents.len().into();
    Ok(note)
}

/// By document, the numbers of its vectors.
fn listed(source: &Source) -> Result<BTreeMap<String, Vec<u64>>> {
    let snapshot = Snapshot::open(&source.database)?;
    let mut documents: BTreeMap<String, Vec<u64>> = BTreeMap::new();
    match source.named {
        Named::Project => {
            let files = snapshot.listed(
                "SELECT file_id, CAST(chunk_count AS TEXT), '', '' FROM source_files \
                 WHERE status = 'ready' AND chunk_count > 0",
            )?;
            for [file, fragments, ..] in files {
                let refs = (0..fragments.parse::<u64>()?)
                    .map(|number| ref_id_for(&file, number))
                    .collect();
                documents.insert(file, refs);
            }
        }
        Named::Module => {
            let fragments = snapshot.listed(
                "SELECT document_id, CAST(vector_ref AS TEXT), '', '' FROM chunks \
                 WHERE vector_ref > 0 ORDER BY chunk_index",
            )?;
            for [document, reference, ..] in fragments {
                documents
                    .entry(document)
                    .or_default()
                    .push(reference.parse()?);
            }
        }
    }
    Ok(documents)
}

fn line(vector: StoredVector) -> Result<Vec<u8>> {
    let mut held = Map::new();
    held.insert("vector_ref".into(), vector.ref_id.into());
    for field in vector.fields {
        let value = match field.value {
            FieldValue::Str(text) => text.into(),
            FieldValue::Int(number) => number.into(),
            FieldValue::Float(number) => number.into(),
            FieldValue::Bool(yes) => yes.into(),
        };
        held.insert(field.name, value);
    }
    let mut line = serde_json::to_vec(&held)?;
    line.pop();
    line.extend_from_slice(b",\"vector\":");
    serde_json::to_writer(&mut line, &vector.vector)?;
    line.extend_from_slice(b"}\n");
    Ok(line)
}
