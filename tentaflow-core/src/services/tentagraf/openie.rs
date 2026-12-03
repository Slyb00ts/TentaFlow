// ===== File: services/tentagraf/openie.rs - entity and triple extraction per fragment, with cache =====
//
// One fragment = one entity call + one triple call conditioned on the entity
// list. Packing several fragments into one call would lose which fragment a
// triple came from, and the fact->passage and passage->entity links are the
// core of the graph.
//
// Weak local models break JSON, so the parser is lenient the way the
// reference implementation is: the first decodable JSON object carrying the
// field wins (text around it is ignored), a bare list is accepted for
// entities, a cut-off answer is repaired before parsing, malformed triples are
// dropped one by one. An unreadable answer gets ONE repair call that replays
// the bad answer and asks again; still unreadable marks the fragment
// `unreadable` instead of failing the document, and only a share above
// `unreadable_limit` fails it. A call that failed for its fragment alone
// (`FragmentCallFailed`: a timeout, a refused request) counts the same way,
// without a repair call: there is no answer to replay, and a model that ran
// into the deadline once would only do it again.
//
// Results are cached under (sha256 of the fragment text, extractor identity)
// BEFORE normalization and filtering, written right after each successful
// fragment, so an interrupted document pays only for the fragments it had not
// reached and a re-ingest of unchanged text calls no model at all. An
// unreadable answer is never cached: it is the model failing on this call,
// not a property of the text, and a retry of the document must ask again.
// A row is written only while the document's source file exists, so an
// extraction still running when its file is deleted leaves no text behind.

use std::collections::HashSet;

use futures::{StreamExt, TryStreamExt};
use rusqlite::{params, Connection, OptionalExtension};
use serde::Serialize;
use serde_json::Value;
use sha2::{Digest, Sha256};

use super::normalize::{normalize, occurs_in, text_sha256};
use super::prompts::{ner_user_turn, triples_user_turn, REPAIR_PROMPT};
use super::{
    ChatModel, ChatReply, ChatRequest, ChatRole, ChatTurn, FragmentCallFailed, OpenIeStep, Result,
    TentaGrafError,
};
use crate::db::DbPool;

/// Version of the parsing rules. Part of the extractor identity: a parser that
/// reads answers differently must not reuse results cached by another one.
pub const PARSER_VERSION: &str = "openie_parser_v2";

/// One-shot example of a step, replayed as real user/assistant turns.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Example {
    pub user: String,
    pub assistant: String,
}

/// Everything that decides what one OpenIE step answers.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct StepPrompt {
    pub system: String,
    pub examples: Vec<Example>,
    /// Target model the call goes to (an alias already resolved), so two
    /// aliases pointing at one model share the cache and a re-pointed alias
    /// does not.
    pub model: String,
    pub temperature: Option<f32>,
    pub max_tokens: Option<u32>,
}

impl StepPrompt {
    /// `[system, user_1, assistant_1, ..., user]`.
    pub fn turns(&self, user: String) -> Vec<ChatTurn> {
        let mut turns = Vec::with_capacity(2 + 2 * self.examples.len());
        turns.push(ChatTurn {
            role: ChatRole::System,
            content: self.system.clone(),
        });
        for example in &self.examples {
            turns.push(ChatTurn {
                role: ChatRole::User,
                content: example.user.clone(),
            });
            turns.push(ChatTurn {
                role: ChatRole::Assistant,
                content: example.assistant.clone(),
            });
        }
        turns.push(ChatTurn {
            role: ChatRole::User,
            content: user,
        });
        turns
    }
}

/// The two steps of one extractor.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Extractor {
    pub ner: StepPrompt,
    pub triples: StepPrompt,
}

impl Extractor {
    /// SHA-256 over both steps (prompts, examples, target model, temperature,
    /// token limit) and the parser version. Graphs may mix extractors; the
    /// cache never does.
    pub fn id(&self) -> String {
        #[derive(Serialize)]
        struct Identity<'a> {
            parser: &'a str,
            extractor: &'a Extractor,
        }
        let canonical = serde_json::to_vec(&Identity {
            parser: PARSER_VERSION,
            extractor: self,
        })
        .unwrap_or_default();
        hex::encode(Sha256::digest(&canonical))
    }

    /// Normalized subjects/objects/entities of the examples. A model that
    /// copies its example produces exactly these.
    fn example_terms(&self) -> HashSet<String> {
        let mut terms = HashSet::new();
        for example in &self.ner.examples {
            for entity in parse_ner(&example.assistant, false).unwrap_or_default() {
                terms.extend(normalize(&entity));
            }
        }
        for example in &self.triples.examples {
            for [s, _, o] in parse_triples(&example.assistant, false).unwrap_or_default() {
                terms.extend(normalize(&s));
                terms.extend(normalize(&o));
            }
        }
        terms
    }
}

/// Outcome of OpenIE for one fragment, as cached.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OpenIeState {
    /// Both steps answered readably.
    Ok,
    /// An answer stayed unreadable after the repair call, or a call failed for
    /// this fragment alone.
    Unreadable,
    /// The entity step found nothing, so the triple step was not called
    /// (its "at least one listed entity" rule cannot be met).
    NoEntities,
}

impl OpenIeState {
    pub fn as_str(self) -> &'static str {
        match self {
            OpenIeState::Ok => "ok",
            OpenIeState::Unreadable => "unreadable",
            OpenIeState::NoEntities => "no_entities",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "ok" => Some(OpenIeState::Ok),
            "unreadable" => Some(OpenIeState::Unreadable),
            "no_entities" => Some(OpenIeState::NoEntities),
            _ => None,
        }
    }
}

/// Entities and triples of one fragment, in model spelling (not normalized).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Extraction {
    pub state: OpenIeState,
    pub entities: Vec<String>,
    pub triples: Vec<[String; 3]>,
}

impl Extraction {
    fn unreadable(entities: Vec<String>) -> Self {
        Extraction {
            state: OpenIeState::Unreadable,
            entities,
            triples: Vec::new(),
        }
    }
}

/// Answer limit of the entity step in the factory extractor. A reasoning
/// model (Qwen3, DeepSeek, high reasoning effort) spends most of it thinking
/// before the list, so a smaller limit cuts the answer before it starts.
pub const NER_MAX_TOKENS: u32 = 16_000;

/// Answer limit of the triple step in the factory extractor, sized for a
/// reasoning model like [`NER_MAX_TOKENS`]. An answer cut there is still read
/// (`repair_truncated_json`).
pub const TRIPLES_MAX_TOKENS: u32 = 16_000;

/// Entity step limits earlier builds seeded; a row still holding one was never
/// tuned by an admin and takes [`NER_MAX_TOKENS`].
pub const NER_SEEDED_MAX_TOKENS: &[u32] = &[2048];

/// Triple step limits earlier builds seeded; a row still holding one was never
/// tuned by an admin and takes [`TRIPLES_MAX_TOKENS`].
pub const TRIPLES_SEEDED_MAX_TOKENS: &[u32] = &[4096, 1536];

/// Limits of the OpenIE stage.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct OpenIeSettings {
    /// Fragments of one document extracted at once.
    pub concurrency: usize,
    /// Entities and triples accepted from one answer.
    pub max_items: usize,
    /// An element longer than this is dropped, not cut: cutting would change
    /// its identity.
    pub max_element_chars: usize,
    /// Share of unreadable fragments above which the document fails.
    pub unreadable_limit: f64,
}

impl Default for OpenIeSettings {
    fn default() -> Self {
        OpenIeSettings {
            concurrency: 2,
            max_items: 128,
            max_element_chars: 200,
            unreadable_limit: 0.2,
        }
    }
}

/// Result of the OpenIE stage for one document.
#[derive(Debug, Clone, PartialEq)]
pub struct OpenIeOutcome {
    pub extractor_id: String,
    /// One entry per input fragment, in input order, filtered and limited.
    pub fragments: Vec<Extraction>,
    pub llm_calls: usize,
    pub cache_hits: usize,
    pub unreadable: usize,
}

/// Extracts entities and triples of every fragment of document `doc_id` (its
/// `source_files.file_id`). Cache hits call no model; every fresh readable
/// result is cached immediately. Fails on the first model error that is not
/// the fragment's own (an outage, a stopped run; finished fragments stay
/// cached), when the source file was deleted meanwhile, and when the share of
/// unreadable fragments exceeds `settings.unreadable_limit`.
pub async fn extract(
    db: &DbPool,
    model: &dyn ChatModel,
    extractor: &Extractor,
    doc_id: &str,
    fragments: &[String],
    settings: &OpenIeSettings,
) -> Result<OpenIeOutcome> {
    let extractor_id = extractor.id();
    let example_terms = extractor.example_terms();
    // The futures are built before the stream: a stream holding a closure
    // that borrows its argument is not provably `Send`, and callers run this
    // inside `Send` futures (flow blocks, ingest jobs).
    let jobs: Vec<_> = fragments
        .iter()
        .enumerate()
        .map(|(index, text)| {
            extract_fragment(db, model, extractor, &extractor_id, doc_id, index, text)
        })
        .collect();
    let results: Vec<(Extraction, usize, bool)> = futures::stream::iter(jobs)
        .buffered(settings.concurrency.max(1))
        .try_collect()
        .await?;

    let mut outcome = OpenIeOutcome {
        extractor_id: extractor_id.clone(),
        fragments: Vec::with_capacity(results.len()),
        llm_calls: 0,
        cache_hits: 0,
        unreadable: 0,
    };
    for ((raw, calls, hit), text) in results.into_iter().zip(fragments) {
        outcome.llm_calls += calls;
        outcome.cache_hits += usize::from(hit);
        if raw.state == OpenIeState::Unreadable {
            outcome.unreadable += 1;
        }
        outcome
            .fragments
            .push(screen(raw, text, &example_terms, settings));
    }
    let total = fragments.len();
    if total > 0 && outcome.unreadable as f64 / total as f64 > settings.unreadable_limit {
        return Err(TentaGrafError::Unreadable {
            unreadable: outcome.unreadable,
            total,
        });
    }
    Ok(outcome)
}

/// One fragment: the cached extraction, or both model steps and a cache
/// write. Returns the extraction, the model calls made and whether it was a
/// cache hit.
async fn extract_fragment(
    db: &DbPool,
    model: &dyn ChatModel,
    extractor: &Extractor,
    extractor_id: &str,
    doc_id: &str,
    index: usize,
    text: &str,
) -> Result<(Extraction, usize, bool)> {
    let sha = text_sha256(text);
    let cached = {
        let conn = db.read()?;
        read_cache(&conn, &sha, extractor_id)?
    };
    if let Some(hit) = cached {
        return Ok((hit, 0, true));
    }
    let (fresh, calls) = run_fragment(model, extractor, index, text).await?;
    if fresh.state != OpenIeState::Unreadable {
        let conn = db.write()?;
        if !write_cache(&conn, doc_id, &sha, extractor_id, &fresh)? {
            return Err(TentaGrafError::InvalidDocument(
                "the source file no longer exists".into(),
            ));
        }
    }
    Ok((fresh, calls, false))
}

/// Both model steps for one fragment; returns the extraction and the number
/// of model calls made.
async fn run_fragment(
    model: &dyn ChatModel,
    extractor: &Extractor,
    index: usize,
    text: &str,
) -> Result<(Extraction, usize)> {
    let (entities, mut calls) = ask(
        model,
        OpenIeStep::Ner,
        index,
        &extractor.ner,
        ner_user_turn(text),
        |reply| parse_ner(&reply.text, reply.truncated),
    )
    .await?;
    let Some(entities) = entities else {
        return Ok((Extraction::unreadable(Vec::new()), calls));
    };
    if entities.is_empty() {
        return Ok((
            Extraction {
                state: OpenIeState::NoEntities,
                entities,
                triples: Vec::new(),
            },
            calls,
        ));
    }
    let (triples, triple_calls) = ask(
        model,
        OpenIeStep::Triples,
        index,
        &extractor.triples,
        triples_user_turn(text, &entities),
        |reply| parse_triples(&reply.text, reply.truncated),
    )
    .await?;
    calls += triple_calls;
    Ok(match triples {
        Some(triples) => (
            Extraction {
                state: OpenIeState::Ok,
                entities,
                triples,
            },
            calls,
        ),
        None => (Extraction::unreadable(entities), calls),
    })
}

/// One model call. `None` = the call failed for this fragment alone.
async fn call(model: &dyn ChatModel, request: ChatRequest<'_>) -> Result<Option<ChatReply>> {
    match model.chat(request).await {
        Ok(reply) => Ok(Some(reply)),
        Err(error) if error.downcast_ref::<FragmentCallFailed>().is_some() => {
            // The error text is the backend's, never the fragment's content.
            tracing::warn!(
                step = request.step.as_str(),
                fragment = request.fragment,
                attempt = request.attempt,
                "TentaGraf: {error:#}; the fragment counts as unreadable"
            );
            Ok(None)
        }
        Err(error) => Err(TentaGrafError::Model(error)),
    }
}

/// One step with at most one repair call. `None` = unreadable after repair,
/// or a call of the step failed for this fragment alone.
async fn ask<T>(
    model: &dyn ChatModel,
    step: OpenIeStep,
    fragment: usize,
    prompt: &StepPrompt,
    user: String,
    parse: impl Fn(&ChatReply) -> Option<T>,
) -> Result<(Option<T>, usize)> {
    let mut turns = prompt.turns(user);
    let request = ChatRequest {
        step,
        fragment,
        attempt: 0,
        prompt,
        turns: &turns,
    };
    let Some(first) = call(model, request).await? else {
        return Ok((None, 1));
    };
    if let Some(parsed) = parse(&first) {
        return Ok((Some(parsed), 1));
    }
    turns.push(ChatTurn {
        role: ChatRole::Assistant,
        content: first.text,
    });
    turns.push(ChatTurn {
        role: ChatRole::User,
        content: REPAIR_PROMPT.to_string(),
    });
    let request = ChatRequest {
        step,
        fragment,
        attempt: 1,
        prompt,
        turns: &turns,
    };
    let second = call(model, request).await?;
    Ok((second.as_ref().and_then(parse), 2))
}

/// Drops copies of the example and oversized elements, then caps the counts.
/// A subject, object or entity equal (after normalization) to an example term
/// that the fragment itself does not contain is the model reciting its
/// example. Predicates are not screened: a short verb phrase of the example
/// ("jest") is legitimately reused for facts the fragment states in other
/// words.
fn screen(
    raw: Extraction,
    fragment: &str,
    example_terms: &HashSet<String>,
    settings: &OpenIeSettings,
) -> Extraction {
    let fragment_norm = normalize(fragment).unwrap_or_default();
    let fragment_words: Vec<&str> = fragment_norm.split(' ').collect();
    let recited = |element: &str| {
        normalize(element)
            .is_some_and(|norm| example_terms.contains(&norm) && !occurs_in(&norm, &fragment_words))
    };
    let fits = |element: &str| element.chars().count() <= settings.max_element_chars;
    let entities = raw
        .entities
        .into_iter()
        .filter(|e| fits(e) && !recited(e))
        .take(settings.max_items)
        .collect();
    let triples = raw
        .triples
        .into_iter()
        .filter(|t| t.iter().all(|e| fits(e)) && !recited(&t[0]) && !recited(&t[2]))
        .take(settings.max_items)
        .collect();
    Extraction {
        state: raw.state,
        entities,
        triples,
    }
}

/// Cached extraction for `(text_sha256, extractor_id)`. A row in the
/// `unreadable` state is never a hit: the fragment goes to the model again.
pub fn read_cache(
    conn: &Connection,
    text_sha256: &str,
    extractor_id: &str,
) -> Result<Option<Extraction>> {
    let row: Option<(String, String, String)> = conn
        .query_row(
            "SELECT state, ner_json, triples_json FROM tg_openie_cache \
             WHERE text_sha256 = ?1 AND extractor_id = ?2",
            params![text_sha256, extractor_id],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .optional()?;
    let Some((state, ner_json, triples_json)) = row else {
        return Ok(None);
    };
    let corrupt = |what: &str| TentaGrafError::Corrupt(format!("OpenIE cache {what}"));
    let state = OpenIeState::parse(&state).ok_or_else(|| corrupt("state"))?;
    if state == OpenIeState::Unreadable {
        return Ok(None);
    }
    let entities: Vec<String> = serde_json::from_str(&ner_json).map_err(|_| corrupt("entities"))?;
    let triples: Vec<[String; 3]> =
        serde_json::from_str(&triples_json).map_err(|_| corrupt("triples"))?;
    Ok(Some(Extraction {
        state,
        entities,
        triples,
    }))
}

/// Stores one raw extraction of a fragment of document `doc_id`; a later
/// write for the same key replaces it. The existence of the source file is
/// checked in the same statement, so a file deleted while its extraction ran
/// gets no row. Returns whether the row was written.
pub fn write_cache(
    conn: &Connection,
    doc_id: &str,
    text_sha256: &str,
    extractor_id: &str,
    extraction: &Extraction,
) -> Result<bool> {
    let ner_json = serde_json::to_string(&extraction.entities)
        .map_err(|e| TentaGrafError::Corrupt(format!("OpenIE entities: {e}")))?;
    let triples_json = serde_json::to_string(&extraction.triples)
        .map_err(|e| TentaGrafError::Corrupt(format!("OpenIE triples: {e}")))?;
    let written = conn.execute(
        "INSERT INTO tg_openie_cache(text_sha256, extractor_id, state, ner_json, triples_json) \
         SELECT ?1, ?2, ?3, ?4, ?5 WHERE EXISTS \
         (SELECT 1 FROM source_files WHERE file_id = ?6) \
         ON CONFLICT(text_sha256, extractor_id) DO UPDATE SET \
         state = excluded.state, ner_json = excluded.ner_json, \
         triples_json = excluded.triples_json, created_at = datetime('now')",
        params![
            text_sha256,
            extractor_id,
            extraction.state.as_str(),
            ner_json,
            triples_json,
            doc_id
        ],
    )?;
    Ok(written > 0)
}

/// Entity list of an answer: the `named_entities` list of the first JSON
/// object carrying it, else the whole answer as a bare JSON list of strings
/// (optionally in a ```json fence). `None` = unreadable.
pub fn parse_ner(answer: &str, truncated: bool) -> Option<Vec<String>> {
    let answer = prepared(answer, truncated);
    let items = match first_list_field(&answer, "named_entities") {
        FieldSearch::Found(items) => items,
        FieldSearch::NotList => return None,
        FieldSearch::Absent => bare_string_list(&answer)?,
    };
    let mut seen = HashSet::new();
    Some(
        items
            .iter()
            .filter_map(scalar)
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty() && seen.insert(s.clone()))
            .collect(),
    )
}

/// Triple list of an answer: the `triples` list of the first JSON object
/// carrying it, read by the shapes `triple_list` accepts. `None` = unreadable.
pub fn parse_triples(answer: &str, truncated: bool) -> Option<Vec<[String; 3]>> {
    triple_list(answer, truncated, "triples")
}

/// Facts the retrieval filter kept: the `fact` list of the first JSON object
/// carrying it, read like `parse_triples`. `None` = unreadable.
pub fn parse_filtered_facts(answer: &str, truncated: bool) -> Option<Vec<[String; 3]>> {
    triple_list(answer, truncated, "fact")
}

/// The triples of an answer. The list is the `field` list of the first JSON
/// object carrying it; without one, the first JSON value that is a list, or
/// an object whose single key holds a list (whatever the key is called). A
/// triple is a list of three scalars, or an object of exactly three scalar
/// values taken in the order written (whatever the keys are called); a list
/// of three scalars standing where the list of triples should be is one
/// triple. Numbers and booleans become strings; other items are dropped;
/// duplicates are removed keeping the first. A list found without the field
/// that holds items but no triple at all is unreadable, not "no facts".
fn triple_list(answer: &str, truncated: bool, field: &str) -> Option<Vec<[String; 3]>> {
    let answer = prepared(answer, truncated);
    let (items, by_field) = match first_list_field(&answer, field) {
        FieldSearch::Found(items) => (items, true),
        FieldSearch::NotList => return None,
        FieldSearch::Absent => (first_list(&answer)?, false),
    };
    let items = match flat_triple(&items) {
        Some(triple) => vec![Json::List(triple)],
        None => items,
    };
    let mut seen = HashSet::new();
    let triples: Vec<[String; 3]> = items
        .iter()
        .filter_map(triple_of)
        .filter(|t| seen.insert(t.clone()))
        .collect();
    if !by_field && triples.is_empty() && !items.is_empty() {
        return None;
    }
    Some(triples)
}

/// Three scalars standing as a whole list: one triple written without the
/// list around it.
fn flat_triple(items: &[Json]) -> Option<Vec<Json>> {
    (items.len() == 3 && items.iter().all(|item| scalar(item).is_some())).then(|| items.to_vec())
}

/// One triple: a list of three scalars, or an object of three scalar values.
fn triple_of(item: &Json) -> Option<[String; 3]> {
    let parts: Vec<&Json> = match item {
        Json::List(parts) => parts.iter().collect(),
        Json::Object(fields) => fields.iter().map(|(_, value)| value).collect(),
        Json::Scalar(_) => return None,
    };
    if parts.len() != 3 {
        return None;
    }
    let mut triple: [String; 3] = Default::default();
    for (slot, part) in triple.iter_mut().zip(parts) {
        *slot = scalar(part)?.trim().to_string();
    }
    Some(triple)
}

fn prepared(answer: &str, truncated: bool) -> String {
    if truncated {
        repair_truncated_json(answer)
    } else {
        answer.to_string()
    }
}

/// A decoded JSON value that keeps an object's keys in the order they were
/// written, whatever features `serde_json` was built with: a triple written
/// as an object of three fields is read in the model's order.
#[derive(Debug, Clone)]
enum Json {
    Scalar(Value),
    List(Vec<Json>),
    Object(Vec<(String, Json)>),
}

impl<'de> serde::Deserialize<'de> for Json {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> std::result::Result<Self, D::Error> {
        struct Visit;
        impl<'de> serde::de::Visitor<'de> for Visit {
            type Value = Json;
            fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
                f.write_str("a JSON value")
            }
            fn visit_bool<E>(self, v: bool) -> std::result::Result<Json, E> {
                Ok(Json::Scalar(Value::Bool(v)))
            }
            fn visit_i64<E>(self, v: i64) -> std::result::Result<Json, E> {
                Ok(Json::Scalar(Value::from(v)))
            }
            fn visit_u64<E>(self, v: u64) -> std::result::Result<Json, E> {
                Ok(Json::Scalar(Value::from(v)))
            }
            fn visit_f64<E>(self, v: f64) -> std::result::Result<Json, E> {
                Ok(Json::Scalar(Value::from(v)))
            }
            fn visit_str<E>(self, v: &str) -> std::result::Result<Json, E> {
                Ok(Json::Scalar(Value::String(v.to_string())))
            }
            fn visit_string<E>(self, v: String) -> std::result::Result<Json, E> {
                Ok(Json::Scalar(Value::String(v)))
            }
            fn visit_unit<E>(self) -> std::result::Result<Json, E> {
                Ok(Json::Scalar(Value::Null))
            }
            fn visit_none<E>(self) -> std::result::Result<Json, E> {
                Ok(Json::Scalar(Value::Null))
            }
            fn visit_seq<A: serde::de::SeqAccess<'de>>(
                self,
                mut seq: A,
            ) -> std::result::Result<Json, A::Error> {
                let mut items = Vec::new();
                while let Some(item) = seq.next_element()? {
                    items.push(item);
                }
                Ok(Json::List(items))
            }
            fn visit_map<A: serde::de::MapAccess<'de>>(
                self,
                mut map: A,
            ) -> std::result::Result<Json, A::Error> {
                let mut fields = Vec::new();
                while let Some(entry) = map.next_entry::<String, Json>()? {
                    fields.push(entry);
                }
                Ok(Json::Object(fields))
            }
        }
        deserializer.deserialize_any(Visit)
    }
}

/// The JSON value that starts at byte `start` of `text`, if one does, and
/// the byte where it ends.
fn json_at(text: &str, start: usize) -> Option<(Json, usize)> {
    let mut values = serde_json::Deserializer::from_str(&text[start..]).into_iter::<Json>();
    let value = values.next()?.ok()?;
    Some((value, start + values.byte_offset()))
}

enum FieldSearch {
    Found(Vec<Json>),
    NotList,
    Absent,
}

/// Tries to decode exactly one JSON value at every `{`; the first object
/// holding `field` decides. An object without the field does not end the
/// search: the field may sit in an object nested inside it.
fn first_list_field(text: &str, field: &str) -> FieldSearch {
    for (start, _) in text.match_indices('{') {
        if let Some((Json::Object(fields), _)) = json_at(text, start) {
            match fields.into_iter().find(|(key, _)| key == field) {
                Some((_, Json::List(items))) => return FieldSearch::Found(items),
                Some(_) => return FieldSearch::NotList,
                None => {}
            }
        }
    }
    FieldSearch::Absent
}

/// The first JSON value in `text` that is a list, or an object whose single
/// key holds a list, as that list. The value must stand on its own: one
/// followed by a separator or a closing bracket is an element of a larger
/// value that did not decode (a cut-off answer), and reading a part of it
/// would pass a broken answer off as a complete one.
fn first_list(text: &str) -> Option<Vec<Json>> {
    text.match_indices(['[', '{'])
        .find_map(|(start, _)| {
            let (value, end) = json_at(text, start)?;
            let nested = matches!(
                text[end..].trim_start().chars().next(),
                Some(',' | ']' | '}' | ':')
            );
            (!nested).then_some(value)
        })
        .and_then(|value| match value {
            Json::List(items) => Some(items),
            Json::Object(mut fields) if fields.len() == 1 => match fields.pop() {
                Some((_, Json::List(items))) => Some(items),
                _ => None,
            },
            _ => None,
        })
}

fn bare_string_list(text: &str) -> Option<Vec<Json>> {
    let mut body = text.trim();
    if body.len() >= 6 && body.starts_with("```") && body.ends_with("```") {
        body = body[3..body.len() - 3].trim_start();
        body = body.strip_prefix("json").unwrap_or(body).trim();
    }
    match serde_json::from_str::<Json>(body).ok()? {
        Json::List(items) if items.iter().all(|i| matches!(i, Json::Scalar(Value::String(_)))) => {
            Some(items)
        }
        _ => None,
    }
}

fn scalar(value: &Json) -> Option<String> {
    match value {
        Json::Scalar(Value::String(s)) => Some(s.clone()),
        Json::Scalar(Value::Number(n)) => Some(n.to_string()),
        Json::Scalar(Value::Bool(b)) => Some(b.to_string()),
        _ => None,
    }
}

/// Repairs an answer cut off at the token limit: valid JSON stays as it is;
/// otherwise everything after the last comma is dropped (the half-written
/// element) and the brackets still open outside string literals are closed
/// in reverse order.
pub fn repair_truncated_json(text: &str) -> String {
    if serde_json::from_str::<Value>(text).is_ok() {
        return text.to_string();
    }
    let mut repaired = match text.rfind(',') {
        Some(comma) => text[..comma].to_string(),
        None => text.to_string(),
    };
    let mut open = Vec::new();
    let mut in_string = false;
    let mut escaped = false;
    for c in repaired.chars() {
        if in_string {
            if escaped {
                escaped = false;
            } else if c == '\\' {
                escaped = true;
            } else if c == '"' {
                in_string = false;
            }
            continue;
        }
        match c {
            '"' => in_string = true,
            '{' | '[' => open.push(c),
            '}' if open.last() == Some(&'{') => {
                open.pop();
            }
            ']' if open.last() == Some(&'[') => {
                open.pop();
            }
            _ => {}
        }
    }
    for c in open.iter().rev() {
        repaired.push(if *c == '{' { '}' } else { ']' });
    }
    repaired
}
