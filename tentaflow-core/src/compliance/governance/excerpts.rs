// ============ File: excerpts.rs - Know which words Core gave a model come from sources the person asking may open, up to the answer. ============

use crate::addon::knowledge::check_documents;
use crate::flow_engine::node_adapter::ExecutionContext;
use crate::project_studio::knowledge::require_member;
use crate::services::knowledge::{KnowledgeHandle, KnowledgeKind};
use crate::services::org::DEFAULT_ORG_ID;
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::{fmt, ops::Range, sync::Arc};
use tentaflow_privacy::markers;
use zeroize::Zeroizing;

/// What a model reads in place of a text the person may not see any more, so that it can tell them.
pub(crate) const CLOSED: &str =
    "The user no longer has access to the sources this was made from, so it cannot be shown.";

/// Whom the sources were opened for.
#[derive(Clone, PartialEq, Eq)]
struct Reader {
    org: String,
    user: String,
}

impl Reader {
    fn of(ctx: &ExecutionContext) -> Option<Self> {
        Self::named(
            ctx.org_id.as_deref().unwrap_or(DEFAULT_ORG_ID),
            ctx.user_id.as_deref(),
        )
    }

    fn named(org: &str, user: Option<&str>) -> Option<Self> {
        user.filter(|user| !user.is_empty()).map(|user| Self {
            org: org.to_owned(),
            user: user.to_owned(),
        })
    }
}

/// What has to be readable for whoever is shown a text made from it. Ids only: this is also
/// stored beside a message and with the result of a run.
#[derive(Clone, Default, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub(crate) struct Sources {
    projects: BTreeSet<String>,
    /// The project through which a document was opened, if any, its source and its id.
    documents: BTreeSet<(Option<String>, String, String)>,
}

impl Sources {
    /// The sources named by `handles`, with every document the run has read so far, and whether
    /// each of them can be checked again later. A text from one that cannot is not quoted, but it
    /// still depends on the others.
    fn of(ctx: &ExecutionContext, handles: &BTreeSet<String>) -> (Self, bool) {
        let read = ctx.settle.document_refs();
        let mut sources = Self::default();
        let mut whole = true;
        for handle in handles {
            match KnowledgeHandle::parse(handle) {
                Ok(KnowledgeHandle::Project(id)) => {
                    sources.projects.insert(id);
                }
                Ok(KnowledgeHandle::AddonSource(_)) => {
                    whole &= read.iter().any(|(source, _)| source == handle);
                }
                // Nobody can be asked about it: a project without an id is open to no one.
                Err(_) => {
                    sources.projects.insert(String::new());
                    whole = false;
                }
            }
        }
        let through = ctx
            .knowledge
            .as_deref()
            .filter(|scope| scope.kind() == KnowledgeKind::Project && !scope.readers().is_empty())
            .map(|scope| scope.source_id().to_owned());
        sources.documents.extend(
            read.into_iter()
                .map(|(source, id)| (through.clone(), source, id)),
        );
        (sources, whole)
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.projects.is_empty() && self.documents.is_empty()
    }

    /// The projects that Core bound to the run of `ctx`: whatever it writes may come from them.
    pub(crate) fn bound(ctx: &ExecutionContext) -> Self {
        let set = ctx.knowledge_set.as_deref().map(|set| set.sources());
        let scopes = ctx
            .knowledge
            .as_deref()
            .into_iter()
            .chain(set.into_iter().flatten());
        Self {
            projects: scopes
                .filter(|scope| scope.kind() == KnowledgeKind::Project)
                .map(|scope| scope.source_id().to_owned())
                .collect(),
            documents: BTreeSet::new(),
        }
    }

    /// `documents` as well, opened through `project`. One that is among them already stays with
    /// the project it was opened in.
    pub(crate) fn with_documents(
        mut self,
        project: Option<&str>,
        documents: &BTreeSet<(String, String)>,
    ) -> Self {
        let known: BTreeSet<_> = self
            .documents
            .iter()
            .map(|(_, source, id)| (source.clone(), id.clone()))
            .collect();
        self.documents.extend(
            documents
                .difference(&known)
                .map(|(source, id)| (project.map(str::to_owned), source.clone(), id.clone())),
        );
        self
    }

    pub(crate) fn join(&mut self, other: &Self) {
        self.projects.extend(other.projects.iter().cloned());
        self.documents.extend(other.documents.iter().cloned());
    }

    fn within(&self, open: &Self) -> bool {
        self.projects.is_subset(&open.projects) && self.documents.is_subset(&open.documents)
    }

    /// Whether `user` may read all of them now.
    pub(crate) async fn readable_by(&self, org: &str, user: &str) -> bool {
        self.is_empty() || each_readable(org, user, vec![self.clone()]).await == [true]
    }

    fn open_to(&self, reader: &Reader) -> bool {
        self.within(&self.open_part(reader))
    }

    /// The part of them that `reader` may read. Asks for access now, and a check that cannot be
    /// made is a refusal.
    fn open_part(&self, reader: &Reader) -> Self {
        let member = |id: &&String| require_member(&reader.org, id, &reader.user).is_ok();
        let mut wanted = BTreeMap::<Option<&str>, BTreeSet<(String, String)>>::new();
        for (project, source, id) in &self.documents {
            wanted
                .entry(project.as_deref())
                .or_default()
                .insert((source.clone(), id.clone()));
        }
        let mut open = Self {
            projects: self.projects.iter().filter(member).cloned().collect(),
            documents: BTreeSet::new(),
        };
        for (project, documents) in &wanted {
            let allowed = check_documents(&reader.org, &reader.user, *project, documents);
            open.documents.extend(
                documents
                    .intersection(&allowed.unwrap_or_default())
                    .map(|(source, id)| (project.map(str::to_owned), source.clone(), id.clone())),
            );
        }
        open
    }
}

/// A text as a model is given it, with the parts of it that quote sources.
#[derive(Clone)]
struct Excerpt {
    text: Arc<str>,
    shown: Vec<Range<usize>>,
    /// The parts stand inside strings of JSON.
    json: bool,
    sources: Sources,
}

/// What is stored beside a message, so that the next question about it knows the same.
#[derive(Serialize, Deserialize)]
struct Place {
    shown: Vec<Range<usize>>,
    json: bool,
    sources: Sources,
}

/// A part of a text that quotes sources.
pub(crate) struct Quote {
    range: Range<usize>,
    json: bool,
}

/// A question in which a model may have named data by markers.
#[derive(Default)]
pub(crate) struct Question<'a> {
    /// As it was asked. A model call of the run knows what to do with the markers.
    pub text: &'a str,
    data: Vec<(&'a str, Option<Zeroizing<String>>)>,
}

impl Question<'_> {
    /// With the data, only for the search that Core makes itself on this node.
    pub(crate) fn here(&self) -> String {
        self.with(|value| value.map_or(" ", |value| value.as_str()))
    }

    /// Without the data and without its markers, whose letters would be searched for as words.
    pub(crate) fn elsewhere(&self) -> String {
        self.with(|_| " ")
    }

    fn with<'v>(&'v self, put: impl Fn(Option<&'v Zeroizing<String>>) -> &'v str) -> String {
        let mut text = self.text.to_owned();
        for (marker, value) in &self.data {
            text = text.replace(*marker, put(value.as_ref()));
        }
        text
    }
}

/// Data as it stands in a sentence. An address may go over several lines of a document.
pub(crate) fn in_one_line(value: Zeroizing<String>) -> Zeroizing<String> {
    if value.contains(['\n', '\r']) {
        Zeroizing::new(value.split_whitespace().collect::<Vec<_>>().join(" "))
    } else {
        value
    }
}

#[derive(Default)]
struct Known {
    reader: Option<Reader>,
    texts: Vec<Excerpt>,
    /// All that this run was given to read. An answer may retell any of it without a name or a
    /// number that would give it away, so the person has to be able to read it all.
    needed: Sources,
    /// The data that Core has put back into the answers of this run.
    returned: BTreeSet<String>,
    /// The data behind the markers that models of this run put into questions for the sources of
    /// this person. It goes to no other run.
    lent: BTreeMap<String, Zeroizing<String>>,
    /// How many fragments Core has labelled for the models of this run.
    fragments: usize,
}

impl Known {
    /// Takes `reader` for the person of this run, and tells whether that is who it is.
    fn is_for(&mut self, reader: &Reader) -> bool {
        self.reader.get_or_insert_with(|| reader.clone()) == reader
    }

    fn remember(&mut self, excerpt: Excerpt) {
        self.needed.join(&excerpt.sources);
        match self
            .texts
            .iter_mut()
            .find(|known| known.text == excerpt.text)
        {
            Some(known) => *known = excerpt,
            None => self.texts.push(excerpt),
        }
    }
}

/// The quotations known to a run, each by the exact text that Core wrote. Everything else in a
/// tool answer or an instruction stays hidden from the answer for good: names of files and
/// sources, links, ids, and whatever an addon or a web page returned. They travel beside the flow
/// and not in its envelope, where any block could change what they are said to be. Every copy is
/// the same register, so a nested flow and the run that asked it share one.
#[derive(Clone, Default)]
pub(crate) struct Excerpts {
    known: Arc<Mutex<Known>>,
    sealed: bool,
}

impl PartialEq for Excerpts {
    fn eq(&self, other: &Self) -> bool {
        self.sealed == other.sealed
            && (Arc::ptr_eq(&self.known, &other.known) || (self.is_empty() && other.is_empty()))
    }
}
impl Eq for Excerpts {}

/// The texts are somebody's data, so only their number is ever printed.
impl fmt::Debug for Excerpts {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("Excerpts")
            .field(&self.known.lock().texts.len())
            .finish()
    }
}

/// Where the strings under `key` stand in a compact JSON text. A quote inside a string is
/// escaped, so nothing that a string holds is taken for a key.
fn strings(json: &str, key: &str) -> Vec<Range<usize>> {
    let opening = format!("\"{key}\":\"");
    let mut found = Vec::new();
    let mut from = 0;
    while let Some(at) = json[from..].find(&opening) {
        let start = from + at + opening.len();
        let mut escaped = false;
        let length = json[start..].find(|c: char| {
            let ends = c == '"' && !escaped;
            escaped = c == '\\' && !escaped;
            ends
        });
        let Some(length) = length else { break };
        found.push(start..start + length);
        from = start + length;
    }
    found
}

/// A value as it is written inside a JSON string.
fn escaped(value: &str) -> String {
    let quoted = serde_json::Value::from(value).to_string();
    quoted[1..quoted.len() - 1].to_owned()
}

/// How much two texts have in common at their start, up to a whole character.
fn common(one: impl Iterator<Item = char>, other: impl Iterator<Item = char>) -> usize {
    one.zip(other)
        .take_while(|(a, b)| a == b)
        .map(|(c, _)| c.len_utf8())
        .sum()
}

impl Excerpts {
    fn is_empty(&self) -> bool {
        let known = self.known.lock();
        known.texts.is_empty()
            && known.returned.is_empty()
            && known.needed.is_empty()
            && known.lent.is_empty()
            && known.fragments == 0
    }

    /// Core gives a model of this run fragments under the labels `F1` to `F<count>`, by which an
    /// answer is to name them.
    pub(crate) fn label(&self, ctx: &ExecutionContext, count: usize) {
        let Some(reader) = Reader::of(ctx).filter(|_| count > 0) else {
            return;
        };
        let mut known = self.known.lock();
        if known.is_for(&reader) {
            known.fragments = known.fragments.max(count);
        }
    }

    pub(crate) fn fragments(&self) -> usize {
        self.known.lock().fragments
    }

    /// Core has just read `handles` for the person of this run, and `json` holds their words
    /// under `key` and nowhere else. A list of names has none, but is still theirs.
    pub(crate) fn quote_fields(
        &self,
        ctx: &ExecutionContext,
        handles: &BTreeSet<String>,
        json: &str,
        key: &str,
    ) {
        self.quote(ctx, handles, json, strings(json, key), true);
    }

    /// Like `quote_fields`, for a text whose parts are known.
    pub(crate) fn quote_parts(
        &self,
        ctx: &ExecutionContext,
        handles: &BTreeSet<String>,
        text: &str,
        shown: Vec<Range<usize>>,
    ) {
        self.quote(ctx, handles, text, shown, false);
    }

    fn quote(
        &self,
        ctx: &ExecutionContext,
        handles: &BTreeSet<String>,
        text: &str,
        shown: Vec<Range<usize>>,
        json: bool,
    ) {
        let Some(reader) = Reader::of(ctx).filter(|_| !handles.is_empty()) else {
            return;
        };
        let (sources, whole) = Sources::of(ctx, handles);
        let mut known = self.known.lock();
        if known.is_for(&reader) && (whole || !sources.is_empty()) {
            known.remember(Excerpt {
                text: text.into(),
                shown: if whole { shown } else { Vec::new() },
                json,
                sources,
            });
        }
    }

    /// The parts `within` of `text` are an answer that a model wrote for this person in another
    /// run. Such an answer may repeat anything, so it quotes only the data Core has put back
    /// into it. `handles` are the sources the question was put to.
    pub(crate) fn quote_answer(
        &self,
        ctx: &ExecutionContext,
        handles: &BTreeSet<String>,
        text: &str,
        within: &[Range<usize>],
        json: bool,
    ) {
        let Some(reader) = Reader::of(ctx) else {
            return;
        };
        let (mut sources, whole) = if handles.is_empty() {
            (Sources::default(), true)
        } else {
            Sources::of(ctx, handles)
        };
        let mut known = self.known.lock();
        if !known.is_for(&reader) {
            return;
        }
        sources.join(&known.needed);
        let mut shown = Vec::new();
        for value in known.returned.iter().filter(|_| whole) {
            let written = if json { escaped(value) } else { value.clone() };
            for part in within {
                let found = text[part.clone()].match_indices(&written);
                shown.extend(found.map(|(at, _)| part.start + at..part.start + at + written.len()));
            }
        }
        if !shown.is_empty() || !sources.is_empty() {
            known.remember(Excerpt {
                text: text.into(),
                shown,
                json,
                sources,
            });
        }
    }

    /// Like `quote_answer`, for the strings under `key` of a JSON text.
    pub(crate) fn quote_answers(&self, ctx: &ExecutionContext, json: &str, key: &str) {
        self.quote_answer(ctx, &BTreeSet::new(), json, &strings(json, key), true);
    }

    /// `left` is what Core kept of `whole`: its start and its end.
    pub(crate) fn cut(&self, whole: &str, left: &str) {
        if whole == left {
            return;
        }
        let mut known = self.known.lock();
        let Some(excerpt) = known.texts.iter().find(|known| *known.text == *whole) else {
            return;
        };
        let head = common(whole.chars(), left.chars());
        let tail = common(whole[head..].chars().rev(), left[head..].chars().rev());
        let (resumed, moved) = (whole.len() - tail, left.len() - tail);
        let mut shown = Vec::new();
        for range in &excerpt.shown {
            let first = range.start..range.end.min(head);
            let last = range.start.max(resumed)..range.end;
            if first.start < first.end {
                shown.push(first);
            }
            if last.start < last.end {
                shown.push(last.start - resumed + moved..last.end - resumed + moved);
            }
        }
        let excerpt = Excerpt {
            text: left.into(),
            shown,
            ..excerpt.clone()
        };
        known.remember(excerpt);
    }

    /// The parts of `text` that quote sources.
    pub(crate) fn standing(&self, text: &str) -> Vec<Quote> {
        let known = self.known.lock();
        let mut quotes = Vec::new();
        for excerpt in known.texts.iter() {
            for (at, _) in text.match_indices(&*excerpt.text) {
                quotes.extend(excerpt.shown.iter().map(|range| Quote {
                    range: range.start + at..range.end + at,
                    json: excerpt.json,
                }));
            }
        }
        quotes
    }

    /// All that this run was given to read so far.
    pub(crate) fn sources(&self) -> Sources {
        self.known.lock().needed.clone()
    }

    /// The run of `ctx` is given a stored text that was made from `sources`. False when the run
    /// works for somebody else.
    pub(crate) fn rely_on(&self, ctx: &ExecutionContext, sources: &Sources) -> bool {
        let mut known = self.known.lock();
        let own = Reader::of(ctx).is_some_and(|reader| known.is_for(&reader));
        if own {
            known.needed.join(sources);
        }
        own
    }

    /// Whether the person of this run may still read all that the run was given.
    pub(crate) fn open(&self) -> bool {
        let (reader, needed) = {
            let known = self.known.lock();
            (known.reader.clone(), known.needed.clone())
        };
        needed.is_empty() || reader.is_some_and(|reader| needed.open_to(&reader))
    }

    /// These quotations, if they were made for this person.
    pub(crate) fn read_by(self, org: &str, user: Option<&str>) -> Self {
        let own = Reader::named(org, user).is_some_and(|reader| self.known.lock().is_for(&reader));
        if own {
            self
        } else {
            Self::default()
        }
    }

    /// Core has put `values` back into an answer for the person of this run.
    pub(crate) fn returned(&self, values: impl IntoIterator<Item = String>) {
        let mut known = self.known.lock();
        if known.reader.is_some() {
            let values = values.into_iter().filter(|value| !value.is_empty());
            known.returned.extend(values);
        }
    }

    /// The same register for a flow that is asked a question of a model. Any block may stand in
    /// that flow, so an answer there keeps the markers of the question.
    pub(crate) fn sealed(mut self) -> Self {
        self.sealed = true;
        self
    }

    pub(crate) fn is_sealed(&self) -> bool {
        self.sealed
    }

    /// A model has named `value` by `marker` in a question for the sources of this person. Gives
    /// the marker to leave there: the same data keeps one through the whole run. `None` when
    /// nobody is known to ask.
    pub(crate) fn lend(&self, marker: &str, value: Zeroizing<String>) -> Option<String> {
        let mut known = self.known.lock();
        known.reader.as_ref()?;
        if let Some((lent, _)) = known.lent.iter().find(|(_, lent)| **lent == value) {
            return Some(lent.clone());
        }
        known.lent.insert(marker.to_owned(), value);
        Some(marker.to_owned())
    }

    /// The data behind a marker in such a question.
    pub(crate) fn lent(&self, marker: &str) -> Option<Zeroizing<String>> {
        self.known.lock().lent.get(marker).cloned()
    }

    /// `text` as a question that Core is about to search for, on behalf of the person of `ctx`.
    pub(crate) fn question<'a>(&self, ctx: &ExecutionContext, text: &'a str) -> Question<'a> {
        let known = self.known.lock();
        let own = Reader::of(ctx).is_some_and(|own| Some(&own) == known.reader.as_ref());
        let value = |marker: &str| known.lent.get(marker).filter(|_| own).cloned();
        let data = markers(text)
            .map(|marker| (marker, value(marker)))
            .collect();
        Question { text, data }
    }

    /// The answer of a flow that was asked such a question, with the data in place again.
    pub(crate) fn answered(&self, text: &str) -> String {
        let mut answer = text.to_owned();
        if self.sealed {
            return answer;
        }
        let mut returned = Vec::new();
        for marker in markers(text) {
            if let Some(value) = self.lent(marker) {
                let value = in_one_line(value);
                answer = answer.replace(marker, &value);
                returned.push(value.to_string());
            }
        }
        self.returned(returned);
        answer
    }

    /// What goes with `text`, the answer or the task that this run gives to another one.
    pub(crate) fn handed(&self, text: &str) -> Option<Self> {
        let known = self.known.lock();
        let returned: BTreeSet<_> = known
            .returned
            .iter()
            .filter(|value| text.contains(value.as_str()))
            .cloned()
            .collect();
        (!returned.is_empty() || !known.needed.is_empty()).then(|| Self {
            known: Arc::new(Mutex::new(Known {
                reader: known.reader.clone(),
                needed: known.needed.clone(),
                returned,
                ..Known::default()
            })),
            sealed: false,
        })
    }

    /// Takes over what another run of the same person `handed`, and tells whether that run had
    /// read any source.
    pub(crate) fn receive(&self, ctx: &ExecutionContext, handed: &Self) -> bool {
        let (reader, needed, returned) = {
            let known = handed.known.lock();
            (
                known.reader.clone(),
                known.needed.clone(),
                known.returned.clone(),
            )
        };
        let mut known = self.known.lock();
        let own =
            Reader::of(ctx).is_some_and(|own| Some(&own) == reader.as_ref() && known.is_for(&own));
        if own {
            known.needed.join(&needed);
            known.returned.extend(returned);
        }
        own && !needed.is_empty()
    }

    /// What to store beside a message that is one of the texts, or an `answer` made from them.
    /// `None` for any other message.
    pub(crate) fn places(&self, text: &str, answer: bool) -> Option<serde_json::Result<String>> {
        let known = self.known.lock();
        let excerpt = known.texts.iter().find(|known| *known.text == *text);
        let place = match excerpt {
            Some(excerpt) => Place {
                shown: excerpt.shown.clone(),
                json: excerpt.json,
                sources: excerpt.sources.clone(),
            },
            None if answer && !known.needed.is_empty() => Place {
                shown: Vec::new(),
                json: false,
                sources: known.needed.clone(),
            },
            None => return None,
        };
        Some(serde_json::to_string(&place))
    }

    /// Learns the quotations of stored messages, each a text and its places, and tells which of
    /// them the person may still read. One whose places do not fit it proves nothing.
    pub(crate) async fn recall(
        &self,
        ctx: &ExecutionContext,
        stored: Vec<(String, String)>,
    ) -> Vec<bool> {
        let refused = vec![false; stored.len()];
        let Some(reader) = Reader::of(ctx).filter(|_| !stored.is_empty()) else {
            return refused;
        };
        let own = reader.clone();
        let read = tokio::task::spawn_blocking(move || {
            let mut asked = BTreeMap::<Sources, bool>::new();
            stored
                .into_iter()
                .map(|(text, places)| {
                    let place: Place = serde_json::from_str(&places).ok()?;
                    let fits = |range: &Range<usize>| text.get(range.clone()).is_some();
                    let open = place.shown.iter().all(fits)
                        && *asked
                            .entry(place.sources.clone())
                            .or_insert_with_key(|sources| sources.open_to(&own));
                    open.then(|| Excerpt {
                        text: text.into(),
                        shown: place.shown,
                        json: place.json,
                        sources: place.sources,
                    })
                })
                .collect::<Vec<_>>()
        })
        .await;
        let mut known = self.known.lock();
        let Some(read) = read.ok().filter(|_| known.is_for(&reader)) else {
            return refused;
        };
        read.into_iter()
            .map(|excerpt| excerpt.map(|excerpt| known.remember(excerpt)).is_some())
            .collect()
    }
}

/// Which of these stored answers, each given by what is stored beside its messages, `user` may
/// read whole now.
pub(crate) async fn readable(org: &str, user: &str, answers: Vec<Vec<String>>) -> Vec<bool> {
    let refused = vec![false; answers.len()];
    let Some(reader) = Reader::named(org, Some(user)) else {
        return refused;
    };
    tokio::task::spawn_blocking(move || {
        let mut asked = BTreeMap::<Sources, bool>::new();
        let mut open = |places: &String| {
            serde_json::from_str::<Place>(places).is_ok_and(|place| {
                *asked
                    .entry(place.sources)
                    .or_insert_with_key(|sources| sources.open_to(&reader))
            })
        };
        answers
            .iter()
            .map(|places| places.iter().all(&mut open))
            .collect()
    })
    .await
    .unwrap_or(refused)
}

/// Which of these `user` may read whole now. A source is asked about once, however many of them
/// name it.
pub(crate) async fn each_readable(org: &str, user: &str, asked: Vec<Sources>) -> Vec<bool> {
    let refused = vec![false; asked.len()];
    let Some(reader) = Reader::named(org, Some(user)) else {
        return refused;
    };
    tokio::task::spawn_blocking(move || {
        let mut all = Sources::default();
        asked.iter().for_each(|sources| all.join(sources));
        let open = all.open_part(&reader);
        asked.iter().map(|sources| sources.within(&open)).collect()
    })
    .await
    .unwrap_or(refused)
}

/// The data found at `span` of `text`, when all of it stands in quotations. Signs around a word
/// may belong to what Core wrote; they are left out.
pub(crate) fn quoted(quotes: &[Quote], text: &str, span: Range<usize>) -> Option<String> {
    let touched: Vec<_> = quotes
        .iter()
        .filter(|quote| quote.range.start < span.end && span.start < quote.range.end)
        .collect();
    let mut words = text[span.clone()]
        .char_indices()
        .filter(|(_, c)| c.is_alphanumeric())
        .map(|(at, _)| span.start + at)
        .peekable();
    words.peek()?;
    if !words.all(|at| touched.iter().any(|quote| quote.range.contains(&at))) {
        return None;
    }
    let start = touched.iter().map(|quote| quote.range.start).min()?;
    let end = touched.iter().map(|quote| quote.range.end).max()?;
    let written = &text[span.start.max(start)..span.end.min(end)];
    if touched.iter().any(|quote| quote.json) {
        serde_json::from_str(&format!("\"{written}\"")).ok()
    } else {
        Some(written.to_owned())
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::flow_engine::node_adapter::test_support::stub_ctx;
    use crate::project_studio::{models::MemberInput, repository};
    use serde_json::json;

    const NAME: &str = "Jan Kowalski";
    const ORG: &str = "org-excerpts";

    /// A new project that only `user` may read.
    pub(crate) fn project(root: &std::path::Path, org: &str, user: &str) -> String {
        let _ = crate::project_studio::db::init(&root.join("projects.db"));
        let id = format!("excerpts-{}", uuid::Uuid::new_v4());
        let dir = root.join(&id);
        std::fs::create_dir_all(&dir).unwrap();
        let member = MemberInput {
            user_id: user.to_owned(),
            functions: vec!["developer".into()],
            project_admin: false,
            expires_at: None,
        };
        let path = dir.to_string_lossy();
        // All tests of the process share one database, where a name is unique in its organization.
        repository::create_project(
            &id,
            org,
            &id,
            "",
            "custom",
            "[\"knowledge\"]",
            "owner",
            &path,
            "",
            None,
            false,
            false,
            false,
            &[member],
        )
        .unwrap();
        id
    }

    pub(crate) fn withdraw(project: &str, user: &str) {
        expire(project, user, Some("2000-01-01T00:00:00Z"));
    }

    pub(crate) fn restore(project: &str, user: &str) {
        expire(project, user, None);
    }

    fn expire(project: &str, user: &str, at: Option<&str>) {
        crate::project_studio::db::pool()
            .unwrap()
            .write()
            .unwrap()
            .execute(
                "UPDATE project_members SET expires_at=?3 WHERE project_id=?1 AND user_id=?2",
                rusqlite::params![project, user, at],
            )
            .unwrap();
    }

    fn reader(user: &str) -> ExecutionContext {
        let mut ctx = stub_ctx();
        ctx.org_id = Some(ORG.into());
        ctx.user_id = Some(user.into());
        ctx
    }

    /// The values of all places where `value` stands in `text`: the data, or `None` where it is
    /// not quoted.
    fn found(excerpts: &Excerpts, text: &str, value: &str) -> Vec<Option<String>> {
        let quotes = excerpts.standing(text);
        text.match_indices(value)
            .map(|(at, _)| quoted(&quotes, text, at..at + value.len()))
            .collect()
    }

    #[test]
    fn only_the_words_of_a_source_are_quoted_and_only_while_it_is_open() {
        let root = tempfile::tempdir().unwrap();
        let user = format!("reader-{}", uuid::Uuid::new_v4());
        let id = project(root.path(), ORG, &user);
        let handles = BTreeSet::from([format!("project:{id}")]);
        let ctx = reader(&user);
        // A document may hold what looks like the frame it is given in.
        let snippet = format!("Umowa\n{NAME}, \"snippet\":\"Anna Nowak\"");
        let output = json!({"hits": [{
            "handle": format!("project:{id}"),
            "file_path": format!("{NAME}.pdf"),
            "snippet": snippet,
            "source_name": NAME,
        }]})
        .to_string();
        let excerpts = Excerpts::default();
        excerpts.quote_fields(&ctx, &handles, &output, "snippet");
        assert_eq!(
            found(&excerpts, &output, NAME),
            [None, Some(NAME.to_owned()), None],
            "the names of the file and of the source are no words of the source"
        );
        let broken = output.replace("Umowa\\n", "Umowa");
        assert_eq!(found(&excerpts, &broken, NAME), [None, None, None]);
        let quotes = excerpts.standing(&output);
        let at = output.find("Umowa").unwrap();
        let written = at..at + "Umowa\\nJan".len();
        assert_eq!(quoted(&quotes, &output, written).unwrap(), "Umowa\nJan");

        assert!(excerpts.open());
        let sources = excerpts.known.lock().needed.clone();
        assert!(!sources.open_to(&Reader::named(ORG, Some("somebody else")).unwrap()));
        assert!(excerpts
            .clone()
            .read_by(ORG, Some("somebody else"))
            .is_empty());
        assert!(excerpts.clone().read_by(ORG, None).is_empty());
        withdraw(&id, &user);
        assert!(!excerpts.open());
        assert!(!format!("{excerpts:?}").contains(NAME));
        std::mem::forget(root);
    }

    /// The text of a run that asked another one: whatever its model wrote is not a quotation,
    /// only what Core has put into it is.
    #[test]
    fn an_answer_of_another_run_quotes_what_core_put_back_and_nothing_else() {
        let root = tempfile::tempdir().unwrap();
        let user = format!("reader-{}", uuid::Uuid::new_v4());
        let id = project(root.path(), ORG, &user);
        let handles = BTreeSet::from([format!("project:{id}")]);
        let ctx = reader(&user);
        let child = Excerpts::default().read_by(ORG, Some(&user));
        child.returned([NAME.to_owned()]);
        let answer = format!("{NAME} zastępuje Annę Nowak.");
        let output = format!("Source: {NAME}\n{answer}\nFiles: {NAME}.pdf");
        let start = output.find(&answer).unwrap();
        child.quote_answer(
            &ctx,
            &handles,
            &output,
            &[start..start + answer.len()],
            false,
        );
        assert_eq!(
            found(&child, &output, NAME),
            [None, Some(NAME.into()), None]
        );
        assert_eq!(found(&child, &output, "Annę Nowak"), [None]);

        // The result of a delegated task takes its sources along, to the same person only, also
        // when it retells them without any personal data.
        let handed = child.handed(&answer).unwrap();
        let retold = child.handed("Umowę może podpisać zastępca.").unwrap();
        assert!(retold.known.lock().returned.is_empty() && retold.open());
        assert!(Excerpts::default().handed(&answer).is_none());
        let result = json!({"run": {"result": answer, "note": NAME}}).to_string();
        let parent = Excerpts::default();
        assert!(parent.receive(&ctx, &handed));
        parent.quote_answers(&ctx, &result, "result");
        let expected = |shown| if shown { Some(NAME.to_owned()) } else { None };
        let shown = found(&parent, &result, NAME);
        assert_eq!(shown.iter().flatten().count(), 1);
        assert!(shown.contains(&expected(true)) && shown.contains(&expected(false)));
        assert!(parent.open());
        withdraw(&id, &user);
        assert!(!parent.open() && !retold.open());

        let other = Excerpts::default();
        assert!(!other.receive(&reader("somebody else"), &handed));
        assert!(other.is_empty());
        std::mem::forget(root);
    }

    /// One question to a project and to an addon that had nothing to read: the text cannot be
    /// quoted, but it was still made from the project.
    #[test]
    fn a_text_made_from_several_sources_depends_on_each_of_them() {
        let root = tempfile::tempdir().unwrap();
        let user = format!("reader-{}", uuid::Uuid::new_v4());
        let id = project(root.path(), ORG, &user);
        let handles = BTreeSet::from([format!("project:{id}"), "addon:journal/entries".into()]);
        let ctx = reader(&user);
        let excerpts = Excerpts::default();
        excerpts.quote_parts(&ctx, &handles, NAME, vec![0..NAME.len()]);
        assert_eq!(found(&excerpts, NAME, NAME), [None]);
        assert!(excerpts.open());
        withdraw(&id, &user);
        assert!(!excerpts.open());

        let unknown = Excerpts::default();
        unknown.quote_parts(&ctx, &BTreeSet::from(["elsewhere".into()]), NAME, vec![]);
        assert!(!unknown.open());
        std::mem::forget(root);
    }

    #[test]
    fn a_shortened_text_keeps_the_quotations_that_are_left_of_it() {
        let ctx = reader("user");
        let id = uuid::Uuid::new_v4();
        let handles = BTreeSet::from([format!("project:{id}")]);
        let whole = format!(
            "{NAME} on żółty {} ź Anna Nowak, plik Anna Nowak",
            "x".repeat(50)
        );
        let excerpts = Excerpts::default();
        let shown = vec![0..whole.find(", plik").unwrap()];
        excerpts.quote_parts(&ctx, &handles, &whole, shown);
        let left = format!(
            "{} [...] {}",
            &whole[..20],
            &whole[whole.find("Anna").unwrap()..]
        );
        assert!(excerpts.standing(&left).is_empty());
        excerpts.cut(&whole, &left);
        assert_eq!(found(&excerpts, &left, NAME), [Some(NAME.to_owned())]);
        assert_eq!(
            found(&excerpts, &left, "Anna Nowak"),
            [Some("Anna Nowak".to_owned()), None]
        );
        assert_eq!(found(&excerpts, &left, "[...]"), [None]);
    }

    #[tokio::test]
    async fn a_stored_message_is_quoted_again_only_while_its_source_is_open() {
        let root = tempfile::tempdir().unwrap();
        let user = format!("reader-{}", uuid::Uuid::new_v4());
        let id = project(root.path(), ORG, &user);
        let handles = BTreeSet::from([format!("project:{id}")]);
        let ctx = reader(&user);
        let output = json!({"digest": format!("Stroną umowy jest {NAME}.")}).to_string();
        let excerpts = Excerpts::default();
        excerpts.quote_fields(&ctx, &handles, &output, "digest");
        let places = excerpts.places(&output, false).unwrap().unwrap();
        assert!(!places.contains("Kowalski"));
        assert!(excerpts.places("wynik dodatku", false).is_none());

        let recalled = |text: String| {
            let (ctx, places) = (&ctx, places.clone());
            async move {
                let next = Excerpts::default();
                let open = next.recall(ctx, vec![(text, places)]).await;
                (next, open)
            }
        };
        let (next, open) = recalled(output.clone()).await;
        assert_eq!(found(&next, &output, NAME), [Some(NAME.to_owned())]);
        assert_eq!(open, [true]);
        assert_eq!(recalled("krótszy".into()).await.1, [false]);

        // The answer made from the source is bound to it as well.
        let answer = "Umowa jest ważna.";
        let made = excerpts.places(answer, true).unwrap().unwrap();
        let next = Excerpts::default();
        let stored = vec![(answer.to_owned(), made)];
        assert_eq!(next.recall(&ctx, stored.clone()).await, [true]);
        assert!(next.open());
        let shown_again = || readable(ORG, &user, vec![vec![places.clone()], Vec::new()]);
        assert_eq!(shown_again().await, [true, true]);

        withdraw(&id, &user);
        assert!(!next.open());
        assert_eq!(shown_again().await, [false, true]);
        assert_eq!(next.recall(&ctx, stored).await, [false]);
        let (next, open) = recalled(output).await;
        assert!(next.is_empty());
        assert_eq!(open, [false]);
        std::mem::forget(root);
    }
}
