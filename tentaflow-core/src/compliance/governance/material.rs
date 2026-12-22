// ============ File: material.rs - Give a controlled version to data handed straight to a model, outside every catalogued source. ============

use super::{
    attachments::{Attachments, Block},
    catalog::{self, Scan, Source},
    commit, digest, id,
    jobs::{Lineage, Trace},
    now, Error, Result,
};
use crate::compliance::privacy::{detector, inspection::Finding};
use crate::db::DbPool;
use base64::{engine::general_purpose::STANDARD, Engine};
use rusqlite::{params, OptionalExtension, Transaction};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{
    borrow::Cow,
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};
use tentaflow_protocol::compliance::{AssetAssessment, DataExtent, TaskInput};

/// Names the rules of the fingerprint. Other rules need another name, or two different
/// sets could share a version.
const FORMAT: &str = "TentaFlow.DirectInput.1";

/// A manifest lists this many elements and counts the rest. The fingerprint covers all of them.
const LISTED: usize = 256;

/// A shorter text can be guessed from its digest (a name, a number), so the manifest gives only
/// its size.
const GUESSABLE: u64 = 128;

/// Reads what `extent` needs out of the manifest of the version `v`, and nothing about its elements.
pub(super) const STATED: &str = "json_extract(v.manifest,'$.format','$.elements','$.bytes')";

/// The count and the size of a set handed straight to a model. The manifests of other sources
/// may use the same words for other things, so only this format is taken at its word.
pub(super) fn extent(stated: &str) -> Option<DataExtent> {
    let (format, elements, bytes): (String, u64, u64) = serde_json::from_str(stated).ok()?;
    (format == FORMAT).then_some(DataExtent { elements, bytes })
}

/// The way in that the files attached to messages share, whatever part of the system carries the
/// conversation on: one file is one entry of the catalogue.
const CHAT: &str = "chat";

/// The only form of sound that the models listening to a meeting are given.
const PCM: &str = "pcm16 16000";

/// Reasons shown in the catalogue.
const SCANNED: &str = "material_scanned";
const INCOMPLETE: &str = "material_incomplete";
const BINARY: &str = "material_binary";
const UNCHECKED: &str = "classifier_unavailable";

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Kind {
    /// Documents and records to embed, rank or process.
    Text,
    /// What tools answered: web pages, files, records of other systems.
    Answer,
    Image,
    Audio,
    /// A page of a document handed over as a picture or a file.
    Page,
    /// A text file that a person attached to a message.
    File,
}

impl Kind {
    fn key(self) -> &'static str {
        match self {
            Self::Text => "direct_text",
            Self::Answer => "direct_answer",
            Self::Image => "direct_image",
            Self::Audio => "direct_audio",
            Self::Page => "direct_page",
            Self::File => "chat_file",
        }
    }

    fn title(self) -> &'static str {
        match self {
            Self::Text => "Teksty przekazane do modelu",
            Self::Answer => "Wyniki narzędzi przekazane do modelu",
            Self::Image => "Obrazy przekazane do modelu",
            Self::Audio => "Nagrania przekazane do modelu",
            Self::Page => "Strony dokumentów przekazane do modelu",
            Self::File => "Plik z czatu",
        }
    }

    /// Whether the text detector reads it. It has nothing to say about a picture or a sound.
    fn readable(self) -> bool {
        matches!(self, Self::Text | Self::Answer | Self::File)
    }
}

/// What the texts of a call are. Only the code that put the call together knows it, and nothing
/// a client sends besides the texts themselves changes it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Texts {
    /// Taken as sent: a list is a set of data, a lone text is something a person said.
    #[default]
    AsSent,
    /// Pieces of stored material, also when only one is left in the batch.
    Stored,
    /// Questions to search with, also when there are several.
    Questions,
}

/// One element handed to the model. Only its form, size and digest leave this module.
pub(crate) struct Part<'a> {
    kind: Kind,
    form: Cow<'static, str>,
    data: Cow<'a, [u8]>,
}

impl<'a> Part<'a> {
    pub(crate) fn text(text: &'a str) -> Self {
        Self {
            kind: Kind::Text,
            form: "text".into(),
            data: text.as_bytes().into(),
        }
    }

    pub(crate) fn answer(text: Cow<'a, str>) -> Self {
        Self {
            kind: Kind::Answer,
            form: "text".into(),
            data: match text {
                Cow::Borrowed(text) => text.as_bytes().into(),
                Cow::Owned(text) => text.into_bytes().into(),
            },
        }
    }

    pub(crate) fn file(kind: Kind, data: impl Into<Cow<'a, [u8]>>) -> Self {
        Self {
            kind,
            form: "file".into(),
            data: data.into(),
        }
    }

    /// The same bytes make another picture under other dimensions.
    pub(crate) fn frame(rgb: impl Into<Cow<'a, [u8]>>, width: u32, height: u32) -> Self {
        Self {
            kind: Kind::Image,
            form: format!("rgb24 {width}x{height}").into(),
            data: rgb.into(),
        }
    }

    /// A picture in a data URI. An address that carries no data has nothing to fingerprint.
    pub(crate) fn image(uri: &'a str) -> Option<Self> {
        let (_, data) = uri.strip_prefix("data:")?.split_once(";base64,")?;
        Some(Self::encoded(Kind::Image, data))
    }

    /// Decoded, so that one file gives one digest whichever way it came. What does not decode is
    /// fingerprinted as sent: whether to accept it is for the model's service to say.
    pub(crate) fn encoded(kind: Kind, data: &'a str) -> Self {
        match STANDARD.decode(data) {
            Ok(bytes) => Self::file(kind, bytes),
            Err(_) => Self {
                kind,
                form: "undecoded".into(),
                data: data.as_bytes().into(),
            },
        }
    }

    /// A picture that a model reads as a document is a page of it.
    pub(crate) fn as_page(&mut self) {
        if self.kind == Kind::Image {
            self.kind = Kind::Page;
        }
    }

    pub(crate) fn shared(&self) -> Part<'_> {
        Part {
            kind: self.kind,
            form: self.form.clone(),
            data: Cow::Borrowed(&self.data),
        }
    }

    pub(crate) fn into_owned(self) -> Part<'static> {
        Part {
            kind: self.kind,
            form: self.form,
            data: Cow::Owned(self.data.into_owned()),
        }
    }
}

/// A sound that went to a model outside Core, as `Part::pcm` would describe it. Whoever listened
/// tells how much it was and its digest, so Core never holds the sound itself.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Sound {
    bytes: u64,
    sha256: String,
}

impl Sound {
    pub(crate) fn of(pcm: &[u8]) -> Self {
        Self {
            bytes: pcm.len() as u64,
            sha256: digest(pcm),
        }
    }

    /// `None` for words that describe no sound.
    pub(crate) fn told(samples: u64, sha256: String) -> Option<Self> {
        let hex = |c: u8| matches!(c, b'0'..=b'9' | b'a'..=b'f');
        Some(Self {
            bytes: samples.checked_mul(2).filter(|bytes| *bytes > 0)?,
            sha256: Some(sha256).filter(|s| s.len() == 64 && s.bytes().all(hex))?,
        })
    }

    pub(crate) fn register(&self, db: &DbPool, trace: &Trace) -> Result<TaskInput> {
        let element = Element {
            form: PCM.into(),
            bytes: self.bytes,
            sha256: self.sha256.clone(),
        };
        version(db, trace, Kind::Audio, &[element])
    }
}

/// A file whose content Core hands over in another form: a document as pictures of its pages,
/// an attached text as a part of a message.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Original {
    pub(super) bytes: u64,
    pub(super) sha256: String,
}

impl Original {
    pub(crate) fn of(data: &[u8]) -> Self {
        Self {
            bytes: data.len() as u64,
            sha256: digest(data),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Page {
    original: Arc<Original>,
    number: u32,
}

/// The pages Core rendered during this work, by the digest of the picture. The picture a call
/// hands over is what ties it to the document: the numbers and digests that travel through a
/// flow can be changed by any of its blocks, so they are not taken as evidence.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Pages(Arc<BTreeMap<String, Page>>);

impl Pages {
    /// `index` counts from zero. Pages that look the same keep the number of the first one.
    pub(crate) fn add(&mut self, original: &Arc<Original>, index: u32, picture: String) {
        Arc::make_mut(&mut self.0)
            .entry(picture)
            .or_insert_with(|| Page {
                original: original.clone(),
                number: index.saturating_add(1),
            });
    }
}

/// What the catalogue keeps of an element.
struct Element {
    form: Cow<'static, str>,
    bytes: u64,
    sha256: String,
}

impl Element {
    fn listed(&self, kind: Kind) -> Value {
        let mut row = json!({"form": self.form, "bytes": self.bytes});
        if !kind.readable() || self.bytes >= GUESSABLE {
            row["sha256"] = json!(self.sha256);
        }
        row
    }
}

/// Covers the content, the order and the boundaries of the elements: each goes in with its form,
/// size and digest, so moving a cut between two texts gives another version.
fn fingerprint(kind: Kind, set: &[Element]) -> String {
    let mut hash = Sha256::new();
    let mut add = |bytes: &[u8]| {
        hash.update((bytes.len() as u64).to_le_bytes());
        hash.update(bytes);
    };
    add(FORMAT.as_bytes());
    add(kind.key().as_bytes());
    add(&(set.len() as u64).to_le_bytes());
    for element in set {
        add(element.form.as_bytes());
        add(&element.bytes.to_le_bytes());
        add(element.sha256.as_bytes());
    }
    hex::encode(hash.finalize())
}

/// One set of the call with its version.
pub(crate) struct Handed {
    kind: Kind,
    /// Places of its elements among all the call hands over of this kind.
    places: Vec<usize>,
    pub input: TaskInput,
}

impl Handed {
    /// Whether this is a page of `document`, which the work was given as a whole.
    pub(crate) fn is_page_of(&self, document: &TaskInput) -> bool {
        document.selection.is_empty()
            && !self.input.selection.is_empty()
            && self.input.asset_id == document.asset_id
            && self.input.version_id == document.version_id
    }
}

/// Gives every kind of data in `parts` a version before the call that uses it, and leaves out
/// what `line` ties to a source of its own: a file, a dataset, a camera, the records of a topic,
/// a fragment that a search returned. A run bound to such a source can still use tools, and
/// their answers are other data. A page that Core rendered counts as a part of its document:
/// the one the work was given, or the document itself when nothing else accounts for it.
///
/// One asset stands for one way in: the organization, the channel and the kind of data. Every
/// distinct set is a version of it, so the catalogue does not grow with the number of calls and
/// a repeated call finds the version it made.
pub(crate) fn bind(
    db: &DbPool,
    trace: &Trace,
    line: &Lineage,
    parts: Vec<Part<'_>>,
) -> Result<Vec<Handed>> {
    let sourced = !line.guest && (!line.inputs.is_empty() || line.records.is_some());
    let known: BTreeSet<&str> = line
        .passages
        .iter()
        .flat_map(|passage| passage.digests())
        .chain(line.quoted.iter().map(String::as_str))
        .collect();
    let mut counts: BTreeMap<Kind, usize> = BTreeMap::new();
    let mut sets: BTreeMap<Kind, (Vec<usize>, Vec<Element>)> = BTreeMap::new();
    let mut pages: Vec<(String, &Page)> = Vec::new();
    for part in parts {
        let covered = sourced && part.kind != Kind::Answer;
        if covered && line.pages.0.is_empty() {
            continue;
        }
        let sha256 = digest(&part.data);
        if let Some(page) = line.pages.0.get(&sha256) {
            if !pages.iter().any(|(picture, _)| *picture == sha256) {
                pages.push((sha256, page));
            }
            continue;
        }
        if covered {
            continue;
        }
        let count = counts.entry(part.kind).or_default();
        let place = *count;
        *count += 1;
        if !known.contains(sha256.as_str()) {
            let (places, set) = sets.entry(part.kind).or_default();
            places.push(place);
            set.push(Element {
                form: part.form,
                bytes: part.data.len() as u64,
                sha256,
            });
        }
    }
    let mut handed = sets
        .into_iter()
        .map(|(kind, (places, set))| {
            Ok(Handed {
                kind,
                places,
                input: version(db, trace, kind, &set)?,
            })
        })
        .collect::<Result<Vec<_>>>()?;
    for (picture, page) in pages {
        let mut input = match given(db, &trace.org, line, &page.original)? {
            Some(document) => document,
            None if sourced => continue,
            None => {
                let whole = Element {
                    form: "file".into(),
                    bytes: page.original.bytes,
                    sha256: page.original.sha256.clone(),
                };
                version(db, trace, Kind::Page, &[whole])?
            }
        };
        input.selection =
            json!({"kind": "page", "page": page.number, "sha256": picture}).to_string();
        handed.push(Handed {
            kind: Kind::Page,
            places: Vec::new(),
            input,
        });
    }
    Ok(handed)
}

/// Gives every file that a call was handed an entry of its own, so the catalogue shows each with
/// the decision about it. Only the content identifies a file: from another person of the
/// organization the same one is the same entry. Its name, and whose conversation it stood in,
/// are not kept.
pub(crate) fn attached(db: &DbPool, trace: &Trace, held: &Attachments) -> Result<Vec<Handed>> {
    let mut handed = Vec::new();
    for (place, blocks) in held.by_file().into_iter().enumerate() {
        let input = chat_file(db, trace, blocks[0])?;
        let whole = blocks.iter().copied().find(|block| block.is_whole());
        let shown = whole.map_or(blocks, |whole| vec![whole]);
        handed.extend(shown.into_iter().map(|block| Handed {
            kind: Kind::File,
            places: vec![place],
            input: TaskInput {
                selection: block.selection(GUESSABLE),
                ..input.clone()
            },
        }));
    }
    Ok(handed)
}

fn chat_file(db: &DbPool, trace: &Trace, block: &Block) -> Result<TaskInput> {
    let kind = Kind::File;
    let original = block.original();
    let element = Element {
        form: "file".into(),
        bytes: original.bytes,
        sha256: original.sha256.clone(),
    };
    let digest = fingerprint(kind, std::slice::from_ref(&element));
    let manifest = json!({
        "format": FORMAT,
        "elements": 1,
        "bytes": element.bytes,
        "unlisted": 0,
        "items": [element.listed(kind)],
    });
    // The same content may come again under another ending, and must not rename its entry.
    let known: Option<String> = db
        .read()
        .map_err(|_| Error::Unavailable)?
        .query_row(
            "SELECT name FROM data_assets
             WHERE org_id=?1 AND kind=?2 AND namespace_id=?3 AND native_id=?4",
            params![trace.org, kind.key(), CHAT, digest],
            |r| r.get(0),
        )
        .optional()?;
    // The dashboard reads the type and the size out of it, and says the rest in its language.
    let name = known.unwrap_or_else(|| {
        let size = format!("{} B", element.bytes);
        [Some(kind.title().to_owned()), block.file_type(), Some(size)]
            .into_iter()
            .flatten()
            .collect::<Vec<_>>()
            .join(" · ")
    });
    let source = Source {
        kind: kind.key(),
        namespace: CHAT,
        native_id: &digest,
        name: &name,
        owner: None,
        source_version: &digest,
        digest: &digest,
        manifest: &manifest,
    };
    catalog::register(db, &trace.org, source)
}

/// The input of the work that is this very document.
fn given(db: &DbPool, org: &str, line: &Lineage, original: &Original) -> Result<Option<TaskInput>> {
    let conn = db.read().map_err(|_| Error::Unavailable)?;
    for input in &line.inputs {
        let same: bool = conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM data_versions
             WHERE org_id=?1 AND asset_id=?2 AND version_id=?3 AND digest=?4)",
            params![org, input.asset_id, input.version_id, original.sha256],
            |r| r.get(0),
        )?;
        if same {
            return Ok(Some(input.clone()));
        }
    }
    Ok(None)
}

fn version(db: &DbPool, trace: &Trace, kind: Kind, set: &[Element]) -> Result<TaskInput> {
    let digest = fingerprint(kind, set);
    let items: Vec<_> = set
        .iter()
        .take(LISTED)
        .map(|element| element.listed(kind))
        .collect();
    let manifest = json!({
        "format": FORMAT,
        "elements": set.len(),
        "bytes": set.iter().map(|element| element.bytes).sum::<u64>(),
        "unlisted": set.len() - items.len(),
        "items": items,
    });
    // The channel ends the name: the dashboard shows both in the reader's language.
    let name = format!("{} · {}", kind.title(), trace.origin);
    let source = Source {
        kind: kind.key(),
        namespace: &trace.origin,
        native_id: kind.key(),
        name: &name,
        owner: None,
        source_version: &digest,
        digest: &digest,
        manifest: &manifest,
    };
    let settled = |input: &TaskInput| kind.readable() || input.assessment_id.is_some();
    if let Some(input) = catalog::current(db, &trace.org, &source)?.filter(settled) {
        return Ok(input);
    }
    commit(db, |tx| {
        let input = catalog::register_in(tx, &trace.org, source)?;
        if settled(&input) {
            return Ok(input);
        }
        unread(tx, trace, &input, "unreadable", BINARY)
    })
}

/// Says why the detector read nothing, unless something is known about the version already.
fn unread(
    tx: &Transaction,
    trace: &Trace,
    input: &TaskInput,
    status: &str,
    reason: &str,
) -> Result<TaskInput> {
    let basis = catalog::input(tx, &trace.org, &input.asset_id, &input.version_id, "")?;
    if basis.assessment_id.is_some() {
        return Ok(basis);
    }
    let decision = AssetAssessment {
        assessment_id: id(),
        version_id: input.version_id.clone(),
        status: status.into(),
        categories: vec![],
        reason: reason.into(),
        detector: Some(detector()),
        task_id: Some(trace.task_id.clone()),
        actor_id: trace.actor_id.clone(),
        created_at: now(),
    };
    catalog::assess(
        tx,
        &trace.org,
        &basis,
        decision,
        trace.actor_user_id.as_deref(),
    )?;
    catalog::input(tx, &trace.org, &input.asset_id, &input.version_id, "")
}

/// Records what the check of the request said about each set, and returns the sets with the
/// decisions now in force, for the evidence of the call. `found` holds a finding for every
/// element, in the order of the parts. `outcome` is that of the whole check: one stopped halfway
/// read only a part, one that failed says nothing about the data. An attached file is read apart
/// from the rest, so one that was read to its end has its answer whatever stopped the others.
pub(crate) fn assess<T>(
    db: &DbPool,
    trace: &Trace,
    handed: &[Handed],
    found: BTreeMap<Kind, Vec<Finding>>,
    outcome: &Result<T>,
) -> Result<Vec<TaskInput>> {
    let read = match outcome {
        Ok(_) => Some(true),
        Err(Error::Review(_) | Error::Denied | Error::Invalid(_)) => Some(false),
        Err(_) => None,
    };
    for set in handed.iter().filter(|set| set.kind.readable()) {
        let findings = found.get(&set.kind).map(Vec::as_slice).unwrap_or_default();
        let read = match set.kind {
            Kind::File => {
                let settled = |place: &usize| findings.get(*place).is_some_and(|found| found.whole);
                match set.places.iter().all(settled) {
                    true => Some(true),
                    false => read.and(Some(false)),
                }
            }
            _ => read,
        };
        match read {
            Some(whole) => {
                let mut scan = Scan {
                    categories: BTreeSet::new(),
                    review: None,
                    whole,
                    reasons: [SCANNED, INCOMPLETE],
                };
                for finding in set.places.iter().filter_map(|place| findings.get(*place)) {
                    scan.categories.extend(finding.categories.iter().cloned());
                    scan.review = scan.review.or(finding.review);
                }
                catalog::record_scan(db, trace, &set.input, scan)?;
            }
            None => {
                commit(db, |tx| unread(tx, trace, &set.input, "failed", UNCHECKED))?;
            }
        }
    }
    let conn = db.read().map_err(|_| Error::Unavailable)?;
    handed
        .iter()
        .map(|Handed { input, .. }| {
            catalog::input(
                &conn,
                &trace.org,
                &input.asset_id,
                &input.version_id,
                &input.selection,
            )
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::flow_engine::dispatcher::{FlowActor, FlowOrigin};
    use crate::services::org::DEFAULT_ORG_ID;
    use tentaflow_protocol::ChatAttachment;

    /// The dashboard counts this digest anew for a file the reader holds and compares it with one
    /// stored at any time before. The expected value was counted apart from both codes, and
    /// `attachment.test.js` holds the dashboard to the same one.
    #[test]
    fn the_stored_digest_of_an_attached_file_answers_to_its_original_bytes_for_good() {
        let conn = rusqlite::Connection::open_in_memory().unwrap();
        crate::db::migrations::run(&conn).unwrap();
        let db = Arc::new(crate::db::Db::from_connection(conn));
        let actor = FlowActor::system_component("test");
        let (org, line) = (Some(DEFAULT_ORG_ID), Lineage::default());
        let trace = Trace::resolve(&db, "node", org, &actor, FlowOrigin::Chat, &line).unwrap();
        let file = ChatAttachment {
            name: "plan.txt".into(),
            content: "\u{feff}Plan prac\n".into(),
        };

        let (_, sent) = Attachments::compose("", &[file]).unwrap();
        let input = attached(&db, &trace, &sent).unwrap().remove(0).input;

        let conn = db.read().unwrap();
        let sql = "SELECT digest FROM data_versions WHERE version_id=?1";
        let stored: String = conn
            .query_row(sql, [&input.version_id], |r| r.get(0))
            .unwrap();
        assert_eq!(
            stored,
            "328e22b5c092956b2fe0e7c8d78f0ad43bc09a5c0d7c821a871debe7362d0285"
        );
    }
}
