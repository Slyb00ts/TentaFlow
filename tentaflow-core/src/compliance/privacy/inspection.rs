// ============ File: inspection.rs - Account for classifier batches and bind reversible data to an individual invocation. ============

use super::{classifier, detector_version, unfolded::Unfolded, Lease};
use crate::compliance::governance::{
    attachments::{split_type, spoken, Attachments, Block},
    excerpts::{in_one_line, quoted, Excerpts},
    id,
    jobs::{Attempt, Evidence, Trace},
    material::Kind,
    Error, Result,
};
use crate::crypto::SettingsCipher;
use crate::db::DbPool;
use crate::project_studio::citations::labels;
use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet};
use std::time::{Duration, Instant};
use tentaflow_privacy::{
    exact_markers, markers, restore_visible_from, MarkerScope, Mode, ProtectedText, Replacement,
    Scan, MASK, REPOSITORY,
};
use tentaflow_protocol::compliance::{TaskInput, TaskPerformer};
use zeroize::Zeroizing;

/// The part of the system that checks what goes to a model.
const PERFORMER: &str = "data_protection";

// This handle is never part of a FlowEnvelope or a serialized audit record.
#[derive(Clone)]
pub(crate) struct Grant {
    pub reference: String,
    audience: String,
    data: std::sync::Arc<Vault>,
}

impl std::fmt::Debug for Grant {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Grant")
            .field("reference", &self.reference)
            .finish_non_exhaustive()
    }
}
impl PartialEq for Grant {
    fn eq(&self, other: &Self) -> bool {
        self.reference == other.reference
    }
}
impl Eq for Grant {}

fn identity(trace: &Trace) -> Result<String> {
    Ok(serde_json::to_string(&[
        &trace.org,
        &trace.actor_kind,
        &trace.actor_id,
        &trace.task_id,
    ])?)
}

pub(crate) struct Vault {
    grants: Vec<Grant>,
    key: SettingsCipher,
    scope: MarkerScope,
    owner: String,
    context: String,
    expires: Instant,
    values: BTreeMap<String, String>,
    /// The texts in which Core quotes sources that the person of this call may open.
    excerpts: Excerpts,
    /// Markers of this call for data that nothing in it holds, each with the marker that stands
    /// for that data in the question of a nested flow. The answer keeps the latter.
    borrowed: BTreeMap<String, String>,
    /// How many fragments the node that sent this call has labelled for the person it is for.
    labelled: usize,
}

/// A category that `transform` marks the way `marker` is marked, so that a name in a source and
/// the same name in the question get one marker.
fn category_of(marker: &str) -> &'static str {
    let tag = marker
        .trim_start_matches("[[TF_")
        .rsplit_once('_')
        .map_or("", |(tag, _)| tag);
    match tag {
        "OSOBA" => "PERSON_NAME",
        "ADRES" => "POSTAL_ADDRESS",
        "TELEFON" => "PHONE_NUMBER",
        "EMAIL" => "EMAIL_ADDRESS",
        "RACHUNEK" => "BANK_ACCOUNT_IDENTIFIER",
        "DATA" => "DATE_OF_BIRTH",
        "FIRMA" => "ORGANIZATION_NAME",
        _ => "PERSON_IDENTIFIER",
    }
}

/// The marker of `scope` for `value`, of the kind that `like` marks.
fn mark(scope: &MarkerScope, like: &str, value: &str) -> Result<String> {
    Ok(Scan::field(value, category_of(like))
        .transform(value, Mode::Pseudonymize, scope)
        .map_err(|_| Error::Unavailable)?
        .text)
}

/// Whether `value` names somebody wherever it stands. An initial or the number of a house could
/// be anything.
fn telling(value: &str) -> bool {
    let letters = value.chars().filter(|c| c.is_alphabetic()).count();
    let digits = value.chars().filter(|c| c.is_numeric()).count();
    digits >= 7 || (letters > 0 && letters + digits >= 3)
}

/// Whether what stands in `text` at `at..end` is no part of a longer word.
fn alone(text: &str, at: usize, end: usize) -> bool {
    let word = |c: char| c.is_alphanumeric() || c == '_';
    !text[..at].ends_with(word) && !text[end..].starts_with(word)
}

impl Grant {
    pub(crate) fn active(&self) -> bool {
        self.data.expires > Instant::now()
    }
}

impl Vault {
    pub(crate) fn new(trace: &Trace) -> Result<Self> {
        let mut secret = Zeroizing::new([0_u8; 32]);
        getrandom::fill(secret.as_mut()).map_err(|_| Error::Unavailable)?;
        Ok(Self {
            grants: Vec::new(),
            key: SettingsCipher::new(&secret),
            scope: MarkerScope::new()?,
            owner: identity(trace)?,
            context: serde_json::to_string(&[
                &trace.org,
                &trace.actor_kind,
                &trace.actor_id,
                &trace.task_id,
                &id(),
            ])?,
            expires: Instant::now() + Duration::from_secs(900),
            values: BTreeMap::new(),
            excerpts: Excerpts::default(),
            borrowed: BTreeMap::new(),
            labelled: 0,
        })
    }

    /// Lets the answer show what `excerpts` quote, if they were made for the person of `trace`.
    pub(crate) fn quote_from(&mut self, trace: &Trace, excerpts: Excerpts) {
        self.excerpts = excerpts.read_by(&trace.org, trace.actor_user_id.as_deref());
    }

    /// Whether the person of this call may still read all that its run was given. An answer can
    /// retell a source without a single marker, so without that it is refused whole.
    pub(crate) fn sources_open(&self) -> bool {
        self.excerpts.open()
    }

    pub(crate) fn grant(mut self, audience: String, ttl: u64) -> Result<Grant> {
        if !(1..=900).contains(&ttl) || audience.trim().is_empty() {
            return Err(Error::Invalid("grant"));
        }
        // Imported values were sealed again with this vault's key. Holding the
        // earlier grants would keep an entire chain of completed calls alive.
        self.grants.clear();
        self.expires = self.expires.min(Instant::now() + Duration::from_secs(ttl));
        Ok(Grant {
            reference: id(),
            audience,
            data: std::sync::Arc::new(self),
        })
    }

    pub(crate) fn accept(&mut self, audience: &str, grants: Vec<Grant>) {
        self.grants = grants
            .into_iter()
            .filter(|g| g.data.owner == self.owner && g.audience == audience)
            .collect();
    }

    pub(crate) fn has_markers(&self) -> bool {
        !self.values.is_empty()
    }

    pub(crate) fn issued_markers(&self) -> Vec<String> {
        self.values.keys().cloned().collect()
    }

    /// How many fragments Core has labelled in the run of this call, for the person it is for.
    pub(crate) fn fragments(&self) -> usize {
        self.excerpts.fragments().max(self.labelled)
    }

    /// Takes over what the node that sent this call has made for it: the markers it issued and
    /// the number of fragments it labelled.
    pub(crate) fn accept_forwarded(&mut self, issued: &[String], fragments: u32) -> Result<()> {
        self.labelled = fragments as usize;
        for marker in issued {
            if markers(marker).next() != Some(marker.as_str()) || self.values.contains_key(marker) {
                return Err(Error::Denied);
            }
            // Only the originating node has the secret. An authorised echo here
            // still contains the opaque token, even after local restoration.
            self.remember(marker, marker)?;
        }
        Ok(())
    }

    /// Takes over the data behind a marker of an earlier call, and gives the marker under which
    /// this call knows it.
    fn import(&mut self, marker: &str) -> Result<String> {
        if self.values.contains_key(marker) {
            return Ok(marker.to_owned());
        }
        for grant in &self.grants {
            if let Some(value) = grant.data.lookup(marker)? {
                self.expires = self.expires.min(grant.data.expires);
                self.remember(marker, &value)?;
                return Ok(marker.to_owned());
            }
        }
        let value = self
            .excerpts
            .lent(marker)
            .ok_or(Error::Review("invalid_or_expired_marker"))?;
        let own = mark(&self.scope, marker, &value)?;
        let held = self.values.contains_key(&own) && !self.borrowed.contains_key(&own);
        self.remember(&own, &value)?;
        if self.excerpts.is_sealed() && !held {
            self.borrowed.insert(own.clone(), marker.to_owned());
        }
        Ok(own)
    }

    /// `text`, the arguments of an earlier question, without the markers that no longer stand for
    /// anything. The run that asked it is over, and so is what it lent.
    pub(crate) fn without_foreign(&self, text: &str) -> Result<String> {
        let mut known = text.to_owned();
        for marker in markers(text) {
            if !self.values.contains_key(marker) && self.excerpts.lent(marker).is_none() {
                known = known.replace(marker, MASK);
            }
        }
        Ok(known)
    }

    /// Lets a search in the sources of this person read the data behind the markers of `text`,
    /// and gives the text as it is handed to that search.
    fn lend(&self, text: &str) -> Result<String> {
        let mut asked = text.to_owned();
        for marker in markers(text) {
            let refusal = Error::Review("unexpected_marker");
            let Some(value) = self.lookup(marker)? else {
                return Err(refusal);
            };
            // The node that sent this call holds the data, and lends it there.
            if value.as_str() != marker {
                let lent = self.excerpts.lend(marker, value).ok_or(refusal)?;
                asked = asked.replace(marker, &lent);
            }
        }
        Ok(asked)
    }

    /// Remembers data that the answer may show, and gives the marker to put in its place.
    fn quote(&mut self, hidden: &str, value: &str) -> Result<String> {
        let marker = mark(&self.scope, hidden, value)?;
        self.remember(&marker, value)?;
        Ok(marker)
    }

    /// The data this call holds so far, each with its category.
    fn known(&self) -> Result<Vec<(&'static str, Zeroizing<String>)>> {
        let mut known = Vec::new();
        for marker in self.values.keys() {
            let value = self.lookup(marker)?;
            // The node that sent this call keeps the data, and looked for it before.
            let value = value.filter(|value| value.as_str() != marker && telling(value));
            known.extend(value.map(|value| (category_of(marker), value)));
        }
        Ok(known)
    }

    /// `hidden` is `text` with all its data hidden for good. Gives a marker that the answer can
    /// restore to the data in the quotations, and to nothing else.
    fn quote_in(&mut self, text: &str, hidden: ProtectedText) -> Result<ProtectedText> {
        let quotes = self.excerpts.standing(text);
        let mut items = hidden.replacements;
        for item in &mut items {
            let span = item.start..item.end;
            let known = self.lookup(&text[span.clone()])?;
            // A number of a record has its marker in quotation marks, and they stay.
            let hidden = markers(&item.marker).next().map(str::to_owned);
            if known.is_some_and(|value| value.as_str() == &text[span.clone()]) {
                // The node that sent this call quoted the source, and holds the data.
                item.marker = text[span].to_owned();
            } else if let Some(hidden) = hidden {
                if let Some(value) = quoted(&quotes, text, span) {
                    let marker = self.quote(&hidden, &value)?;
                    item.marker = item.marker.replace(&hidden, &marker);
                }
            }
        }
        Ok(replaced(text, items))
    }

    fn remember(&mut self, marker: &str, value: &str) -> Result<()> {
        if let Some(known) = self.lookup(marker)? {
            if known.as_str() != value {
                return Err(Error::Review("marker_conflict"));
            }
            self.borrowed.remove(marker);
            return Ok(());
        }
        if self.values.len() >= 16_384 || Instant::now() >= self.expires {
            return Err(Error::Unavailable);
        }
        let stored = self
            .key
            .encrypt_bound(value, format!("{}:{marker}", self.context).as_bytes())?;
        self.values.insert(marker.to_owned(), stored);
        Ok(())
    }

    fn lookup(&self, marker: &str) -> anyhow::Result<Option<Zeroizing<String>>> {
        if self.expires <= Instant::now() {
            return Ok(None);
        }
        let Some(sealed) = self.values.get(marker) else {
            return Ok(None);
        };
        let plain = self
            .key
            .decrypt_bound(sealed, format!("{}:{marker}", self.context).as_bytes())?;
        Ok(plain.bound.then_some(Zeroizing::new(plain.value)))
    }

    /// What stands in `text` behind `from`, with its data, see [`restore_visible_from`].
    fn restore_from(&self, text: &str, from: usize) -> Result<String> {
        let mut returned = Vec::new();
        let mut shown = restore_visible_from(text, from, |marker| {
            let Some(value) = self.lookup(marker)? else {
                return Ok(None);
            };
            if self.borrowed.contains_key(marker) {
                return Ok(Some(Zeroizing::new(marker.to_owned())));
            }
            let value = in_one_line(value);
            if value.as_str() != marker {
                returned.push(value.to_string());
            }
            Ok(Some(value))
        })?;
        // In place of a marker only that same marker may be put back, because any other text in
        // brackets could be a link. So the marker of the question goes in afterwards, where
        // this call's own one was allowed to stay.
        for (own, asked) in &self.borrowed {
            shown = shown.replace(own, asked);
        }
        self.excerpts.returned(returned);
        Ok(shown)
    }
}

/// What the detector said about one element of a request, apart from the rest of it.
#[derive(Default)]
pub(crate) struct Finding {
    pub categories: BTreeSet<String>,
    pub review: Option<&'static str>,
    /// All of it was read, and the detector could tell what it is.
    pub whole: bool,
}

/// Adds `part`, which protects the text that begins at `at`, to what is already protected.
fn append(output: &mut ProtectedText, at: usize, part: ProtectedText) {
    output.text.push_str(&part.text);
    let moved = part.replacements.into_iter().map(|item| Replacement {
        start: item.start + at,
        end: item.end + at,
        ..item
    });
    output.replacements.extend(moved);
}

fn as_it_is(text: &str) -> ProtectedText {
    ProtectedText {
        text: text.to_owned(),
        replacements: Vec::new(),
    }
}

/// `text` with every one of `items`, which are in order and apart, in its place.
pub(crate) fn replaced(text: &str, items: Vec<Replacement>) -> ProtectedText {
    let mut output = String::with_capacity(text.len());
    let mut read = 0;
    for item in &items {
        output.push_str(&text[read..item.start]);
        output.push_str(&item.marker);
        read = item.end;
    }
    output.push_str(&text[read..]);
    ProtectedText {
        text: output,
        replacements: items,
    }
}

/// A text of a model as the detector reads it: without the footnotes that name the fragments the
/// model was given. The detector does not know what these are, and doubts a few signs that have
/// nothing around them. The text is not cut there, so data on both sides of one is read as one.
struct Words<'a> {
    text: String,
    /// The footnotes, each with the space before it and its place in `text`.
    notes: Vec<(usize, &'a str)>,
}

impl<'a> Words<'a> {
    fn of(said: &'a str, fragments: usize) -> Self {
        let mut text = String::with_capacity(said.len());
        let mut notes = Vec::new();
        let mut read = 0;
        for place in labels(said, fragments) {
            let before = &said[read..place.start];
            let before = before.strip_suffix(' ').unwrap_or(before);
            text.push_str(before);
            notes.push((text.len(), &said[read + before.len()..place.end]));
            read = place.end;
        }
        text.push_str(&said[read..]);
        Self { text, notes }
    }

    /// What was said, with the data hidden and the footnotes back in their places. One that
    /// stood inside hidden data follows it.
    fn noted(self, hidden: ProtectedText) -> String {
        if self.notes.is_empty() {
            return hidden.text;
        }
        let mut output = String::with_capacity(hidden.text.len());
        let mut notes = self.notes.into_iter().peekable();
        let mut read = 0;
        let end = self.text.len();
        let hidden = hidden.replacements.into_iter();
        for (start, resumed, marker) in hidden
            .map(|item| (item.start, item.end, item.marker))
            .chain([(end, end, String::new())])
        {
            while let Some((at, note)) = notes.next_if(|(at, _)| *at <= start) {
                let at = at.max(read);
                output.push_str(&self.text[read..at]);
                output.push_str(note);
                read = at;
            }
            output.push_str(&self.text[read..start]);
            output.push_str(&marker);
            read = resumed;
        }
        output
    }
}

/// A footnote straight behind data or behind another footnote looks like a link by reference,
/// and no data is shown in a line with one. A space keeps them apart.
fn unlinked(text: &str, fragments: usize) -> String {
    let mut output = String::with_capacity(text.len());
    let mut read = 0;
    for place in labels(text, fragments) {
        let before = &text[..place.start];
        let marker = before.rfind("[[").map(|at| &before[at..]);
        let data = marker.is_some_and(|marker| markers(marker).next() == Some(marker));
        output.push_str(&text[read..place.start]);
        if data || before.ends_with(MASK) || (read > 0 && read == place.start) {
            output.push(' ');
        }
        output.push_str(&text[place.clone()]);
        read = place.end;
    }
    output.push_str(&text[read..]);
    output
}

/// Gives back the data behind the markers of a checked answer, where `vault` lets it be seen, in
/// what stands behind `from`.
fn shown(clean: &str, from: usize, vault: Option<&Vault>) -> Result<String> {
    Ok(match vault {
        Some(store) => store.restore_from(clean, from)?,
        None => restore_visible_from(clean, from, |_| Ok(None))?,
    })
}

pub(crate) struct Inspection<'a> {
    detector: Lease<'a>,
    principal: Vec<u8>,
    hidden: MarkerScope,
    pub categories: BTreeSet<String>,
    pub counts: BTreeMap<String, u64>,
    pub review: Option<&'static str>,
    /// Findings in the data the request hands over: one for every element of a kind, in order.
    pub handed: BTreeMap<Kind, Vec<Finding>>,
    /// The files attached to messages, also as this check has rewritten them.
    pub files: Attachments,
    /// The markers in the request whose answer is being checked.
    pub issued: Vec<String>,
    /// How many fragments Core labelled for the model whose answer is being checked.
    pub fragments: usize,
    /// Data of this call with its category, hidden in the text being checked wherever it stands.
    known: Vec<(&'static str, Zeroizing<String>)>,
    bytes: usize,
}

impl Inspection<'_> {
    fn apart<T>(&mut self, work: impl FnOnce(&mut Self) -> Result<T>) -> (Result<T>, Finding) {
        let categories = std::mem::take(&mut self.categories);
        let review = self.review.take();
        let result = work(self);
        let found = Finding {
            categories: self.categories.clone(),
            review: self.review,
            whole: result.is_ok(),
        };
        self.categories.extend(categories);
        self.review = review.or(self.review);
        (result, found)
    }

    /// Checks one element of the data that has its own version in the catalogue. What is found
    /// in the question or in the options says nothing about it, so its findings are kept apart.
    pub(crate) fn element<T>(
        &mut self,
        kind: Kind,
        work: impl FnOnce(&mut Self) -> Result<T>,
    ) -> Result<T> {
        let (result, found) = self.apart(work);
        self.handed.entry(kind).or_default().push(found);
        result
    }

    /// Checks a request that is read in one piece. What is found in it may lie outside the
    /// `elements` of this kind, so it leaves them only a doubt.
    pub(crate) fn mixed<T>(
        &mut self,
        kind: Kind,
        elements: usize,
        work: impl FnOnce(&mut Self) -> Result<T>,
    ) -> Result<T> {
        let (result, found) = self.apart(work);
        let review = found
            .review
            .or((!found.categories.is_empty()).then_some("material_unplaced"));
        let doubts = std::iter::repeat_with(|| Finding {
            review,
            ..Default::default()
        });
        let handed = self.handed.entry(kind).or_default();
        handed.extend(doubts.take(elements));
        result
    }

    /// Has the files among the texts checked apart from the words around them, each with a
    /// finding of its own.
    pub(crate) fn attach(&mut self, files: Attachments) {
        let findings: Vec<_> = files.by_file().iter().map(|_| Finding::default()).collect();
        if !findings.is_empty() {
            self.handed.insert(Kind::File, findings);
        }
        self.files = files;
    }

    /// Checks one file. What somebody called it says nothing about the data in it, so a finding
    /// in the name is one of the call and not of the file.
    fn file(
        &mut self,
        file: &Block,
        mode: Mode,
        mut vault: Option<&mut Vault>,
    ) -> Result<ProtectedText> {
        let [name, content] = file.ranges();
        let (body, found) = self.apart(|batch| {
            let content = &file.text()[content.clone()];
            batch.read(content, mode, vault.as_deref_mut())
        });
        let place = self
            .files
            .by_file()
            .iter()
            .position(|blocks| blocks[0].original() == file.original());
        let known = place.and_then(|at| self.handed.get_mut(&Kind::File)?.get_mut(at));
        if let Some(known) = known {
            known.categories.extend(found.categories);
            known.review = known.review.or(found.review);
            known.whole |= found.whole && file.is_whole();
        }
        let body = body?;
        let title = self.name(&file.text()[name.clone()], mode, vault)?;
        if body.replacements.is_empty() && title.replacements.is_empty() {
            return Ok(as_it_is(file.text()));
        }
        let changed = file.changed(&title.text, &body.text);
        let mut output = as_it_is("");
        append(&mut output, name.start, title);
        append(&mut output, content.start, body);
        output.text = changed.text().to_owned();
        self.files.remember(changed);
        Ok(output)
    }

    /// Checks the name of a file. It is a few words without a sentence, too little for the
    /// detector to mark a part of it with certainty, so any finding or doubt hides all of it.
    /// Only the type of the file stays.
    fn name(&mut self, name: &str, mode: Mode, vault: Option<&mut Vault>) -> Result<ProtectedText> {
        if name.contains("[[TF_") {
            return self.marked(name, mode, None, vault);
        }
        let (stem, ending) = split_type(name);
        if stem == MASK {
            return Ok(as_it_is(name));
        }
        // The detector is given the name in two spellings, and one name is hidden.
        let counts = self.counts.clone();
        let scan = self.scan(&spoken(stem))?;
        self.counts = counts;
        let doubt = scan.review_reason().map(|_| "PERSON_IDENTIFIER");
        let Some(category) = scan.categories().into_iter().next().or(doubt) else {
            return Ok(as_it_is(name));
        };
        let mut hidden = self.rewrite(stem, mode, Some(category), vault)?;
        hidden.text.push_str(ending);
        Ok(hidden)
    }

    pub(crate) fn scan(&mut self, text: &str) -> Result<Scan> {
        self.bytes = self
            .bytes
            .checked_add(text.len())
            .ok_or(Error::Unavailable)?;
        if self.bytes > 32 * 1024 * 1024 {
            return Err(Error::Invalid("inspection size"));
        }
        let scan = self.detector.scan(&self.principal, text)?;
        self.categories
            .extend(scan.categories().into_iter().map(str::to_owned));
        for range in scan.ranges() {
            *self.counts.entry(range.category.clone()).or_default() += 1;
        }
        if let Some(reason) = scan.review_reason() {
            self.review.get_or_insert(reason);
        }
        Ok(scan)
    }

    pub(crate) fn rewrite(
        &mut self,
        text: &str,
        mode: Mode,
        category: Option<&str>,
        vault: Option<&mut Vault>,
    ) -> Result<ProtectedText> {
        let scan = match category {
            Some(field) => {
                if !text.is_empty() {
                    self.categories.insert(field.to_owned());
                    *self.counts.entry(field.to_owned()).or_default() += 1;
                }
                Scan::field(text, field)
            }
            None => self.scan(text)?,
        };
        if let Some(reason) = scan.review_reason() {
            return Err(Error::Review(reason));
        }
        let scope = vault.as_ref().map_or(&self.hidden, |v| &v.scope);
        let protected = scan
            .transform(text, mode, scope)
            .map_err(|_| Error::Unavailable)?;
        if let (Mode::Pseudonymize, Some(store)) = (mode, vault) {
            for replace in &protected.replacements {
                store.remember(&replace.marker, &text[replace.start..replace.end])?;
            }
        }
        Ok(protected)
    }

    pub(crate) fn text(
        &mut self,
        text: &mut String,
        mode: Mode,
        vault: Option<&mut Vault>,
    ) -> Result<()> {
        *text = self.segmented(text, mode, None, vault)?.text;
        Ok(())
    }

    /// Checks a text that Core put together for the model: an instruction or the answer of a
    /// tool. The answer shows none of its data except what Core quotes there from a source the
    /// person may open. What the rest of the call has already hidden is hidden here as well, also
    /// where the detector does not know it for data.
    pub(crate) fn quoted(
        &mut self,
        text: &mut String,
        mode: Mode,
        vault: &mut Vault,
    ) -> Result<()> {
        self.known = vault.known()?;
        let hidden = self.segmented(text, mode, None, None);
        self.known.clear();
        *text = vault.quote_in(text, hidden?)?.text;
        Ok(())
    }

    pub(crate) fn segmented(
        &mut self,
        text: &str,
        mode: Mode,
        category: Option<&str>,
        mut vault: Option<&mut Vault>,
    ) -> Result<ProtectedText> {
        // A field of personal data is hidden whole, whatever stands in it.
        if category.is_some() {
            return self.marked(text, mode, category, vault);
        }
        if self.files.is_empty() {
            return self.read(text, mode, vault);
        }
        let files = self.files.clone();
        let mut output = as_it_is("");
        for (range, file) in files.split(text) {
            let vault = vault.as_deref_mut();
            let part = match file {
                Some(file) => self.file(file, mode, vault)?,
                None => self.read(&text[range.clone()], mode, vault)?,
            };
            append(&mut output, range.start, part);
        }
        Ok(output)
    }

    /// Checks a text as it reads and not as JSON writes it. The detector took the `n` of an
    /// escaped line end for a part of the name behind it, and the name went to the model.
    fn read(
        &mut self,
        text: &str,
        mode: Mode,
        mut vault: Option<&mut Vault>,
    ) -> Result<ProtectedText> {
        if let Some(record) = Unfolded::record(text) {
            let found = self.found(&record.text, mode, vault.as_deref_mut())?;
            let found = self.joined(&record.text, found, vault.as_deref_mut())?;
            return record.hide(text, found, |data, like| {
                self.hide(data, like, vault.as_deref_mut())
            });
        }
        let mut found = self.found(text, mode, vault.as_deref_mut())?;
        let parts = Unfolded::parts(text);
        if let Some(deepest) = parts.last() {
            for item in &mut found {
                let whole = deepest.whole(item.start..item.end);
                if whole != (item.start..item.end) && !whole.is_empty() {
                    let data = &text[whole.clone()];
                    item.marker = self.hide(data, &item.marker, vault.as_deref_mut())?;
                }
                (item.start, item.end) = (whole.start, whole.end);
            }
            found.retain(|item| item.start < item.end);
        }
        for part in &parts {
            let read = self.found(&part.text, mode, vault.as_deref_mut())?;
            found.extend(read.into_iter().map(|item| {
                let raw = part.raw(item.start..item.end);
                Replacement {
                    start: raw.start,
                    end: raw.end,
                    ..item
                }
            }));
        }
        Ok(replaced(text, self.joined(text, found, vault)?))
    }

    /// All that has to be hidden in `words`: what the detector finds, and what is known already.
    fn found(
        &mut self,
        words: &str,
        mode: Mode,
        vault: Option<&mut Vault>,
    ) -> Result<Vec<Replacement>> {
        let mut found = self.marked(words, mode, None, vault)?.replacements;
        for (category, value) in &self.known {
            let hidden = Scan::field(value, category)
                .transform(value, mode, &self.hidden)
                .map_err(|_| Error::Unavailable)?
                .text;
            for (start, _) in words.match_indices(value.as_str()) {
                let end = start + value.len();
                if alone(words, start, end) {
                    self.categories.insert((*category).to_owned());
                    found.push(Replacement {
                        start,
                        end,
                        marker: hidden.clone(),
                    });
                }
            }
        }
        Ok(found)
    }

    /// `found` in order, with findings that overlap hidden as one. Of two in the same place the
    /// later one counts.
    fn joined(
        &self,
        text: &str,
        mut found: Vec<Replacement>,
        mut vault: Option<&mut Vault>,
    ) -> Result<Vec<Replacement>> {
        found.sort_by_key(|item| (item.start, Reverse(item.end)));
        let mut joined: Vec<Replacement> = Vec::with_capacity(found.len());
        for item in found {
            let Some(last) = joined.last_mut().filter(|last| item.start < last.end) else {
                joined.push(item);
                continue;
            };
            if item.end > last.end {
                last.end = item.end;
                let data = &text[last.start..last.end];
                last.marker = self.hide(data, &last.marker, vault.as_deref_mut())?;
            } else if (item.start, item.end) == (last.start, last.end) {
                last.marker = item.marker;
            }
        }
        Ok(joined)
    }

    /// The marker for `data`, a part of a finding or several of them, hidden the way `like` is.
    fn hide(&self, data: &str, like: &str, vault: Option<&mut Vault>) -> Result<String> {
        if like == MASK {
            return Ok(MASK.to_owned());
        }
        match vault {
            Some(vault) => vault.quote(like, data),
            None => mark(&self.hidden, like, data),
        }
    }

    /// Checks the text between the markers of earlier checks.
    fn marked(
        &mut self,
        text: &str,
        mode: Mode,
        category: Option<&str>,
        mut vault: Option<&mut Vault>,
    ) -> Result<ProtectedText> {
        if !text.contains("[[TF_") {
            return self.rewrite(text, mode, category, vault);
        }
        let mut output = as_it_is("");
        let mut start = 0;
        for marker in markers(text).map(Some).chain(std::iter::once(None)) {
            let at = match marker {
                Some(key) => start + text[start..].find(key).ok_or(Error::Unavailable)?,
                None => text.len(),
            };
            let prefix = &text[start..at];
            if prefix.contains("[[TF_") {
                return Err(Error::Review("malformed_marker"));
            }
            if !prefix.is_empty() {
                let part = self.rewrite(prefix, mode, category, vault.as_deref_mut())?;
                append(&mut output, start, part);
            }
            let Some(marker) = marker else { break };
            start = at + marker.len();
            if let (Mode::Pseudonymize, Some(store)) = (mode, vault.as_deref_mut()) {
                let own = store.import(marker)?;
                self.categories.insert("PERSON_IDENTIFIER".to_owned());
                output.text.push_str(&own);
                if own != marker {
                    output.replacements.push(Replacement {
                        start: at,
                        end: start,
                        marker: own,
                    });
                }
            } else {
                output.text.push_str(MASK);
                output.replacements.push(Replacement {
                    start: at,
                    end: start,
                    marker: MASK.into(),
                });
            }
        }
        Ok(output)
    }

    /// Whether a marker stands in a text of the model in any form, whole or damaged.
    pub(crate) fn names_marker(&self, text: &str) -> bool {
        exact_markers(text, &self.issued, false)
            .is_none_or(|exact| markers(&exact).next().is_some())
    }

    /// Checks what a model said. Data it did not get through a marker is hidden.
    pub(crate) fn answer(&mut self, text: &mut String, vault: Option<&Vault>) -> Result<()> {
        self.goes_on(&mut String::new(), text, vault)
    }

    /// The same for the next whole paragraphs of an answer. `so_far` is all that came before
    /// them, as checked and not yet given its data: only that shows what they are a part of.
    pub(crate) fn goes_on(
        &mut self,
        so_far: &mut String,
        text: &mut String,
        vault: Option<&Vault>,
    ) -> Result<()> {
        let clean = self.between(text, vault.is_some(), |batch, said| {
            let words = Words::of(said, batch.fragments);
            let hidden = batch.segmented(&words.text, Mode::Anonymize, None, None)?;
            Ok(words.noted(hidden))
        })?;
        let from = so_far.len();
        so_far.push_str(&unlinked(&clean, self.fragments));
        *text = shown(so_far, from, vault)?;
        Ok(())
    }

    /// Checks a question that a model puts to a search in the sources of the person asking. Its
    /// markers stay, and only that search reads what they stand for.
    pub(crate) fn question(&mut self, text: &mut String, vault: &Vault) -> Result<()> {
        let clean = self.between(text, false, |batch, words| {
            Ok(batch.segmented(words, Mode::Anonymize, None, None)?.text)
        })?;
        *text = vault.lend(&clean)?;
        Ok(())
    }

    /// Gives what a model wrote its markers in their exact form, with the words around them
    /// checked. `visible` says that a person will read `text` as an answer, see [`exact_markers`].
    fn between(
        &mut self,
        text: &str,
        visible: bool,
        check: impl Fn(&mut Self, &str) -> Result<String>,
    ) -> Result<String> {
        let exact =
            exact_markers(text, &self.issued, visible).ok_or(Error::Review("malformed_marker"))?;
        // Treat markers as opaque separators. They are never themselves classifier inputs.
        let mut clean = String::with_capacity(exact.len());
        let mut rest = exact.as_str();
        for marker in markers(&exact) {
            let (prefix, tail) = rest.split_once(marker).ok_or(Error::Unavailable)?;
            clean.push_str(&check(self, prefix)?);
            clean.push_str(marker);
            rest = tail;
        }
        clean.push_str(&check(self, rest)?);
        Ok(clean)
    }
}

pub(crate) fn inspect<T>(
    db: &DbPool,
    trace: &Trace,
    parent: Option<&str>,
    kind: &str,
    inputs: &[TaskInput],
    work: impl FnOnce(&mut Inspection<'_>) -> Result<T>,
) -> Result<(T, BTreeSet<String>)> {
    // The check is Core's own, whoever makes the call it protects.
    let own = Trace {
        performer: Some(TaskPerformer {
            kind: "system".into(),
            id: PERFORMER.into(),
            name: String::new(),
        }),
        ..trace.clone()
    };
    let guard = Attempt::begin(
        db,
        &own,
        Evidence {
            operation_id: id(),
            parent_operation: parent.map(str::to_owned),
            kind: kind.to_owned(),
            model: REPOSITORY.to_owned(),
            version: detector_version(),
            version_source: "revision_profile".into(),
            role: "privacy".into(),
            node: trace.processor.as_ref().unwrap_or(&trace.node).clone(),
            inputs: inputs.to_vec(),
            personal: "unknown".into(),
        },
    )?;
    let mut classification = None;
    let result = classifier().and_then(|classifier| {
        let mut batch = Inspection {
            detector: classifier.lease(),
            principal: serde_json::to_vec(&[
                &trace.org,
                &trace.actor_kind,
                &trace.actor_id,
                &trace.node,
            ])?,
            hidden: MarkerScope::new()?,
            categories: BTreeSet::new(),
            counts: BTreeMap::new(),
            review: None,
            handed: BTreeMap::new(),
            files: Attachments::default(),
            issued: Vec::new(),
            fragments: 0,
            known: Vec::new(),
            bytes: 0,
        };
        let result = work(&mut batch);
        if !batch.categories.is_empty() {
            classification = Some(true);
        } else if batch.review.is_none() && result.is_ok() {
            classification = Some(false);
        }
        result.map(|value| (value, batch.categories))
    });
    let outcome = match &result {
        Ok(_) => "completed",
        Err(Error::Review(_) | Error::Denied | Error::Invalid(_)) => "rejected",
        Err(_) => "failed",
    };
    guard.finish_detection(outcome, classification)?;
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    impl Vault {
        pub(crate) fn restore(&self, text: &str) -> Result<String> {
            self.restore_from(text, 0)
        }
    }

    fn asked() -> Trace {
        Trace {
            org: "org".into(),
            task_id: id(),
            parent: None,
            conversation: id(),
            run_id: None,
            step_id: None,
            origin: "flow".into(),
            actor_kind: "user".into(),
            actor_id: "user".into(),
            actor_user_id: Some("user".into()),
            actor_name: "user".into(),
            node: "node".into(),
            processor: None,
            performer: None,
            question: None,
        }
    }

    #[test]
    fn only_a_forwarded_marker_for_the_authorized_recipient_can_be_reversed() {
        let trace = asked();
        let mut source = Vault::new(&trace).unwrap();
        let name = "Gamze Yıldız";
        let marker = Scan::field(name, "PERSON_NAME")
            .transform(name, Mode::Pseudonymize, &source.scope)
            .unwrap()
            .text;
        source.remember(&marker, name).unwrap();
        assert!(!source.values[&marker].contains(name));
        let grant = source.grant("recipient".into(), 30).unwrap();
        for (binding, target) in [
            (
                Trace {
                    org: "other".into(),
                    ..trace.clone()
                },
                "recipient",
            ),
            (
                Trace {
                    actor_id: "other".into(),
                    ..trace.clone()
                },
                "recipient",
            ),
            (
                Trace {
                    task_id: id(),
                    ..trace.clone()
                },
                "recipient",
            ),
            (trace.clone(), "other"),
        ] {
            let mut denied = Vault::new(&binding).unwrap();
            denied.accept(target, vec![grant.clone()]);
            assert!(denied.import(&marker).is_err());
            assert_eq!(denied.restore(&marker).unwrap(), tentaflow_privacy::MASK);
        }
        let mut receiver = Vault::new(&trace).unwrap();
        receiver.accept("recipient", vec![grant]);
        assert_eq!(receiver.restore(&marker).unwrap(), tentaflow_privacy::MASK);
        receiver.import(&marker).unwrap();
        assert_eq!(receiver.restore(&marker).unwrap(), name);
        receiver.expires = Instant::now();
        assert_eq!(receiver.restore(&marker).unwrap(), tentaflow_privacy::MASK);
    }

    /// `text` as `quoted` protects it, with the detector finding every `data` in it.
    fn protected(vault: &mut Vault, text: &str, data: &[&str]) -> ProtectedText {
        let hidden = MarkerScope::new().unwrap();
        let mut places: Vec<_> = data
            .iter()
            .flat_map(|value| text.match_indices(value))
            .collect();
        places.sort();
        let mut output = as_it_is("");
        let mut read = 0;
        for (at, value) in places {
            output.text.push_str(&text[read..at]);
            let part = Scan::field(value, "PERSON_NAME")
                .transform(value, Mode::Pseudonymize, &hidden)
                .unwrap();
            append(&mut output, at, part);
            read = at + value.len();
        }
        output.text.push_str(&text[read..]);
        vault.quote_in(text, output).unwrap()
    }

    /// The owner asked why an answer hides from them what they may read in their own project.
    #[test]
    fn an_answer_shows_the_words_of_an_open_source_and_nothing_else_of_a_tool_answer() {
        use crate::compliance::governance::excerpts::tests::{project, withdraw};
        let root = tempfile::tempdir().unwrap();
        let user = format!("reader-{}", id());
        let project = project(root.path(), "org", &user);
        let mut trace = asked();
        trace.actor_user_id = Some(user.clone());
        let mut ctx = crate::flow_engine::node_adapter::test_support::stub_ctx();
        ctx.org_id = Some("org".into());
        ctx.user_id = Some(user.clone());
        let (name, other) = ("Jan Kowalski", "Anna Nowak");
        let output = serde_json::json!({"hits": [{
            "file_path": format!("{other}.pdf"),
            "snippet": format!("Umowę podpisał {name}"),
        }]})
        .to_string();
        let excerpts = Excerpts::default();
        let handles = [format!("project:{project}")].into();
        excerpts.quote_fields(&ctx, &handles, &output, "snippet");

        let mut vault = Vault::new(&trace).unwrap();
        vault.quote_from(&trace, excerpts.clone());
        let given = protected(&mut vault, &output, &[name, other]);
        assert!(!given.text.contains(name) && !given.text.contains(other));
        let [file, person] = [0, 1].map(|at| given.replacements[at].marker.clone());
        assert_eq!(vault.restore(&person).unwrap(), name);
        assert_eq!(vault.restore(&file).unwrap(), MASK);
        assert_eq!(vault.issued_markers(), [person.clone()]);

        // The same words from an addon or a web page are quoted from nothing.
        let foreign = protected(&mut vault, &format!("{name} dzwonił"), &[name]);
        assert_eq!(vault.restore(&foreign.text).unwrap(), "[ukryto] dzwonił");

        let mut stranger = Vault::new(&trace).unwrap();
        stranger.quote_from(&asked(), excerpts);
        let given = protected(&mut stranger, &output, &[name, other]);
        assert_eq!(
            stranger.restore(&given.replacements[1].marker).unwrap(),
            MASK
        );

        assert!(vault.sources_open());
        withdraw(&project, &user);
        assert!(!vault.sources_open() && stranger.sources_open());
        std::mem::forget(root);
    }

    /// A question about somebody by name found nothing: the search was refused, or got a mask.
    #[test]
    fn a_marker_in_a_question_is_read_by_the_search_of_that_person_and_by_nothing_else() {
        let user = format!("reader-{}", id());
        let mut trace = asked();
        trace.actor_user_id = Some(user.clone());
        let mut ctx = crate::flow_engine::node_adapter::test_support::stub_ctx();
        ctx.org_id = Some("org".into());
        ctx.user_id = Some(user.clone());
        let name = "Jan Kowalski";
        let call = |excerpts: &Excerpts| {
            let mut vault = Vault::new(&trace).unwrap();
            vault.quote_from(&trace, excerpts.clone());
            vault
        };
        let run = Excerpts::default().read_by("org", Some(&user));
        let mut first = call(&run);
        let marker = first.quote("[[TF_OSOBA_", name).unwrap();
        let question = format!("umowy, które podpisał {marker}");
        let lent = first.lend(&question).unwrap();
        assert_eq!(lent, question, "the person's data stays out of the call");
        let foreign = question.replace(&marker, "[[TF_OSOBA_00000000000000000000000a]]");
        assert!(matches!(
            first.lend(&foreign),
            Err(Error::Review("unexpected_marker"))
        ));

        // Only the word search of this node gets the name, and only for the same person.
        let read = run.question(&ctx, &lent);
        assert_eq!(read.here(), format!("umowy, które podpisał {name}"));
        assert_eq!(read.elsewhere().trim_end(), "umowy, które podpisał");
        ctx.user_id = Some("somebody else".into());
        assert!(!run.question(&ctx, &lent).here().contains(name));
        assert!(!format!("{run:?}").contains(name));

        // The next call of the run knows the same data under a marker of its own, and the same
        // question asked again reads the same.
        let mut next = call(&run);
        let own = next.import(&marker).unwrap();
        assert_ne!(own, marker);
        assert_eq!(next.restore(&own).unwrap(), name);
        assert_eq!(next.lend(&own).unwrap(), marker);

        // A flow that is asked the question keeps the marker, until Core takes its answer back.
        let mut nested = call(&run.clone().sealed());
        let own = nested.import(&marker).unwrap();
        let answer = nested.restore(&format!("{own} podpisał.")).unwrap();
        assert_eq!(answer, format!("{marker} podpisał."));
        let link = nested.restore(&format!("[umowa](https://a.pl/{own})"));
        assert_eq!(link.unwrap(), format!("[umowa](https://a.pl/{MASK})"));
        assert_eq!(run.clone().sealed().answered(&answer), answer);
        assert_eq!(run.answered(&answer), format!("{name} podpisał."));
        nested.remember(&own, name).unwrap();
        assert_eq!(
            nested.restore(&own).unwrap(),
            name,
            "a source there says it"
        );

        // Nobody else gets it: no other run of this person, no guest, nobody unknown.
        assert!(run.handed(name).unwrap().lent(&marker).is_none());
        let other = call(&Excerpts::default());
        assert_eq!(
            other.without_foreign(&lent).unwrap(),
            format!("umowy, które podpisał {MASK}")
        );
        assert_eq!(next.without_foreign(&lent).unwrap(), lent);
        let mut unknown = Vault::new(&asked()).unwrap();
        let marker = unknown.quote("[[TF_OSOBA_", name).unwrap();
        assert!(unknown.lend(&marker).is_err());
    }

    /// A name from the question went to the model in the answer of a tool, where the detector did
    /// not know it for one.
    #[test]
    fn data_of_the_call_is_known_wherever_it_stands_alone() {
        let mut vault = Vault::new(&asked()).unwrap();
        for value in ["Tereza", "601 334 220", "Ł.", "12/4"] {
            vault.quote("[[TF_OSOBA_", value).unwrap();
        }
        let forwarded = "[[TF_ADRES_0123456789abcdef01234567]]".to_owned();
        vault.accept_forwarded(&[forwarded], 0).unwrap();
        let known = vault.known().unwrap();
        let mut values: Vec<_> = known.iter().map(|(_, value)| value.as_str()).collect();
        values.sort();
        assert_eq!(values, ["601 334 220", "Tereza"]);
        for (text, stands) in [
            ("[\"Tereza\"]", true),
            ("Terezaą", false),
            ("TF_Tereza", false),
        ] {
            let start = text.find("Tereza").unwrap();
            assert_eq!(alone(text, start, start + "Tereza".len()), stands, "{text}");
        }
    }

    /// The detector stopped an answer for `.\n\n[F1]`, the end of a sentence and its footnote.
    #[test]
    fn a_footnote_hides_no_data_from_the_check_and_none_from_the_person() {
        let name = "Jan Kowalski";
        let checked = |said: &str| {
            let words = Words::of(said, 2);
            let read = words.text.clone();
            let start = read.find(name).expect("the detector reads the name whole");
            let found = Replacement {
                start,
                end: start + name.len(),
                marker: MASK.into(),
            };
            let hidden = ProtectedText {
                text: read.replace(name, MASK),
                replacements: vec![found],
            };
            (read, words.noted(hidden))
        };
        for (said, read, left) in [
            (
                "[F2] Pisze Jan Kowalski [F1].\n\n[F1, F2]",
                " Pisze Jan Kowalski.\n\n",
                "[F2] Pisze [ukryto] [F1].\n\n[F1, F2]",
            ),
            (
                "Pisze Jan [F1][F2] Kowalski",
                "Pisze Jan Kowalski",
                "Pisze [ukryto] [F1][F2]",
            ),
        ] {
            assert_eq!(checked(said), (read.to_owned(), left.to_owned()));
        }
        assert_eq!(Words::of(".\n\n[F1]", 1).text, ".\n\n");
        // Nobody labelled a fragment so, or it may be a link, a picture, a definition or data.
        for said in [
            "[F3]", "[F0]", "[F01]", "[F1, F3]", "[1]", "[f1]", "[F1](a)", "[F1]: a", "![F1]",
            "[[F1]]", "[F1]23",
        ] {
            assert_eq!(Words::of(said, 2).text, said);
        }
        assert_eq!(Words::of("[F1]", 0).text, "[F1]");

        // The labels count for the person of the run, and data beside them is shown.
        let mut trace = asked();
        let user = format!("reader-{}", id());
        trace.actor_user_id = Some(user.clone());
        let mut ctx = crate::flow_engine::node_adapter::test_support::stub_ctx();
        ctx.org_id = Some("org".into());
        ctx.user_id = Some(user);
        let run = Excerpts::default();
        run.label(&ctx, 2);
        run.label(&ctx, 1);
        let mut other = Vault::new(&asked()).unwrap();
        other.quote_from(&asked(), run.clone());
        assert_eq!(other.fragments(), 0);
        let mut vault = Vault::new(&trace).unwrap();
        vault.quote_from(&trace, run);
        let marker = vault.quote("[[TF_OSOBA_", name).unwrap();
        let shown = |said: &str| vault.restore(&unlinked(said, vault.fragments())).unwrap();
        assert_eq!(
            shown(&format!("Pisze {marker}[F1][F2]. {MASK}[F2]")),
            format!("Pisze {name} [F1] [F2]. {MASK} [F2]")
        );
        let link = format!("[umowa {marker} tutaj][F1]");
        assert!(!shown(&link).contains(name));
    }

    #[test]
    fn data_written_in_several_lines_is_shown_in_one() {
        let mut vault = Vault::new(&asked()).unwrap();
        let address = "ul. Długa 5\r\n00-001 Warszawa";
        let marker = Scan::field(address, "POSTAL_ADDRESS")
            .transform(address, Mode::Pseudonymize, &vault.scope)
            .unwrap()
            .text;
        vault.remember(&marker, address).unwrap();
        assert_eq!(
            vault.restore(&format!("Adres: {marker}")).unwrap(),
            "Adres: ul. Długa 5 00-001 Warszawa"
        );
    }
}
