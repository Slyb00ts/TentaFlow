// ===== File: services/tentagraf/tests.rs - TentaGraf tests on a real project.db =====
//
// Every graph test runs against a migrated project.db in a temporary
// directory. The embedder returns hand-picked vectors for the texts a test
// cares about and a fresh basis vector (cosine 0 to everything else) for any
// other text; the chat model answers from a per-fragment script and counts
// its calls.

use std::collections::{BTreeSet, HashMap};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;

use async_trait::async_trait;
use rusqlite::params;

use super::normalize::*;
use super::openie::*;
use super::prompts::*;
use super::synonyms::{knn, EntityVectors, Query, SynonymSettings};
use super::*;
use crate::db::DbPool;

const DIM: usize = 512;
const FIRST_FREE_AXIS: usize = 300;

fn axis(i: usize) -> Vec<f32> {
    let mut v = vec![0.0; DIM];
    v[i] = 1.0;
    v
}

fn mix(parts: &[(usize, f32)]) -> Vec<f32> {
    let mut v = vec![0.0; DIM];
    for &(i, w) in parts {
        v[i] = w;
    }
    v
}

/// Vector at cosine `c` to `axis(0)`, using `other` for the remainder.
fn at_cosine(c: f32, other: usize) -> Vec<f32> {
    mix(&[(0, c), (other, (1.0 - c * c).sqrt())])
}

#[derive(Default)]
struct TestEmbedder {
    fixed: HashMap<String, Vec<f32>>,
    assigned: parking_lot::Mutex<HashMap<String, usize>>,
    calls: AtomicUsize,
    fail: AtomicBool,
    on_call: Option<Box<dyn Fn() + Send + Sync>>,
}

impl TestEmbedder {
    fn with(fixed: &[(&str, Vec<f32>)]) -> Self {
        TestEmbedder {
            fixed: fixed
                .iter()
                .map(|(t, v)| (t.to_string(), v.clone()))
                .collect(),
            ..Default::default()
        }
    }

    fn vector(&self, text: &str) -> Vec<f32> {
        if let Some(v) = self.fixed.get(text) {
            return v.clone();
        }
        let mut assigned = self.assigned.lock();
        let next = FIRST_FREE_AXIS + assigned.len();
        axis(*assigned.entry(text.to_string()).or_insert(next))
    }
}

#[async_trait]
impl TextEmbedder for TestEmbedder {
    async fn embed(&self, texts: &[String]) -> anyhow::Result<Vec<Vec<f32>>> {
        if let Some(hook) = &self.on_call {
            hook();
        }
        if self.fail.load(Ordering::SeqCst) {
            anyhow::bail!("embedding backend unavailable");
        }
        self.calls.fetch_add(1, Ordering::SeqCst);
        Ok(texts.iter().map(|t| self.vector(t)).collect())
    }
}

/// Scripted answer: the call fails for its fragment alone (a timeout).
const FAILED_CALL: &str = "<failed call>";
/// Scripted answer: the model backend is down.
const OUTAGE: &str = "<outage>";

/// Answers for one fragment, found by a marker word of its text. The n-th
/// call of a step returns the n-th answer (the last one repeats).
struct Script {
    marker: &'static str,
    ner: Vec<&'static str>,
    triples: Vec<&'static str>,
}

struct ScriptedModel {
    scripts: Vec<Script>,
    calls: AtomicUsize,
}

impl ScriptedModel {
    fn new(scripts: Vec<Script>) -> Self {
        ScriptedModel {
            scripts,
            calls: AtomicUsize::new(0),
        }
    }

    fn calls(&self) -> usize {
        self.calls.load(Ordering::SeqCst)
    }
}

#[async_trait]
impl ChatModel for ScriptedModel {
    async fn chat(&self, request: ChatRequest<'_>) -> anyhow::Result<ChatReply> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        let first_runtime = 1 + 2 * request.prompt.examples.len();
        let runtime: String = request.turns[first_runtime..]
            .iter()
            .map(|t| t.content.as_str())
            .collect();
        let script = self
            .scripts
            .iter()
            .find(|s| runtime.contains(s.marker))
            .ok_or_else(|| anyhow::anyhow!("no script for fragment"))?;
        let answers = match request.step {
            OpenIeStep::Ner => &script.ner,
            OpenIeStep::Triples => &script.triples,
        };
        let answer = answers[(request.attempt as usize).min(answers.len() - 1)];
        match answer {
            FAILED_CALL => {
                return Err(FragmentCallFailed("model call exceeded 600 s".into()).into());
            }
            OUTAGE => return Err(anyhow::anyhow!("backend.unavailable: rag-llm is down")),
            _ => {}
        }
        Ok(ChatReply {
            text: answer.to_string(),
            truncated: false,
        })
    }
}

fn extractor() -> Extractor {
    Extractor {
        ner: StepPrompt {
            system: NER_SYSTEM_PROMPT.into(),
            examples: vec![Example {
                user: ner_user_turn(EXAMPLE_FRAGMENT),
                assistant: NER_EXAMPLE_ANSWER.into(),
            }],
            model: "bielik-11b".into(),
            temperature: Some(0.0),
            max_tokens: Some(2048),
        },
        triples: StepPrompt {
            system: TRIPLES_SYSTEM_PROMPT.into(),
            examples: vec![Example {
                user: triples_user_turn(EXAMPLE_FRAGMENT, EXAMPLE_ENTITIES),
                assistant: TRIPLES_EXAMPLE_ANSWER.into(),
            }],
            model: "bielik-11b".into(),
            temperature: Some(0.0),
            max_tokens: Some(4096),
        },
    }
}

struct Store {
    _dir: tempfile::TempDir,
    path: std::path::PathBuf,
    pool: DbPool,
    key: String,
}

fn store() -> Store {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("proj");
    std::fs::create_dir_all(&path).expect("project dir");
    let (pool, version) =
        crate::project_studio::project_db::open_pool_at(&path).expect("project.db");
    assert_eq!(version, 8);
    pool.write()
        .expect("write")
        .execute(
            "INSERT INTO sources (source_id, kind, name, created_by) VALUES ('s', 'document', 'docs', 'u')",
            [],
        )
        .expect("source");
    Store {
        _dir: dir,
        path: path.join("project.db"),
        pool,
        key: uuid::Uuid::new_v4().to_string(),
    }
}

impl Store {
    fn add_file(&self, file_id: &str) {
        self.pool
            .write()
            .expect("write")
            .execute(
                "INSERT INTO source_files (file_id, source_id, path, status) VALUES (?1, 's', ?1, 'ready')",
                [file_id],
            )
            .expect("file");
    }

    fn count(&self, sql: &str) -> i64 {
        self.pool
            .read()
            .expect("read")
            .query_row(sql, [], |r| r.get(0))
            .expect("count")
    }

    fn norms(&self) -> BTreeSet<String> {
        let conn = self.pool.read().expect("read");
        let mut stmt = conn.prepare("SELECT norm FROM tg_entities").expect("stmt");
        let rows = stmt.query_map([], |r| r.get::<_, String>(0)).expect("rows");
        rows.map(|r| r.expect("row")).collect()
    }

    fn synonym_norms(&self) -> BTreeSet<(String, String)> {
        let conn = self.pool.read().expect("read");
        let mut stmt = conn
            .prepare(
                "SELECT a.norm, b.norm FROM tg_synonyms s JOIN tg_entities a ON a.entity_id = s.entity_a \
                 JOIN tg_entities b ON b.entity_id = s.entity_b",
            )
            .expect("stmt");
        let rows = stmt
            .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))
            .expect("rows");
        rows.map(|r| {
            let (a, b) = r.expect("row");
            if a < b {
                (a, b)
            } else {
                (b, a)
            }
        })
        .collect()
    }

    fn synonym_score(&self, a: &str, b: &str) -> Option<f64> {
        let (a, b) = (entity_id(a), entity_id(b));
        let (a, b) = if a < b { (a, b) } else { (b, a) };
        self.pool
            .read()
            .expect("read")
            .query_row(
                "SELECT score FROM tg_synonyms WHERE entity_a = ?1 AND entity_b = ?2",
                params![a, b],
                |r| r.get(0),
            )
            .ok()
    }

    async fn build(&self, doc: DocumentInput, embedder: &TestEmbedder) -> Result<BuildReport> {
        let gate = write_gate(&self.key).await;
        build_document(&self.pool, &gate, doc, embedder, &BuildSettings::default()).await
    }
}

/// Passages (dense `ref_id`s) a fact was extracted from, ascending.
fn fact_passage_ids(s: &Store, fact: &str) -> Vec<u64> {
    let conn = s.pool.read().expect("read");
    let mut stmt = conn
        .prepare("SELECT passage_id FROM tg_fact_passages WHERE fact_id = ?1 ORDER BY passage_id")
        .expect("stmt");
    let rows = stmt
        .query_map([fact], |r| r.get::<_, i64>(0))
        .expect("rows");
    rows.map(|r| ref_id_of(r.expect("row"))).collect()
}

fn identity() -> EmbeddingIdentity {
    EmbeddingIdentity {
        alias: "rag-embeddings".into(),
        target_model: "bge-m3".into(),
    }
}

fn triples(list: &[[&str; 3]]) -> Vec<[String; 3]> {
    list.iter()
        .map(|t| [t[0].to_string(), t[1].to_string(), t[2].to_string()])
        .collect()
}

fn fragment(
    ref_id: u64,
    index: i64,
    text: &str,
    entities: &[&str],
    t: &[[&str; 3]],
) -> FragmentInput {
    FragmentInput {
        chunk_index: index,
        ref_id,
        text: text.into(),
        embedding: axis(DIM - 1),
        openie: FragmentOpenIe::Extracted {
            extractor_id: "x".into(),
            extraction: Extraction {
                state: if entities.is_empty() {
                    OpenIeState::NoEntities
                } else {
                    OpenIeState::Ok
                },
                entities: entities.iter().map(|e| e.to_string()).collect(),
                triples: triples(t),
            },
        },
    }
}

fn document(doc_id: &str, fragments: Vec<FragmentInput>) -> DocumentInput {
    DocumentInput {
        doc_id: doc_id.into(),
        embedding: identity(),
        fragments,
    }
}

// ---------------------------------------------------------------- normalize

#[test]
fn normalization_folds_case_and_punctuation_but_keeps_polish_letters() {
    assert_eq!(normalize("Art. 27 ust. 1").as_deref(), Some("art 27 ust 1"));
    assert_eq!(
        entity_id(&normalize("Art. 27 ust. 1").unwrap()),
        entity_id(&normalize("art 27 ust 1").unwrap())
    );
    let composed = normalize("Kraków").unwrap();
    let decomposed = normalize("Krako\u{301}w").unwrap();
    assert_eq!(composed, "kraków");
    assert_eq!(entity_id(&composed), entity_id(&decomposed));
    assert_ne!(
        entity_id(&composed),
        entity_id(&normalize("Krakow").unwrap())
    );
    assert_eq!(
        normalize("ŁÓDŹ Śródmieście").as_deref(),
        Some("łódź śródmieście")
    );
    assert_eq!(normalize("PIT-37").as_deref(), Some("pit 37"));
    assert_eq!(normalize("120 000,00 zł").as_deref(), Some("120 000 00 zł"));
    assert_eq!(normalize("§ 5").as_deref(), Some("5"));
    assert_eq!(normalize("  - § ... "), None);
    assert_eq!(alnum_count("ab"), 2);
    assert_eq!(alnum_count("żółw"), 4);
}

#[test]
fn ids_separate_elements_and_keys_round_trip() {
    assert_ne!(fact_id("a b", "c", "d"), fact_id("a", "b c", "d"));
    assert_eq!(fact_id("a", "b", "c"), fact_id("a", "b", "c"));
    assert!(entity_id("x").starts_with('e') && entity_id("x").len() == 33);
    assert_eq!(
        fact_text("norda", "ma siedzibę w", "gdynia"),
        "norda ma siedzibę w gdynia"
    );
    for ref_id in [0u64, 42, u64::MAX, 1 << 63] {
        assert_eq!(ref_id_of(passage_key(ref_id)), ref_id);
    }
}

#[test]
fn listed_form_maps_inflected_ends_only_when_unambiguous() {
    let listed: std::collections::HashSet<String> = ["renta socjalna", "art 30c", "umowa najmu"]
        .iter()
        .map(|s| s.to_string())
        .collect();
    assert_eq!(
        listed_form("rentę socjalną", &listed).as_deref(),
        Some("renta socjalna")
    );
    assert_eq!(
        listed_form("renta socjalna", &listed),
        None,
        "already listed"
    );
    assert_eq!(
        listed_form("art 30ca", &listed),
        None,
        "digits must be identical"
    );
    assert_eq!(
        listed_form("umowy najmu", &listed).as_deref(),
        Some("umowa najmu")
    );
    let ambiguous: std::collections::HashSet<String> = ["umowa najmu", "umowie najmu"]
        .iter()
        .map(|s| s.to_string())
        .collect();
    assert_eq!(
        listed_form("umowę najmu", &ambiguous),
        None,
        "two candidates"
    );
}

// ------------------------------------------------------------------- parser

#[test]
fn ner_parser_reads_objects_lists_and_fences() {
    assert_eq!(
        parse_ner(
            "Oto encje: {\"named_entities\": [\"Norda\", \"Gdynia\"]} gotowe",
            false
        ),
        Some(vec!["Norda".to_string(), "Gdynia".to_string()])
    );
    assert_eq!(
        parse_ner("[\"Łódź\", \"Łódź\", \"PIT-37\"]", false),
        Some(vec!["Łódź".to_string(), "PIT-37".to_string()])
    );
    assert_eq!(
        parse_ner("```json\n[\"Kraków\"]\n```", false),
        Some(vec!["Kraków".to_string()])
    );
    assert_eq!(
        parse_ner("{\"wynik\": {\"named_entities\": [2024, \"ZUS\"]}}", false),
        Some(vec!["2024".to_string(), "ZUS".to_string()])
    );
    assert_eq!(parse_ner("{\"named_entities\": \"ZUS\"}", false), None);
    assert_eq!(parse_ner("Nie znalazłem żadnych encji.", false), None);
    assert_eq!(parse_ner("{\"named_entities\": []}", false), Some(vec![]));
}

#[test]
fn triple_parser_drops_malformed_triples_and_casts_scalars() {
    let parsed = parse_triples(
        "Odpowiedź:\n```json\n{\"triples\": [[\"Norda\", \"ma siedzibę w\", \"Gdynia\"], \
         [\"tylko\", \"dwa\"], [\"a\", \"b\", \"c\", \"d\"], [\"Ryczałt\", \"wynosi\", 150], \
         [\"Norda\", \"ma siedzibę w\", \"Gdynia\"], [\"x\", null, \"y\"], \"zdanie\"]}\n```",
        false,
    )
    .expect("readable");
    assert_eq!(
        parsed,
        triples(&[
            ["Norda", "ma siedzibę w", "Gdynia"],
            ["Ryczałt", "wynosi", "150"]
        ])
    );
    assert_eq!(
        parse_triples("[[\"a\",\"b\",\"c\"]]", false),
        Some(triples(&[["a", "b", "c"]])),
        "a bare list of triples is read as the list"
    );
    assert_eq!(parse_triples("{\"triples\": [[\"a\", \"b\"", false), None);
}

/// The shapes a small model (Gemma e4b) answered with instead of a list of
/// three-element lists, read by their structure alone: no key name of any
/// language decides.
#[test]
fn triple_parser_reads_the_shapes_small_models_answer_with() {
    let forest = || triples(&[["Las", "podlega", "podatkowi leśnemu"]]);
    // One flat triple, under the field and as the whole answer.
    assert_eq!(
        parse_filtered_facts("{\"fact\": [\"Las\", \"podlega\", \"podatkowi leśnemu\"]}", false),
        Some(forest())
    );
    assert_eq!(
        parse_triples("```json\n[\"Las\", \"podlega\", \"podatkowi leśnemu\"]\n```", false),
        Some(forest())
    );
    // A one-key object wrapping the list, under a key other than the field.
    assert_eq!(
        parse_filtered_facts("{\"facts\": [[\"Las\", \"podlega\", \"podatkowi leśnemu\"]]}", false),
        Some(forest())
    );
    assert_eq!(
        parse_triples("Wynik: {\"wynik\": [[\"Las\", \"podlega\", 1]]}", false),
        Some(triples(&[["Las", "podlega", "1"]]))
    );
    // Objects of three string fields, read in the order written: here that
    // order is not the alphabetical one, so a map that sorts its keys would
    // put the object first.
    let objects = "{\"fact\": [{\"podmiot\": \"Las\", \"relacja\": \"podlega\", \"obiekt\": \"podatkowi leśnemu\"}, \
                   {\"subject\": \"Darowizna\", \"relation\": \"jest\", \"object\": \"zwolniona\"}, \
                   {\"a\": \"tylko\", \"b\": \"dwa\"}, \
                   {\"a\": \"x\", \"b\": \"y\", \"c\": \"z\", \"d\": \"w\"}, \
                   {\"a\": \"x\", \"b\": [\"y\"], \"c\": \"z\"}]}";
    assert_eq!(
        parse_filtered_facts(objects, false),
        Some(triples(&[
            ["Las", "podlega", "podatkowi leśnemu"],
            ["Darowizna", "jest", "zwolniona"]
        ]))
    );
    assert_eq!(
        parse_triples("{\"lista\": [{\"x\": \"Las\", \"y\": \"podlega\", \"z\": \"podatkowi leśnemu\"}]}", false),
        Some(forest())
    );
    // Still unreadable: broken JSON, a list holding no triple at all, an
    // object with several keys and no field, and an element of a cut-off
    // answer that happens to decode on its own.
    assert_eq!(parse_filtered_facts("{\"fact\": [[\"Las\", \"podlega\"", false), None);
    assert_eq!(parse_filtered_facts("[\"Brak faktów\"]", false), None);
    assert_eq!(parse_filtered_facts("{\"a\": [], \"b\": []}", false), None);
    assert_eq!(
        parse_triples("{\"wynik\": [[\"Las\", \"podlega\", \"podatkowi\"], [\"Las\", \"jest", false),
        None
    );
    // An empty list under the field still means "no facts".
    assert_eq!(parse_filtered_facts("{\"fact\": []}", false), Some(vec![]));
}

#[test]
fn truncated_answers_are_repaired_before_parsing() {
    let cut = "{\"triples\": [[\"Norda\", \"zatrudnia\", \"Anna Kowalska\"], [\"Anna Kowalska\", \"kieruje\", \"Kontr";
    assert_eq!(parse_triples(cut, false), None);
    assert_eq!(
        parse_triples(cut, true),
        Some(triples(&[["Norda", "zatrudnia", "Anna Kowalska"]]))
    );
    let cut_ner = "{\"named_entities\": [\"Norda\", \"Gdynia\", \"Ann";
    assert_eq!(
        parse_ner(cut_ner, true),
        Some(vec!["Norda".to_string(), "Gdynia".to_string()])
    );
    assert_eq!(repair_truncated_json("{\"a\": [1, 2]}"), "{\"a\": [1, 2]}");
    assert_eq!(
        repair_truncated_json("{\"a\": [\"x, [y\", \"z"),
        "{\"a\": [\"x, [y\"]}",
        "brackets inside strings are not counted"
    );
}

#[test]
fn prompt_frames_match_the_example_layout() {
    let example = extractor();
    assert_eq!(
        example.triples.examples[0].user,
        triples_user_turn(EXAMPLE_FRAGMENT, EXAMPLE_ENTITIES)
    );
    assert!(example.triples.examples[0].user.ends_with(
        "{\"named_entities\": [\"Regulamin pracy spółki Norda\", \"§ 5 Regulaminu pracy spółki Norda\", \"Norda\", \"Gdynia\", \"Anna Kowalska\", \"1 marca 2024 r.\", \"Kontroling\", \"Atlas\", \"150 zł\"]}"
    ));
    assert_eq!(
        parse_ner(NER_EXAMPLE_ANSWER, false).expect("example parses"),
        EXAMPLE_ENTITIES
            .iter()
            .map(|s| s.to_string())
            .collect::<Vec<_>>()
    );
    assert_eq!(
        parse_triples(TRIPLES_EXAMPLE_ANSWER, false)
            .expect("parses")
            .len(),
        8
    );
    let turns = example.ner.turns(ner_user_turn("tekst"));
    let roles: Vec<ChatRole> = turns.iter().map(|t| t.role).collect();
    assert_eq!(
        roles,
        [
            ChatRole::System,
            ChatRole::User,
            ChatRole::Assistant,
            ChatRole::User
        ]
    );
    assert_eq!(turns[3].content, "<<<FRAGMENT>>>\ntekst\n<<<FRAGMENT>>>");
    for text in [
        NER_SYSTEM_PROMPT,
        TRIPLES_SYSTEM_PROMPT,
        REPAIR_PROMPT,
        EXAMPLE_FRAGMENT,
    ] {
        assert!(!text.contains('\u{2014}'));
    }
}

#[test]
fn extractor_identity_follows_prompt_model_and_parameters() {
    let base = extractor();
    let id = base.id();
    assert_eq!(id, extractor().id(), "deterministic");
    let mut prompt = extractor();
    prompt.triples.system.push_str("\n- Nowa reguła.");
    let mut model = extractor();
    model.ner.model = "gemma-3-12b".into();
    let mut temperature = extractor();
    temperature.triples.temperature = Some(0.2);
    let mut example = extractor();
    example.ner.examples.clear();
    for changed in [prompt, model, temperature, example] {
        assert_ne!(changed.id(), id);
    }
}

// ------------------------------------------------------------------- OpenIE

#[tokio::test]
async fn recited_example_entities_are_dropped_unless_the_fragment_names_them() {
    let s = store();
    s.add_file("doc");
    let model = ScriptedModel::new(vec![
        Script {
            marker: "Kowalscy",
            ner: vec!["{\"named_entities\": [\"Norda\", \"Gdynia\", \"Kowalscy\"]}"],
            triples: vec![
                "{\"triples\": [[\"Norda\", \"ma siedzibę w\", \"Gdynia\"], [\"Kowalscy\", \"mieszkają w\", \"Sopot\"]]}",
            ],
        },
        Script {
            marker: "Nordy",
            ner: vec!["{\"named_entities\": [\"Norda\", \"Gdynia\"]}"],
            triples: vec!["{\"triples\": [[\"Norda\", \"ma siedzibę w\", \"Gdynia\"]]}"],
        },
    ]);
    let fragments = vec![
        "Kowalscy mieszkają w Sopocie od lat.".to_string(),
        "Zarząd spółki Nordy działa w Gdyni.".to_string(),
    ];
    let outcome = extract(
        &s.pool,
        &model,
        &extractor(),
        "doc",
        &fragments,
        &OpenIeSettings::default(),
    )
    .await
    .expect("extract");
    assert_eq!(outcome.fragments[0].entities, vec!["Kowalscy".to_string()]);
    assert_eq!(
        outcome.fragments[0].triples,
        triples(&[["Kowalscy", "mieszkają w", "Sopot"]])
    );
    assert_eq!(
        outcome.fragments[1].triples,
        triples(&[["Norda", "ma siedzibę w", "Gdynia"]]),
        "inflected 'Nordy' / 'Gdyni' in the fragment keep the entities"
    );
    assert_eq!(outcome.llm_calls, 4);
}

#[tokio::test]
async fn cache_hits_on_identical_text_and_misses_on_changed_text_or_extractor() {
    let s = store();
    s.add_file("doc");
    let model = ScriptedModel::new(vec![
        Script {
            marker: "alfa",
            ner: vec!["{\"named_entities\": [\"Alfa\"]}"],
            triples: vec!["{\"triples\": [[\"Alfa\", \"współpracuje z\", \"Beta\"]]}"],
        },
        Script {
            marker: "gamma",
            ner: vec!["{\"named_entities\": [\"Gamma\"]}"],
            triples: vec!["{\"triples\": [[\"Gamma\", \"dostarcza\", \"Delta\"]]}"],
        },
        Script {
            marker: "epsilon",
            ner: vec!["{\"named_entities\": [\"Epsilon\"]}"],
            triples: vec!["{\"triples\": [[\"Epsilon\", \"zastępuje\", \"Gamma\"]]}"],
        },
    ]);
    let settings = OpenIeSettings::default();
    let mut texts = vec![
        "Spółka alfa współpracuje z Betą.".to_string(),
        "Firma gamma dostarcza Deltę.".to_string(),
        "Spółka alfa współpracuje z Betą.".to_string(),
    ];
    let first = extract(&s.pool, &model, &extractor(), "doc", &texts, &settings)
        .await
        .expect("first");
    // The third fragment repeats the first; with concurrency 2 both may run
    // before either is cached, so only the totals are asserted.
    assert!(first.llm_calls == 4 || first.llm_calls == 6);
    let calls_after_first = model.calls();

    let again = extract(&s.pool, &model, &extractor(), "doc", &texts, &settings)
        .await
        .expect("again");
    assert_eq!(
        model.calls(),
        calls_after_first,
        "unchanged text: no model call"
    );
    assert_eq!(again.cache_hits, 3);
    assert_eq!(again.fragments, first.fragments);

    texts[1] = "Firma epsilon zastępuje Gammę.".to_string();
    let changed = extract(&s.pool, &model, &extractor(), "doc", &texts, &settings)
        .await
        .expect("changed");
    assert_eq!(
        model.calls() - calls_after_first,
        2,
        "one fragment: NER + triples"
    );
    assert_eq!(changed.llm_calls, 2);
    assert_eq!(changed.cache_hits, 2);

    let mut other = extractor();
    other.ner.system.push_str("\n- Dodatkowa reguła.");
    let before = model.calls();
    let fresh = extract(
        &s.pool,
        &model,
        &other,
        "doc",
        &texts,
        &OpenIeSettings {
            concurrency: 1,
            ..settings
        },
    )
    .await
    .expect("other extractor");
    assert_eq!(
        fresh.cache_hits, 1,
        "only the repeated fragment hits (cached a moment earlier)"
    );
    assert_eq!(model.calls() - before, 4);
}

/// A call that times out or fails on its own costs its fragment, like an
/// unreadable answer (no repair call, nothing cached, counted against the
/// limit), while the rest of the document is extracted. An outage still fails
/// the extraction so the ingest can wait for the backend.
#[tokio::test]
async fn a_failed_call_makes_its_fragment_unreadable_and_an_outage_fails_the_document() {
    let s = store();
    s.add_file("doc");
    let scripts = |looping: &'static str| {
        vec![
            Script {
                marker: "petla",
                ner: vec!["{\"named_entities\": [\"Omega\"]}"],
                triples: vec![looping],
            },
            Script {
                marker: "zwykly",
                ner: vec!["{\"named_entities\": [\"Sigma\"]}"],
                triples: vec!["{\"triples\": [[\"Sigma\", \"zna\", \"Tau\"]]}"],
            },
        ]
    };
    let texts: Vec<String> = [
        "petla Omega",
        "zwykly Sigma zna Tau",
        "zwykly Sigma zna Tau drugi",
        "zwykly Sigma zna Tau trzeci",
        "zwykly Sigma zna Tau czwarty",
        "zwykly Sigma zna Tau piaty",
    ]
    .iter()
    .map(|s| s.to_string())
    .collect();

    let model = ScriptedModel::new(scripts(FAILED_CALL));
    let outcome = extract(
        &s.pool,
        &model,
        &extractor(),
        "doc",
        &texts,
        &OpenIeSettings::default(),
    )
    .await
    .expect("one failed call of six is within the 0.2 limit");
    assert_eq!(outcome.unreadable, 1);
    assert_eq!(outcome.fragments[0].state, OpenIeState::Unreadable);
    assert_eq!(outcome.fragments[0].entities, vec!["Omega".to_string()]);
    assert!(outcome.fragments[0].triples.is_empty());
    assert!(outcome.fragments[1..]
        .iter()
        .all(|f| f.state == OpenIeState::Ok));
    // petla: entities + the failed triple call, no repair; zwykly 5 x 2.
    assert_eq!(outcome.llm_calls, 12);
    assert_eq!(s.count("SELECT COUNT(*) FROM tg_openie_cache"), 5);
    assert_eq!(
        s.count("SELECT COUNT(*) FROM tg_openie_cache WHERE state = 'unreadable'"),
        0,
        "a failed call is not a property of the text"
    );

    // Failed calls count against the limit like unreadable answers.
    let strict = OpenIeSettings {
        unreadable_limit: 0.1,
        ..OpenIeSettings::default()
    };
    let err = extract(&s.pool, &model, &extractor(), "doc", &texts, &strict)
        .await
        .expect_err("one of six is above 0.1");
    assert!(matches!(
        err,
        TentaGrafError::Unreadable {
            unreadable: 1,
            total: 6
        }
    ));

    let down = ScriptedModel::new(scripts(OUTAGE));
    let err = extract(
        &s.pool,
        &down,
        &extractor(),
        "doc",
        &texts,
        &OpenIeSettings::default(),
    )
    .await
    .expect_err("an outage is not one fragment's failure");
    assert!(matches!(&err, TentaGrafError::Model(_)));
    assert!(crate::error::is_backend_unavailable_text(&err.to_string()));
}

#[test]
fn only_a_call_that_failed_on_its_own_is_the_fragments_failure() {
    use crate::error::CoreError;
    let is_fragments = |error: anyhow::Error, run_stopped: bool| {
        fragment_call_error(error, run_stopped)
            .downcast_ref::<FragmentCallFailed>()
            .is_some()
    };
    // The allowlist: the call's own timeout and a backend that refused or
    // failed exactly this request, typed or flattened into a flow error.
    let own_timeout = crate::flow_engine::node_adapters::model_call::call_timeout_error(
        "tentagraf_openie",
        std::time::Duration::from_secs(600),
        &crate::inference::call_turn::CallTurn::new(),
    );
    assert!(is_fragments(own_timeout, false));
    let refused = CoreError::BackendError {
        backend_url: "http://10.0.0.1:8000/v1".into(),
        message: "HTTP 400: prompt is too long".into(),
        source: None,
    };
    assert!(is_fragments(
        anyhow::anyhow!("dispatch failed for http target (1 attempts): {refused}"),
        false
    ));
    let timed_out = CoreError::Timeout {
        backend_url: "http://10.0.0.1:8000/v1".into(),
        timeout_ms: 600_000,
    };
    assert!(is_fragments(timed_out.into(), false));

    // Waitable outages: the ingest waits for them and retries.
    let waitable: Vec<anyhow::Error> = vec![
        CoreError::Overloaded {
            reason: "concurrency_queue_full".into(),
            retry_after_ms: 1_000,
        }
        .into(),
        CoreError::QueueFull {
            model_name: "rag-llm".into(),
        }
        .into(),
        CoreError::AllBackendsUnavailable {
            model_name: "rag-llm".into(),
        }
        .into(),
        CoreError::RateLimitExceeded {
            message: "token quota spent".into(),
        }
        .into(),
        anyhow::anyhow!("dispatch failed: backend.unavailable: rag-llm has no running service"),
    ];
    for outage in waitable {
        let text = format!("{outage:#}");
        assert!(crate::error::is_backend_unavailable_text(&text), "{text}");
        assert!(!is_fragments(outage, false), "{text}");
    }

    // A call the engine never started (it waited behind another generation)
    // is a busy backend, not the fragment's failure.
    let queued = crate::inference::call_turn::CallTurn::new();
    queued.mark_queued();
    let waited = crate::flow_engine::node_adapters::model_call::call_timeout_error(
        "tentagraf_openie",
        std::time::Duration::from_secs(600),
        &queued,
    );
    assert!(crate::error::is_backend_unavailable_text(&format!("{waited:#}")));
    assert!(!is_fragments(waited, false));

    // Not on the allowlist: the real cause fails the run.
    let missing = CoreError::ModelNotFound {
        model_name: "rag-llm".into(),
    };
    assert!(!is_fragments(missing.into(), false));
    assert!(!is_fragments(
        anyhow::anyhow!("Swift MLX: the model is not loaded in the MLX bridge"),
        false
    ));
    assert!(!is_fragments(anyhow::anyhow!("HTTP 500 from backend"), false));

    let stopped = anyhow::anyhow!("model.timeout: tentagraf_openie: model call exceeded 600 s");
    assert!(
        !is_fragments(stopped, true),
        "a stopped run fails the block, not one fragment"
    );
}

#[tokio::test]
async fn unreadable_answers_get_one_repair_and_count_against_the_limit() {
    let s = store();
    s.add_file("doc");
    let scripts = |broken: &'static str| {
        vec![
            Script {
                marker: "naprawa",
                ner: vec!["Encje to Alfa i Beta.", "{\"named_entities\": [\"Alfa\"]}"],
                triples: vec!["{\"triples\": [[\"Alfa\", \"zna\", \"Beta\"]]}"],
            },
            Script {
                marker: broken,
                ner: vec!["{\"named_entities\": [\"Omega\"]}"],
                triples: vec!["Nie potrafię.", "Nadal nie potrafię."],
            },
            Script {
                marker: "pusty",
                ner: vec!["{\"named_entities\": []}"],
                triples: vec!["{\"triples\": []}"],
            },
            Script {
                marker: "zwykly",
                ner: vec!["{\"named_entities\": [\"Sigma\"]}"],
                triples: vec!["{\"triples\": [[\"Sigma\", \"zna\", \"Tau\"]]}"],
            },
        ]
    };
    let texts: Vec<String> = [
        "naprawa Alfa zna Betę",
        "zepsuty Omega",
        "pusty tekst",
        "zwykly Sigma zna Tau",
        "zwykly Sigma zna Tau raz jeszcze",
    ]
    .iter()
    .map(|s| s.to_string())
    .collect();
    let model = ScriptedModel::new(scripts("zepsuty"));
    let outcome = extract(
        &s.pool,
        &model,
        &extractor(),
        "doc",
        &texts,
        &OpenIeSettings::default(),
    )
    .await
    .expect("one of five is within the 0.2 limit");
    assert_eq!(outcome.unreadable, 1);
    assert_eq!(outcome.fragments[0].state, OpenIeState::Ok, "repaired");
    assert_eq!(outcome.fragments[1].state, OpenIeState::Unreadable);
    assert_eq!(outcome.fragments[1].entities, vec!["Omega".to_string()]);
    assert_eq!(outcome.fragments[2].state, OpenIeState::NoEntities);
    // naprawa 3, zepsuty 3, pusty 1 (no triple call), zwykly 2 + 2.
    assert_eq!(outcome.llm_calls, 11);
    // An unreadable answer is the model failing on one call, not a property
    // of the text: it is not cached, and the same document asks again.
    assert_eq!(
        s.count("SELECT COUNT(*) FROM tg_openie_cache WHERE state = 'unreadable'"),
        0
    );
    assert_eq!(s.count("SELECT COUNT(*) FROM tg_openie_cache"), 4);
    let before_retry = model.calls();
    let retry = extract(
        &s.pool,
        &model,
        &extractor(),
        "doc",
        &texts,
        &OpenIeSettings::default(),
    )
    .await
    .expect("retry");
    assert_eq!(retry.cache_hits, 4, "the readable fragments come from the cache");
    assert_eq!(
        model.calls() - before_retry,
        3,
        "the unreadable fragment goes to the model again: entities, triples, repair"
    );
    assert_eq!(retry.unreadable, 1);

    // A row stored as unreadable is a miss as well.
    let broken_sha = text_sha256("zepsuty Omega");
    write_cache(
        &s.pool.write().unwrap(),
        "doc",
        &broken_sha,
        &retry.extractor_id,
        &Extraction {
            state: OpenIeState::Unreadable,
            entities: vec!["Omega".into()],
            triples: vec![],
        },
    )
    .unwrap();
    assert_eq!(
        read_cache(&s.pool.read().unwrap(), &broken_sha, &retry.extractor_id).unwrap(),
        None
    );

    let fragments = texts
        .iter()
        .zip(&outcome.fragments)
        .enumerate()
        .map(|(i, (text, extraction))| FragmentInput {
            chunk_index: i as i64,
            ref_id: 100 + i as u64,
            text: text.clone(),
            embedding: axis(DIM - 1),
            openie: FragmentOpenIe::Extracted {
                extractor_id: outcome.extractor_id.clone(),
                extraction: extraction.clone(),
            },
        })
        .collect();
    let report = s
        .build(document("doc", fragments), &TestEmbedder::default())
        .await
        .expect("build");
    assert_eq!(report.unreadable, 1);
    assert_eq!(
        s.count("SELECT unreadable FROM tg_documents WHERE doc_id = 'doc'"),
        1
    );
    assert_eq!(
        s.count("SELECT COUNT(*) FROM tg_passages WHERE openie_state = 'unreadable'"),
        1
    );
    assert_eq!(
        s.count("SELECT COUNT(*) FROM tg_passages WHERE openie_state = 'no_entities'"),
        1
    );

    let two_broken = vec![
        "drugi zepsuty Omega".to_string(),
        "trzeci zepsuty Omega".to_string(),
        "zwykly Sigma zna Tau".to_string(),
        "pusty tekst".to_string(),
        "naprawa Alfa zna Betę".to_string(),
    ];
    let err = extract(
        &s.pool,
        &ScriptedModel::new(scripts("zepsuty")),
        &extractor(),
        "doc",
        &two_broken,
        &OpenIeSettings::default(),
    )
    .await
    .expect_err("two of five exceed the limit");
    assert!(matches!(
        err,
        TentaGrafError::Unreadable {
            unreadable: 2,
            total: 5
        }
    ));
}

// -------------------------------------------------------------- graph build

#[tokio::test]
async fn build_writes_exact_entities_facts_links_and_weights() {
    let s = store();
    s.add_file("doc");
    let doc = document(
        "doc",
        vec![
            fragment(
                1,
                0,
                "Alfa zna Betę i ją wspiera.",
                &["Alfa", "Beta", "Kappa"],
                &[["Alfa", "zna", "Beta"], ["Alfa", "wspiera", "Beta"]],
            ),
            fragment(
                2,
                1,
                "ALFA zna Betę. Gamma jest Gammą.",
                &["Alfa", "Beta", "Gamma"],
                &[
                    ["ALFA", "zna", "Beta"],
                    ["alfa", "Zna", "beta"],
                    ["Gamma", "jest", "Gamma"],
                ],
            ),
            fragment(3, 2, "Tabela liczb: 1 2 3.", &["Delta"], &[]),
        ],
    );
    let report = s.build(doc, &TestEmbedder::default()).await.expect("build");
    assert_eq!(report.passages, 3);
    assert_eq!(report.entities_added, 3);
    assert_eq!(report.facts_added, 3);

    assert_eq!(
        s.norms(),
        ["alfa", "beta", "gamma"]
            .iter()
            .map(|s| s.to_string())
            .collect(),
        "only triple ends are entities, not the bare NER list"
    );
    let display: String = s
        .pool
        .read()
        .unwrap()
        .query_row(
            "SELECT display_name FROM tg_entities WHERE norm = 'alfa'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(display, "Alfa", "NER spelling wins for display");
    assert_eq!(s.count("SELECT COUNT(*) FROM tg_fact_passages"), 4);
    assert_eq!(s.count("SELECT COUNT(*) FROM tg_passage_entities"), 5);
    assert_eq!(
        s.count("SELECT COUNT(*) FROM tg_passages WHERE openie_state = 'no_entities' AND passage_id = 3"),
        1
    );

    let conn = s.pool.read().unwrap();
    let weights = entity_pair_weights(&conn).expect("weights");
    assert_eq!(weights.len(), 1, "the self-fact gives no edge");
    let edge = &weights[0];
    let (a, b) = (entity_id("alfa"), entity_id("beta"));
    assert_eq!(
        (edge.a.as_str(), edge.b.as_str()),
        if a < b {
            (a.as_str(), b.as_str())
        } else {
            (b.as_str(), a.as_str())
        }
    );
    assert_eq!(
        edge.fact_count, 3,
        "two predicates in one fragment + one in another"
    );
    assert_eq!(edge.weight, 3.0);
    assert_eq!(edge.synonym, None);

    drop(conn);
    let passages_of = |entity: &str| {
        s.count(&format!(
            "SELECT COUNT(*) FROM tg_passage_entities WHERE entity_id = '{}'",
            entity_id(entity)
        ))
    };
    assert_eq!(passages_of("alfa"), 2);
    assert_eq!(passages_of("gamma"), 1);
    assert_eq!(passages_of("kappa"), 0);
    assert_eq!(
        fact_passage_ids(&s, &fact_id("alfa", "zna", "beta")),
        vec![1, 2]
    );
    assert_eq!(
        s.count("SELECT COUNT(*) FROM tg_facts WHERE text = 'gamma jest gamma'"),
        1
    );
    let conn = s.pool.read().unwrap();
    let facts = fact_rows(&conn).expect("facts");
    let self_fact = facts
        .iter()
        .find(|f| f.subject_id == f.object_id)
        .expect("the s == o fact exists");
    assert_eq!(self_fact.subject_name, "Gamma", "the listed spelling");
    assert!(facts.iter().all(|f| f.embedding.len() == DIM));
    let passages = passage_rows(&conn).expect("passages");
    assert_eq!(
        passages.iter().map(|p| p.ref_id).collect::<Vec<_>>(),
        vec![1, 2, 3]
    );
    assert!((passages[0].embedding.iter().map(|x| x * x).sum::<f32>() - 1.0).abs() < 1e-5);
    assert_eq!(passage_entity_links(&conn).expect("links").len(), 5);
    let meta = index_meta(&conn).expect("meta");
    assert_eq!(meta.embedding_target_model, "bge-m3");
    assert_eq!(meta.embedding_dim, Some(DIM));
    assert_eq!(meta.graph_version, report.graph_version);
    assert_eq!(
        meta.normalization, NORMALIZATION,
        "schema seed and Rust agree"
    );
    assert_eq!(meta.fact_text_format, FACT_TEXT_FORMAT);
    assert_eq!(meta.schema_version, 1);
}

#[tokio::test]
async fn inflected_triple_ends_join_the_listed_entity() {
    let s = store();
    s.add_file("doc");
    s.build(
        document(
            "doc",
            vec![fragment(
                1,
                0,
                "Zakład określa rentę socjalną.",
                &["Zakład Ubezpieczeń Społecznych", "renta socjalna"],
                &[[
                    "Zakład Ubezpieczeń Społecznych",
                    "określa",
                    "rentę socjalną",
                ]],
            )],
        ),
        &TestEmbedder::default(),
    )
    .await
    .expect("build");
    assert_eq!(
        s.norms(),
        ["renta socjalna", "zakład ubezpieczeń społecznych"]
            .iter()
            .map(|s| s.to_string())
            .collect()
    );
}

// ----------------------------------------------------------------- synonyms

#[tokio::test]
async fn synonyms_follow_the_threshold() {
    let s = store();
    s.add_file("d1");
    s.add_file("d2");
    let embedder = TestEmbedder::with(&[
        ("wzorzec", axis(0)),
        ("bliski", at_cosine(0.85, 1)),
        ("daleki", at_cosine(0.79, 2)),
    ]);
    s.build(
        document(
            "d1",
            vec![fragment(
                1,
                0,
                "t",
                &["Wzorzec"],
                &[["Wzorzec", "ma", "Coś"]],
            )],
        ),
        &embedder,
    )
    .await
    .expect("d1");
    let report = s
        .build(
            document(
                "d2",
                vec![fragment(
                    2,
                    0,
                    "t2",
                    &["Bliski"],
                    &[["Bliski", "zna", "Daleki"]],
                )],
            ),
            &embedder,
        )
        .await
        .expect("d2");
    let score = s.synonym_score("bliski", "wzorzec").expect("0.85 >= 0.8");
    assert!((score - 0.85).abs() < 1e-4, "{score}");
    assert_eq!(s.synonym_score("daleki", "wzorzec"), None, "0.79 < 0.8");
    assert_eq!(s.synonym_norms().len(), 1);
    assert_eq!(report.synonym_pairs, 1);
    let conn = s.pool.read().unwrap();
    let weights = entity_pair_weights(&conn).unwrap();
    let synonym_edge = weights.iter().find(|w| w.synonym.is_some()).expect("edge");
    assert_eq!(synonym_edge.fact_count, 0);
    assert!((synonym_edge.weight - 0.85).abs() < 1e-4);
}

#[tokio::test]
async fn a_query_entity_gets_at_most_100_neighbours_and_new_entities_only_ask() {
    let s = store();
    s.add_file("d1");
    s.add_file("d2");
    let names: Vec<String> = (0..120).map(|i| format!("element {i:03}")).collect();
    let mut fixed: Vec<(&str, Vec<f32>)> = names
        .iter()
        .enumerate()
        .map(|(i, n)| (n.as_str(), mix(&[(0, 1.0), (i + 1, 0.3)])))
        .collect();
    fixed.push(("centrum", axis(0)));
    let embedder = TestEmbedder::with(&fixed);
    let triples_d1: Vec<[String; 3]> = names
        .iter()
        .map(|n| ["Hub".to_string(), "obejmuje".to_string(), n.clone()])
        .collect();
    let d1 = DocumentInput {
        doc_id: "d1".into(),
        embedding: identity(),
        fragments: vec![FragmentInput {
            chunk_index: 0,
            ref_id: 1,
            text: "hub".into(),
            embedding: axis(DIM - 1),
            openie: FragmentOpenIe::Extracted {
                extractor_id: "x".into(),
                extraction: Extraction {
                    state: OpenIeState::Ok,
                    entities: vec!["Hub".into()],
                    triples: triples_d1,
                },
            },
        }],
    };
    let first = s.build(d1, &embedder).await.expect("d1");
    assert_eq!(first.entities_added, 121);
    assert_eq!(first.knn_comparisons, 121 * 121);

    let second = s
        .build(
            document(
                "d2",
                vec![fragment(
                    2,
                    0,
                    "c",
                    &["Centrum"],
                    &[["Centrum", "łączy", "Hub"]],
                )],
            ),
            &embedder,
        )
        .await
        .expect("d2");
    assert_eq!(second.entities_added, 1);
    assert_eq!(
        second.knn_comparisons, 122,
        "one new entity against all 122, not 122 x 122"
    );
    let centrum = entity_id("centrum");
    let incident = s
        .pool
        .read()
        .unwrap()
        .query_row(
            "SELECT COUNT(*) FROM tg_synonyms WHERE entity_a = ?1 OR entity_b = ?1",
            [&centrum],
            |r| r.get::<_, i64>(0),
        )
        .unwrap();
    assert_eq!(incident, 100);
}

#[tokio::test]
async fn short_entities_are_neighbours_but_never_queries() {
    let s = store();
    for f in ["d1", "d2", "d3"] {
        s.add_file(f);
    }
    let embedder = TestEmbedder::with(&[("abc", axis(0)), ("ab", axis(0)), ("abd", axis(0))]);
    s.build(
        document(
            "d1",
            vec![fragment(1, 0, "t", &[], &[["ABC", "ma", "Coś"]])],
        ),
        &embedder,
    )
    .await
    .unwrap();
    s.build(
        document("d2", vec![fragment(2, 0, "t", &[], &[["AB", "ma", "Coś"]])]),
        &embedder,
    )
    .await
    .unwrap();
    assert!(
        s.synonym_norms().is_empty(),
        "'ab' has two alphanumerics: it asks nothing"
    );
    s.build(
        document(
            "d3",
            vec![fragment(3, 0, "t", &[], &[["ABD", "ma", "Coś"]])],
        ),
        &embedder,
    )
    .await
    .unwrap();
    let pairs = s.synonym_norms();
    assert!(pairs.contains(&("ab".to_string(), "abd".to_string())));
    assert!(pairs.contains(&("abc".to_string(), "abd".to_string())));
    assert_eq!(pairs.len(), 2);
}

#[tokio::test]
async fn incremental_synonyms_equal_a_single_combined_write() {
    let embedder = TestEmbedder::with(&[
        ("piotr", axis(0)),
        ("pietrek", at_cosine(0.9, 1)),
        ("piotruś", at_cosine(0.95, 2)),
        ("zenon", axis(3)),
    ]);
    let f1 = fragment(1, 0, "a", &[], &[["Piotr", "zna", "Zenon"]]);
    let f2 = fragment(2, 0, "b", &[], &[["Pietrek", "lubi", "Piotruś"]]);

    let split = store();
    split.add_file("d1");
    split.add_file("d2");
    split
        .build(document("d1", vec![f1.clone()]), &embedder)
        .await
        .unwrap();
    split
        .build(document("d2", vec![f2.clone()]), &embedder)
        .await
        .unwrap();

    let joint = store();
    joint.add_file("d1");
    let mut f2_joint = f2;
    f2_joint.chunk_index = 1;
    joint
        .build(document("d1", vec![f1, f2_joint]), &embedder)
        .await
        .unwrap();

    let pairs = split.synonym_norms();
    assert_eq!(pairs, joint.synonym_norms());
    assert_eq!(
        pairs.len(),
        3,
        "piotr-pietrek, piotr-piotruś, pietrek-piotruś"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn parallel_builds_see_each_others_new_entities() {
    let s = Arc::new(store());
    s.add_file("d1");
    s.add_file("d2");
    let embedder = Arc::new(TestEmbedder::with(&[
        ("warszawa", axis(0)),
        ("warszawie", at_cosine(0.93, 1)),
    ]));
    let run = |doc: DocumentInput| {
        let (s, embedder) = (s.clone(), embedder.clone());
        tokio::spawn(async move { s.build(doc, &embedder).await })
    };
    let a = run(document(
        "d1",
        vec![fragment(1, 0, "a", &[], &[["Warszawa", "jest", "stolicą"]])],
    ));
    let b = run(document(
        "d2",
        vec![fragment(2, 0, "b", &[], &[["Warszawie", "leży", "Wisła"]])],
    ));
    a.await.unwrap().expect("d1");
    b.await.unwrap().expect("d2");
    assert!(s.synonym_score("warszawa", "warszawie").is_some());
    assert_eq!(
        s.count("SELECT CAST(value AS INTEGER) FROM tg_meta WHERE key = 'graph_version'"),
        2
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_sqlite_write_lock_is_free_while_a_document_is_prepared() {
    let s = store();
    s.add_file("d1");
    s.add_file("other");
    let path = s.path.clone();
    let events = Arc::new(parking_lot::Mutex::new(Vec::<String>::new()));
    let hook_events = events.clone();
    let embedder = TestEmbedder {
        on_call: Some(Box::new(move || {
            // A second connection with no busy timeout: if the build held the
            // SQLite write lock, this status write would fail with SQLITE_BUSY.
            let conn = rusqlite::Connection::open(&path).expect("second connection");
            conn.busy_timeout(std::time::Duration::ZERO)
                .expect("timeout");
            let outcome = conn.execute(
                "UPDATE source_files SET status = 'indexing' WHERE file_id = 'other'",
                [],
            );
            hook_events.lock().push(format!(
                "status write during preparation: {}",
                outcome.is_ok()
            ));
        })),
        ..Default::default()
    };
    let report = s
        .build(
            document(
                "d1",
                vec![fragment(1, 0, "a", &[], &[["Kraków", "leży nad", "Wisłą"]])],
            ),
            &embedder,
        )
        .await
        .expect("build");
    events
        .lock()
        .push(format!("committed version {}", report.graph_version));
    let events = events.lock().clone();
    // Two embedding requests (new entities, new facts), both before the commit.
    assert_eq!(
        events,
        vec![
            "status write during preparation: true".to_string(),
            "status write during preparation: true".to_string(),
            "committed version 1".to_string()
        ]
    );
    assert_eq!(
        s.count(
            "SELECT COUNT(*) FROM source_files WHERE file_id = 'other' AND status = 'indexing'"
        ),
        1
    );
}

// --------------------------------------------------------------- lifecycle

#[tokio::test]
async fn deleting_a_document_sweeps_only_what_became_orphaned() {
    let s = store();
    s.add_file("A");
    s.add_file("B");
    let embedder = TestEmbedder::with(&[("xawery", axis(0)), ("ksawery", at_cosine(0.9, 1))]);
    let a_texts = ["Xawery współpracuje z Zenonem.", "Ksawery kieruje Wandą."];
    let b_text = "Także tu Xawery współpracuje z Zenonem.";
    s.build(
        document(
            "A",
            vec![
                fragment(
                    1,
                    0,
                    a_texts[0],
                    &[],
                    &[["Xawery", "współpracuje z", "Zenon"]],
                ),
                fragment(2, 1, a_texts[1], &[], &[["Ksawery", "kieruje", "Wanda"]]),
            ],
        ),
        &embedder,
    )
    .await
    .unwrap();
    s.build(
        document(
            "B",
            vec![fragment(
                3,
                0,
                b_text,
                &[],
                &[["Xawery", "współpracuje z", "Zenon"]],
            )],
        ),
        &embedder,
    )
    .await
    .unwrap();
    {
        let conn = s.pool.write().unwrap();
        let cached = Extraction {
            state: OpenIeState::Ok,
            entities: vec![],
            triples: vec![],
        };
        for text in a_texts.iter().chain([&b_text]) {
            assert!(write_cache(&conn, "B", &text_sha256(text), "x", &cached).unwrap());
        }
    }
    assert!(s.synonym_score("xawery", "ksawery").is_some());

    let gate = write_gate(&s.key).await;
    let report = {
        let conn = s.pool.write().unwrap();
        let tx = conn.unchecked_transaction().unwrap();
        let report = delete_document(&tx, &gate, "A").expect("delete");
        tx.execute("DELETE FROM source_files WHERE file_id = 'A'", [])
            .unwrap();
        tx.commit().unwrap();
        report
    };
    drop(gate);
    assert!(report.document_removed);
    assert_eq!(report.facts_removed, 1);
    assert_eq!(report.entities_removed, 2, "ksawery and wanda");
    assert_eq!(report.cache_rows_removed, 2);

    assert_eq!(
        s.norms(),
        ["xawery", "zenon"].iter().map(|s| s.to_string()).collect()
    );
    assert_eq!(
        s.count(&format!(
            "SELECT COUNT(*) FROM tg_passage_entities WHERE entity_id = '{}'",
            entity_id("xawery")
        )),
        1
    );
    assert_eq!(
        fact_passage_ids(&s, &fact_id("xawery", "współpracuje z", "zenon")),
        vec![3]
    );
    assert_eq!(
        s.count("SELECT COUNT(*) FROM tg_synonyms"),
        0,
        "ksawery went, its synonym with it"
    );
    assert_eq!(s.count("SELECT COUNT(*) FROM tg_facts"), 1);
    assert_eq!(
        s.count("SELECT COUNT(*) FROM tg_openie_cache"),
        1,
        "only B's text stays"
    );
    assert_eq!(s.count("SELECT COUNT(*) FROM tg_documents"), 1);
    assert_eq!(s.count("SELECT COUNT(*) FROM tg_passages"), 1);
}

#[tokio::test]
async fn removing_a_whole_source_sweeps_once_after_the_cascade() {
    let s = store();
    s.add_file("A");
    s.add_file("B");
    let embedder = TestEmbedder::default();
    s.build(
        document(
            "A",
            vec![fragment(
                1,
                0,
                "a",
                &[],
                &[["Jan", "zna", "Ewa"], ["Ola", "zna", "Jan"]],
            )],
        ),
        &embedder,
    )
    .await
    .unwrap();
    s.build(
        document(
            "B",
            vec![fragment(2, 0, "b", &[], &[["Jan", "zna", "Ewa"]])],
        ),
        &embedder,
    )
    .await
    .unwrap();
    {
        let conn = s.pool.write().unwrap();
        let cached = Extraction {
            state: OpenIeState::Ok,
            entities: vec![],
            triples: vec![],
        };
        for text in ["a", "b"] {
            assert!(write_cache(&conn, "B", &text_sha256(text), "x", &cached).unwrap());
        }
    }
    let gate = write_gate(&s.key).await;
    {
        let conn = s.pool.write().unwrap();
        let tx = conn.unchecked_transaction().unwrap();
        tx.execute("DELETE FROM source_files WHERE file_id = 'A'", [])
            .unwrap();
        let report = sweep(&tx, &gate).expect("sweep");
        assert!(!report.document_removed, "the cascade removed it already");
        assert_eq!((report.facts_removed, report.entities_removed), (1, 1));
        assert_eq!(report.cache_rows_removed, 1, "A's text");
        tx.commit().unwrap();
    }
    assert_eq!(
        s.norms(),
        ["ewa", "jan"].iter().map(|s| s.to_string()).collect()
    );
    assert_eq!(s.count("SELECT COUNT(*) FROM tg_facts"), 1);
    assert_eq!(s.count("SELECT COUNT(*) FROM tg_openie_cache"), 1);
}

/// Deleting one file removes the cached extractions of ITS fragments only:
/// another file's extraction in progress (cached, no passage yet) stays.
/// A file whose graph failed has no passages, so its own cache rows are
/// found by the sweep that deleting it runs.
#[tokio::test]
async fn deleting_a_file_keeps_the_cache_of_other_files() {
    let s = store();
    for f in ["A", "B", "F"] {
        s.add_file(f);
    }
    s.build(
        document("A", vec![fragment(1, 0, "tekst a", &[], &[["Jan", "zna", "Ewa"]])]),
        &TestEmbedder::default(),
    )
    .await
    .unwrap();
    let cached = Extraction {
        state: OpenIeState::Ok,
        entities: vec![],
        triples: vec![],
    };
    {
        let conn = s.pool.write().unwrap();
        for (file, text) in [("A", "tekst a"), ("B", "tekst b w toku"), ("F", "tekst f")] {
            assert!(write_cache(&conn, file, &text_sha256(text), "x", &cached).unwrap());
        }
    }
    let gate = write_gate(&s.key).await;
    {
        let conn = s.pool.write().unwrap();
        let tx = conn.unchecked_transaction().unwrap();
        let report = delete_document(&tx, &gate, "A").unwrap();
        tx.execute("DELETE FROM source_files WHERE file_id = 'A'", []).unwrap();
        tx.commit().unwrap();
        assert_eq!(report.cache_rows_removed, 1, "A's own text only");
    }
    assert_eq!(s.count("SELECT COUNT(*) FROM tg_openie_cache"), 2);

    {
        let conn = s.pool.write().unwrap();
        let tx = conn.unchecked_transaction().unwrap();
        mark_failed(&tx, &gate, "F", "model backend unavailable").unwrap();
        let report = delete_document(&tx, &gate, "F").unwrap();
        tx.execute("DELETE FROM source_files WHERE file_id = 'F'", []).unwrap();
        tx.commit().unwrap();
        assert_eq!(report.cache_rows_removed, 2, "a failed file's fragments are unknown");
    }
    drop(gate);
    assert_eq!(s.count("SELECT COUNT(*) FROM tg_openie_cache"), 0);

    // The text of a file deleted while its extraction runs is never cached.
    assert!(
        !write_cache(&s.pool.write().unwrap(), "A", &text_sha256("late"), "x", &cached).unwrap(),
        "no row for a deleted file"
    );
    assert_eq!(s.count("SELECT COUNT(*) FROM tg_openie_cache"), 0);
}

/// A file whose fragments were written again without a graph build loses its
/// graph row: the graph is incomplete again and a search skips it. Its
/// cached extractions stay for the next build, and a file without a graph
/// row gets no write at all.
#[tokio::test]
async fn withdrawing_a_rewritten_file_makes_the_graph_incomplete() {
    let s = retrieval_store().await;
    assert_eq!(status_of(&s).state, GraphState::Ready);
    assert!(write_cache(
        &s.pool.write().unwrap(),
        "umowa",
        &text_sha256("fragment 11"),
        "x",
        &Extraction {
            state: OpenIeState::Ok,
            entities: vec![],
            triples: vec![],
        },
    )
    .unwrap());
    let version = index_meta(&s.pool.read().unwrap()).unwrap().graph_version;

    assert!(!withdraw(&s.pool, &s.key, "no-such-file").await.unwrap());
    assert_eq!(
        index_meta(&s.pool.read().unwrap()).unwrap().graph_version,
        version,
        "no graph row, no write"
    );

    assert!(withdraw(&s.pool, &s.key, "umowa").await.unwrap());
    let status = status_of(&s);
    assert_eq!(status.state, GraphState::Incomplete);
    assert_eq!(status.files_without_graph, 1);
    assert_eq!((status.passages, status.entities, status.facts), (0, 0, 0));
    assert_eq!(s.count("SELECT COUNT(*) FROM tg_openie_cache"), 1, "the cache stays");
    let filter = ScriptedFilter::keeping(Some("siedzibę"));
    let outcome = retrieve(
        &s.pool,
        &s.key,
        question("Gdzie ma siedzibę Alfa?", &axis(0)),
        &FilterPrompt::factory(),
        &filter,
        &RetrieveSettings::default(),
    )
    .await
    .unwrap();
    assert_eq!(outcome, Retrieval::Skipped(SkipReason::Incomplete));
    assert_eq!(filter.calls.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn reingest_extracts_only_changed_fragments_and_embeds_only_new_items() {
    let s = store();
    s.add_file("doc");
    let model = ScriptedModel::new(vec![
        Script {
            marker: "pierwszy",
            ner: vec!["{\"named_entities\": [\"Alfa\"]}"],
            triples: vec!["{\"triples\": [[\"Alfa\", \"zna\", \"Beta\"]]}"],
        },
        Script {
            marker: "drugi",
            ner: vec!["{\"named_entities\": [\"Gamma\"]}"],
            triples: vec!["{\"triples\": [[\"Gamma\", \"zna\", \"Delta\"]]}"],
        },
        Script {
            marker: "zmieniony",
            ner: vec!["{\"named_entities\": [\"Epsilon\"]}"],
            triples: vec!["{\"triples\": [[\"Epsilon\", \"zna\", \"Alfa\"]]}"],
        },
        Script {
            marker: "trzeci",
            ner: vec!["{\"named_entities\": [\"Alfa\"]}"],
            triples: vec!["{\"triples\": [[\"Alfa\", \"lubi\", \"Beta\"]]}"],
        },
    ]);
    let embedder = TestEmbedder::default();
    let settings = OpenIeSettings::default();
    let ingest = |texts: Vec<String>| {
        let (s, model, embedder) = (&s, &model, &embedder);
        async move {
            let outcome = extract(&s.pool, model, &extractor(), "doc", &texts, &settings)
                .await
                .expect("extract");
            let fragments = texts
                .iter()
                .zip(outcome.fragments)
                .enumerate()
                .map(|(i, (text, extraction))| FragmentInput {
                    chunk_index: i as i64,
                    ref_id: 10 + i as u64,
                    text: text.clone(),
                    embedding: axis(DIM - 1),
                    openie: FragmentOpenIe::Extracted {
                        extractor_id: outcome.extractor_id.clone(),
                        extraction,
                    },
                })
                .collect();
            s.build(document("doc", fragments), embedder)
                .await
                .expect("build")
        }
    };
    let v1: Vec<String> = ["pierwszy fragment", "drugi fragment", "trzeci fragment"]
        .iter()
        .map(|s| s.to_string())
        .collect();
    ingest(v1.clone()).await;
    assert_eq!(model.calls(), 6);
    let embed_calls = embedder.calls.load(Ordering::SeqCst);

    let same = ingest(v1.clone()).await;
    assert_eq!(model.calls(), 6, "unchanged document: zero model calls");
    assert_eq!(
        embedder.calls.load(Ordering::SeqCst),
        embed_calls,
        "and zero embeddings"
    );
    assert_eq!(
        (same.entities_added, same.facts_added, same.knn_comparisons),
        (0, 0, 0)
    );

    let mut v2 = v1;
    v2[1] = "zmieniony fragment".to_string();
    let changed = ingest(v2).await;
    assert_eq!(model.calls(), 8, "one changed fragment: NER + triples");
    assert_eq!(changed.entities_added, 1, "epsilon");
    assert_eq!(changed.facts_added, 1);
    assert_eq!(
        changed.entities_removed, 2,
        "gamma and delta lost their only passage"
    );
    assert_eq!(changed.facts_removed, 1);
    assert_eq!(
        s.norms(),
        ["alfa", "beta", "epsilon"]
            .iter()
            .map(|s| s.to_string())
            .collect()
    );
    assert_eq!(
        s.count("SELECT COUNT(*) FROM tg_openie_cache"),
        3,
        "the old text of fragment 2 left the cache"
    );
}

#[tokio::test]
async fn a_failed_embedding_leaves_the_previous_contribution_intact() {
    let s = store();
    s.add_file("doc");
    let embedder = TestEmbedder::default();
    s.build(
        document(
            "doc",
            vec![fragment(1, 0, "a", &[], &[["Jan", "zna", "Ewa"]])],
        ),
        &embedder,
    )
    .await
    .unwrap();
    let before = (
        s.count("SELECT COUNT(*) FROM tg_entities"),
        s.count("SELECT COUNT(*) FROM tg_facts"),
        s.count("SELECT COUNT(*) FROM tg_passages"),
        s.count("SELECT CAST(value AS INTEGER) FROM tg_meta WHERE key = 'graph_version'"),
    );
    embedder.fail.store(true, Ordering::SeqCst);
    let err = s
        .build(
            document(
                "doc",
                vec![fragment(2, 0, "b", &[], &[["Ola", "zna", "Adam"]])],
            ),
            &embedder,
        )
        .await
        .expect_err("embedder down");
    assert!(matches!(err, TentaGrafError::Embedder(_)));
    let after = (
        s.count("SELECT COUNT(*) FROM tg_entities"),
        s.count("SELECT COUNT(*) FROM tg_facts"),
        s.count("SELECT COUNT(*) FROM tg_passages"),
        s.count("SELECT CAST(value AS INTEGER) FROM tg_meta WHERE key = 'graph_version'"),
    );
    assert_eq!(before, after);
    assert_eq!(
        s.norms(),
        ["ewa", "jan"].iter().map(|s| s.to_string()).collect()
    );
}

#[tokio::test]
async fn invalid_vectors_and_a_different_model_are_refused_without_writes() {
    let s = store();
    s.add_file("doc");
    s.add_file("doc2");
    let embedder = TestEmbedder::default();
    s.build(
        document(
            "doc",
            vec![fragment(1, 0, "a", &[], &[["Jan", "zna", "Ewa"]])],
        ),
        &embedder,
    )
    .await
    .unwrap();
    let version = s.count("SELECT CAST(value AS INTEGER) FROM tg_meta WHERE key = 'graph_version'");

    let mut other_model = document(
        "doc2",
        vec![fragment(2, 0, "b", &[], &[["Ola", "zna", "Adam"]])],
    );
    other_model.embedding.target_model = "e5-large".into();
    let err = s.build(other_model, &embedder).await.expect_err("mismatch");
    assert!(matches!(err, TentaGrafError::EmbeddingMismatch { .. }));
    assert!(err.to_string().contains("bge-m3") && err.to_string().contains("e5-large"));

    let mut nan = fragment(2, 0, "b", &[], &[["Ola", "zna", "Adam"]]);
    nan.embedding[3] = f32::NAN;
    assert!(matches!(
        s.build(document("doc2", vec![nan]), &embedder).await,
        Err(TentaGrafError::InvalidEmbedding(_))
    ));
    let mut short = fragment(2, 0, "b", &[], &[["Ola", "zna", "Adam"]]);
    short.embedding = axis(0);
    short.embedding.truncate(DIM / 2);
    assert!(matches!(
        s.build(document("doc2", vec![short]), &embedder).await,
        Err(TentaGrafError::EmbeddingMismatch { .. })
    ));
    assert!(matches!(
        s.build(
            document("missing", vec![fragment(5, 0, "c", &[], &[])]),
            &embedder
        )
        .await,
        Err(TentaGrafError::InvalidDocument(_))
    ));
    assert_eq!(
        s.count("SELECT CAST(value AS INTEGER) FROM tg_meta WHERE key = 'graph_version'"),
        version
    );
    assert_eq!(
        s.norms(),
        ["ewa", "jan"].iter().map(|s| s.to_string()).collect()
    );
}

#[tokio::test]
async fn status_reports_coverage_failures_and_stale_vectors() {
    let s = store();
    for f in ["ready", "missing", "failed"] {
        s.add_file(f);
    }
    s.add_file("pending");
    s.pool
        .write()
        .unwrap()
        .execute(
            "UPDATE source_files SET status = 'pending' WHERE file_id = 'pending'",
            [],
        )
        .unwrap();
    let embedder = TestEmbedder::default();
    s.build(
        document(
            "ready",
            vec![fragment(1, 0, "a", &[], &[["Jan", "zna", "Ewa"]])],
        ),
        &embedder,
    )
    .await
    .unwrap();
    s.build(
        document(
            "failed",
            vec![fragment(2, 0, "b", &[], &[["Ola", "zna", "Jan"]])],
        ),
        &embedder,
    )
    .await
    .unwrap();
    let gate = write_gate(&s.key).await;
    {
        let conn = s.pool.write().unwrap();
        let tx = conn.unchecked_transaction().unwrap();
        let removed = mark_failed(&tx, &gate, "failed", "model backend unavailable").unwrap();
        assert_eq!(
            (removed.facts_removed, removed.entities_removed),
            (1, 1),
            "ola"
        );
        tx.commit().unwrap();
    }
    let status = status(&s.pool.read().unwrap()).unwrap();
    assert_eq!(status.state, GraphState::Incomplete);
    assert_eq!(status.files_ready, 3);
    assert_eq!(status.files_without_graph, 2, "missing + failed");
    assert_eq!((status.documents_ready, status.documents_failed), (1, 1));
    assert_eq!((status.passages, status.entities, status.facts), (1, 2, 1));
    let error: String = s
        .pool
        .read()
        .unwrap()
        .query_row(
            "SELECT error FROM tg_documents WHERE doc_id = 'failed'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(error, "model backend unavailable");

    {
        let conn = s.pool.write().unwrap();
        let tx = conn.unchecked_transaction().unwrap();
        mark_stale_embeddings(&tx, &gate).unwrap();
        tx.commit().unwrap();
    }
    drop(gate);
    assert_eq!(status_of(&s).state, GraphState::StaleEmbeddings);
    assert!(matches!(
        s.build(
            document("missing", vec![fragment(3, 0, "c", &[], &[])]),
            &embedder
        )
        .await,
        Err(TentaGrafError::StaleEmbeddings)
    ));

    let gate = write_gate(&s.key).await;
    let report = reembed(
        &s.pool,
        &gate,
        &embedder,
        &EmbeddingIdentity {
            alias: "rag-embeddings".into(),
            target_model: "bge-m3-v2".into(),
        },
        &BuildSettings::default(),
    )
    .await
    .expect("reembed");
    drop(gate);
    assert_eq!((report.passages, report.entities, report.facts), (1, 2, 1));
    let after = status_of(&s);
    assert_eq!(
        after.state,
        GraphState::Incomplete,
        "vectors back, coverage still partial"
    );
    assert_eq!(after.embedding_target_model, "bge-m3-v2");
    assert_eq!(
        s.count("SELECT COUNT(*) FROM tg_entities WHERE length(embedding) = 0"),
        0
    );
}

fn status_of(s: &Store) -> GraphStatus {
    status(&s.pool.read().unwrap()).unwrap()
}

#[test]
fn knn_picks_highest_scores_deterministically() {
    let mut keys = EntityVectors::new(3);
    assert!(keys.push("b".into(), "bela", &[0.9, (1.0f32 - 0.81).sqrt(), 0.0]));
    assert!(keys.push("c".into(), "cela", &[0.9, 0.0, (1.0f32 - 0.81).sqrt()]));
    assert!(keys.push("d".into(), "dela", &[0.95, (1.0f32 - 0.9025).sqrt(), 0.0]));
    let q = [1.0, 0.0, 0.0];
    let settings = SynonymSettings {
        max_neighbors: 2,
        ..Default::default()
    };
    let result = knn(
        &[Query {
            id: "a",
            norm: "anna",
            vector: &q,
        }],
        &[&keys],
        &settings,
    );
    let pairs: Vec<(&str, &str)> = result
        .pairs
        .iter()
        .map(|p| (p.a.as_str(), p.b.as_str()))
        .collect();
    assert_eq!(
        pairs,
        vec![("a", "b"), ("a", "d")],
        "d (0.95) then b over c by id"
    );
    assert_eq!(result.comparisons, 3);
}

#[test]
fn literals_and_provision_references_are_told_from_names() {
    let n = |text: &str| normalize(text).expect("alphanumeric");
    for literal in [
        "9637 zł",
        "14 dni",
        "25 lipca 1895",
        "art. 3 ust. 1",
        "20 %",
        "2 %",
        "1 marca 2024 r.",
        "120 000,00 zł",
        "od 1 do 14 dni",
        "7 proc.",
        "2024",
    ] {
        assert!(is_literal(&n(literal)), "{literal} is a literal");
    }
    for name in [
        "Maria Skłodowska-Curie",
        "PIT-37",
        "Ustawa z dnia 28 lipca 1983 r. o podatku od spadków i darowizn",
        "Nagroda Nobla 1903",
        "COVID-19",
        "dni wolne",
        "Kraków",
    ] {
        assert!(!is_literal(&n(name)), "{name} is a name");
    }

    assert_eq!(provision_norm("§ 5").as_deref(), Some("paragraf 5"));
    assert_eq!(
        provision_norm("Art. 3 ust. 1 pkt 2 lit. a").as_deref(),
        Some("art 3 ust 1 pkt 2 lit a")
    );
    assert_eq!(
        provision_norm("§ 5 Regulaminu pracy").as_deref(),
        Some("paragraf 5 regulaminu pracy")
    );
    assert_eq!(provision_norm("artykuł prasowy"), None, "no label");
    assert_eq!(provision_norm("Ustawa o PCC"), None);
    for bare in [
        "art 3",
        "art 3 ust 1 pkt 2 lit a",
        "paragraf 5",
        "rozdział ii",
        "załącznik nr 1",
    ] {
        assert!(is_bare_provision(bare), "{bare} names no document");
    }
    for named in ["art 3 ustawy o pcc", "paragraf 5 regulaminu pracy"] {
        assert!(starts_with_provision(named) && !is_bare_provision(named));
    }
    assert!(!starts_with_provision("dział kadr"));

    assert_eq!(
        number_signature(&n("Ustawa z dnia 28 lipca 1983 r.")),
        "28 1983"
    );
    assert_eq!(number_signature("maria curie"), "");
}

#[test]
fn literals_and_references_never_link_by_similarity() {
    use super::synonyms::{may_link, similarity_signature};
    let v = [1.0, 0.0, 0.0];
    let mut keys = EntityVectors::new(3);
    assert!(!keys.push("k20".into(), "20", &v), "a rate is not a key");
    assert!(!keys.push("kdate".into(), "25 lipca 1895", &v));
    assert!(!keys.push("kart".into(), "art 3 ustawa o pcc", &v));
    assert!(keys.push("knobel".into(), "nagroda nobla", &v));
    assert!(keys.push("k1911".into(), "nagroda nobla 1911", &v));
    assert_eq!(keys.ids, ["knobel", "k1911"]);
    assert_eq!(keys.signatures, ["", "1911"]);

    let query = |id: &'static str, norm: &'static str| Query {
        id,
        norm,
        vector: &v,
    };
    let result = knn(
        &[
            query("q1903", "nagroda nobla 1903"),
            query("qamount", "9637 zł"),
            query("qart", "art 3 ustawa o podatku od spadków i darowizn"),
        ],
        &[&keys],
        &SynonymSettings::default(),
    );
    let pairs: Vec<(&str, &str)> = result
        .pairs
        .iter()
        .map(|p| (p.a.as_str(), p.b.as_str()))
        .collect();
    assert_eq!(
        pairs,
        vec![("knobel", "q1903")],
        "1903 and 1911 differ; the amount and the article ask nothing"
    );
    assert_eq!(
        result.comparisons, 2,
        "only the one linkable query compared"
    );

    assert_eq!(similarity_signature("20"), None);
    assert!(may_link("maria curie", "maria skłodowska curie"));
    assert!(may_link(
        "ustawa z dnia 28 lipca 1983 r o podatku",
        "ustawa o podatku"
    ));
    assert!(!may_link("20", "2"));
    assert!(!may_link("25 lipca 1895", "20"));
    assert!(!may_link("nagroda nobla 1903", "nagroda nobla 1911"));
    assert!(!may_link("art 3 ustawa a", "art 3 ustawa b"));
}

const PCC_TITLE: &str = "Ustawa o podatku od czynności cywilnoprawnych";
const SD_TITLE: &str = "Ustawa o podatku od spadków i darowizn";

#[tokio::test]
async fn bare_provisions_are_qualified_by_their_document_and_literals_get_no_synonyms() {
    let s = store();
    for f in ["pcc", "sd", "plain"] {
        s.add_file(f);
    }
    let pcc_art3 = "art 3 ustawa o podatku od czynności cywilnoprawnych";
    let sd_art3 = "art 3 ustawa o podatku od spadków i darowizn";
    // Every pair below would be a synonym by vector alone.
    let embedder = TestEmbedder::with(&[
        (pcc_art3, axis(0)),
        (sd_art3, axis(0)),
        ("20", axis(1)),
        ("2", axis(1)),
        ("25 lipca 1895", axis(1)),
        ("obowiązek podatkowy", axis(2)),
        ("obowiązek podatkowy powstaje", axis(2)),
    ]);
    let pcc_text = format!("# {PCC_TITLE} › Art. 3\nObowiązek podatkowy powstaje z chwilą...");
    s.build(
        document(
            "pcc",
            vec![fragment(
                1,
                0,
                &pcc_text,
                &["Art. 3", "obowiązek podatkowy", "20 %"],
                &[
                    ["Art. 3", "określa", "obowiązek podatkowy"],
                    ["stawka", "wynosi", "20 %"],
                    ["art. 3 ustawy o PCC", "dotyczy", "umowa sprzedaży"],
                ],
            )],
        ),
        &embedder,
    )
    .await
    .expect("pcc");
    let sd_text = format!("# {SD_TITLE} › Art. 3\nObowiązek podatkowy powstaje...");
    s.build(
        document(
            "sd",
            vec![fragment(
                2,
                0,
                &sd_text,
                &["Art. 3"],
                &[
                    ["Art. 3", "określa", "obowiązek podatkowy powstaje"],
                    ["stawka", "wynosi", "2 %"],
                    ["Maria", "urodziła się", "25 lipca 1895"],
                ],
            )],
        ),
        &embedder,
    )
    .await
    .expect("sd");
    s.build(
        document(
            "plain",
            vec![fragment(
                3,
                0,
                "bez nagłówka",
                &[],
                &[["§ 5", "określa", "urlop"]],
            )],
        ),
        &embedder,
    )
    .await
    .expect("plain");

    let norms = s.norms();
    for expected in [
        pcc_art3,
        sd_art3,
        "art 3 ustawy o pcc",
        "paragraf 5 plain",
        "20",
        "2",
        "25 lipca 1895",
    ] {
        assert!(norms.contains(expected), "{expected} in {norms:?}");
    }
    assert!(!norms.contains("art 3"), "no shared bare article node");
    let display: String = s
        .pool
        .read()
        .unwrap()
        .query_row(
            "SELECT display_name FROM tg_entities WHERE norm = ?1",
            [pcc_art3],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(display, format!("Art. 3 ({PCC_TITLE})"));
    assert_eq!(
        s.count(&format!(
            "SELECT COUNT(*) FROM tg_facts WHERE text = '{pcc_art3} określa obowiązek podatkowy'"
        )),
        1,
        "the fact text carries the qualified reference"
    );

    let pairs = s.synonym_norms();
    assert_eq!(
        pairs,
        [(
            "obowiązek podatkowy".to_string(),
            "obowiązek podatkowy powstaje".to_string()
        )]
        .into_iter()
        .collect(),
        "names still link; numbers, dates and articles do not"
    );
}

#[tokio::test]
async fn a_rebuilt_document_drops_synonym_edges_the_rules_reject() {
    let s = store();
    s.add_file("d1");
    let embedder = TestEmbedder::default();
    let doc = || {
        document(
            "d1",
            vec![fragment(
                1,
                0,
                "t",
                &[],
                &[
                    ["stawka", "wynosi", "20 %"],
                    ["ulga", "wynosi", "2 %"],
                    ["Maria Curie", "zna", "Maria Skłodowska"],
                ],
            )],
        )
    };
    s.build(doc(), &embedder).await.expect("first build");
    // Edges an older build wrote before literals were kept out of the KNN.
    let insert = |a: &str, b: &str| {
        let (a, b) = (entity_id(a), entity_id(b));
        let (a, b) = if a < b { (a, b) } else { (b, a) };
        s.pool
            .write()
            .unwrap()
            .execute(
                "INSERT INTO tg_synonyms(entity_a, entity_b, score) VALUES (?1, ?2, 0.9)",
                params![a, b],
            )
            .unwrap();
    };
    insert("20", "2");
    insert("2", "maria curie");
    insert("maria curie", "maria skłodowska");
    assert_eq!(s.synonym_norms().len(), 3);

    s.build(doc(), &embedder).await.expect("rebuild");
    assert_eq!(
        s.synonym_norms(),
        [("maria curie".to_string(), "maria skłodowska".to_string())]
            .into_iter()
            .collect(),
        "only the edge between two names survives the rebuild"
    );
}

// ---------------------------------------------------------------- retrieval

use super::retrieve::{
    entity_seeds, fact_scores, match_kept, reset_vector, retrieve, FilterModel, FilterPrompt,
    GraphCache, GraphIndex, Question, Retrieval, RetrieveSettings, SkipReason,
};
use super::synonyms::MatrixCache;

/// A question embedded by the model the test graphs record (`identity()`).
fn question<'a>(text: &'a str, vector: &'a [f32]) -> Question<'a> {
    Question {
        text,
        vector,
        embedding_model: "bge-m3",
    }
}

/// Keeps the candidates whose relation contains `keep` (none when `None`),
/// read back from the JSON the filter turn carries, and counts its calls.
struct ScriptedFilter {
    keep: Option<&'static str>,
    calls: AtomicUsize,
}

impl ScriptedFilter {
    fn keeping(keep: Option<&'static str>) -> Self {
        ScriptedFilter {
            keep,
            calls: AtomicUsize::new(0),
        }
    }
}

#[async_trait]
impl FilterModel for ScriptedFilter {
    async fn complete(&self, turns: &[ChatTurn]) -> anyhow::Result<ChatReply> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        let last = &turns.last().expect("a question turn").content;
        let listed = last
            .split("Fakty kandydujące:\n")
            .nth(1)
            .expect("the candidates follow their header");
        let candidates: serde_json::Value = serde_json::from_str(listed).expect("candidate json");
        let kept: Vec<serde_json::Value> = candidates["fact"]
            .as_array()
            .expect("fact list")
            .iter()
            .filter(|fact| {
                self.keep
                    .is_some_and(|keep| fact[1].as_str().unwrap_or_default().contains(keep))
            })
            .cloned()
            .collect();
        Ok(ChatReply {
            text: serde_json::json!({ "fact": kept }).to_string(),
            truncated: false,
        })
    }
}

fn passage_fragment(ref_id: u64, index: i64, embedding: Vec<f32>, t: &[[&str; 3]]) -> FragmentInput {
    let mut f = fragment(ref_id, index, &format!("fragment {ref_id}"), &[], t);
    f.embedding = embedding;
    f
}

/// Four passages: 11 (Alfa zatrudnia Jan Nowak), 12 (Alfa ma siedzibę w
/// Kraków), 13 (Jan Nowak kieruje Beta), 14 (no triple). |P(alfa)| = 2,
/// |P(jan nowak)| = 2, |P(kraków)| = 1, |P(beta)| = 1. Against the question
/// vector axis(0) the facts score 1.0 (siedziba), 0.5 (zatrudnia), 0.0.
async fn retrieval_store() -> Store {
    let s = store();
    s.add_file("umowa");
    let embedder = TestEmbedder::with(&[
        ("alfa ma siedzibę w kraków", axis(0)),
        ("alfa zatrudnia jan nowak", at_cosine(0.5, 5)),
        ("jan nowak kieruje beta", axis(6)),
    ]);
    s.build(
        document(
            "umowa",
            vec![
                passage_fragment(11, 0, axis(1), &[["Alfa", "zatrudnia", "Jan Nowak"]]),
                passage_fragment(12, 1, axis(2), &[["Alfa", "ma siedzibę w", "Kraków"]]),
                passage_fragment(13, 2, axis(3), &[["Jan Nowak", "kieruje", "Beta"]]),
                passage_fragment(14, 3, axis(4), &[]),
            ],
        ),
        &embedder,
    )
    .await
    .expect("build");
    s
}

fn fact_named(index: &GraphIndex, predicate: &str) -> usize {
    index
        .facts()
        .iter()
        .position(|f| f.words[1] == predicate)
        .unwrap_or_else(|| panic!("fact '{predicate}'"))
}

#[tokio::test]
async fn entity_seeds_divide_by_the_passages_of_the_entity() {
    let s = retrieval_store().await;
    let index = GraphIndex::load(&s.pool.read().unwrap(), DIM).expect("graph");
    let node = |norm: &str| index.entity_node(&entity_id(norm)).expect(norm);
    assert_eq!(index.entity_passages(node("alfa")), 2);
    assert_eq!(index.entity_passages(node("jan nowak")), 2);
    assert_eq!(index.entity_passages(node("kraków")), 1);
    assert_eq!(index.entity_passages(node("beta")), 1);

    let scores = fact_scores(&index, &axis(0));
    let siedziba = fact_named(&index, "ma siedzibę w");
    let zatrudnia = fact_named(&index, "zatrudnia");
    let kieruje = fact_named(&index, "kieruje");
    assert!((scores[siedziba] - 1.0).abs() < 1e-6);
    assert!((scores[zatrudnia] - 0.5).abs() < 1e-6);
    assert!(scores[kieruje].abs() < 1e-6, "min-max puts the worst fact at 0");

    // kraków: 1.0 / 1; alfa: mean(1.0 / 2, 0.5 / 2) = 0.375; jan nowak: 0.5 / 2.
    let seeds = entity_seeds(&index, &[siedziba, zatrudnia], &scores, 5);
    let expected = [("kraków", 1.0), ("alfa", 0.375), ("jan nowak", 0.25)];
    assert_eq!(seeds.len(), expected.len());
    for ((entity, weight), (norm, want)) in seeds.iter().zip(expected) {
        assert_eq!(*entity, node(norm), "{norm}");
        assert!((weight - want).abs() < 1e-6, "{norm}: {weight}");
    }
    assert_eq!(entity_seeds(&index, &[siedziba, zatrudnia], &scores, 2).len(), 2);
    // Kept facts that all score 0 after min-max count equally instead of
    // seeding nothing: jan nowak and beta, each 1 / |P(x)|.
    let seeds = entity_seeds(&index, &[kieruje], &scores, 5);
    let expected = [("beta", 1.0), ("jan nowak", 0.5)];
    assert_eq!(seeds.len(), expected.len());
    for ((entity, weight), (norm, want)) in seeds.iter().zip(expected) {
        assert_eq!(*entity, node(norm), "{norm}");
        assert!((weight - want).abs() < 1e-6, "{norm}: {weight}");
    }
    // Beside a fact with a positive score, a zero-score fact keeps the
    // reference weighting: it adds nothing but still counts in the mean.
    let mixed = entity_seeds(&index, &[zatrudnia, kieruje], &scores, 5);
    let jan = mixed.iter().find(|(e, _)| *e == node("jan nowak")).expect("jan nowak");
    assert!((jan.1 - 0.125).abs() < 1e-6, "mean(0.5 / 2, 0 / 2)");
    assert!(mixed.iter().all(|(e, _)| *e != node("beta")), "beta's only fact scores 0");
}

#[tokio::test]
async fn reset_mass_is_split_between_entities_and_passages_by_share() {
    let s = retrieval_store().await;
    let index = GraphIndex::load(&s.pool.read().unwrap(), DIM).expect("graph");
    let first_passage = 4;
    let reset = reset_vector(&index, &[(0, 2.0), (1, 2.0)], &[1.0, 0.0, 3.0, 0.0], 0.25);
    let expected = [
        (0, 0.375),
        (1, 0.375),
        (first_passage, 0.0625),
        (first_passage + 2, 0.1875),
    ];
    assert_eq!(reset.len(), expected.len());
    for ((node, w), (want_node, want)) in reset.iter().zip(expected) {
        assert_eq!(*node, want_node);
        assert!((w - want).abs() < 1e-12);
    }
    // Without passage mass the entities take all of it.
    let only = reset_vector(&index, &[(3, 1.0)], &[0.0; 4], 0.5);
    assert_eq!(only, vec![(3, 1.0)]);
}

#[test]
fn kept_facts_map_to_candidates_by_words_or_both_ends() {
    let candidates = triples(&[
        ["Alfa", "ma siedzibę w", "Kraków"],
        ["Alfa", "zatrudnia", "Jan Nowak"],
        ["Alfa", "zna", "Kraków"],
    ]);
    let kept = triples(&[
        ["ALFA", "ma siedzibę w", "kraków"],
        ["Alfa", "pracuje z", "Jan Nowak"],
        ["Beta", "zna", "Gamma"],
        ["alfa", "ma siedzibę w", "Kraków"],
        ["Alfa", "leży w", "Kraków"],
    ]);
    // Exact words first; one shared pair of ends picks that candidate; an
    // invented fact, a repeat and an ambiguous pair of ends are dropped.
    assert_eq!(match_kept(&candidates, &kept), vec![0, 1]);
}

#[tokio::test]
async fn retrieval_walks_from_the_kept_fact_and_is_deterministic() {
    let s = retrieval_store().await;
    let filter = ScriptedFilter::keeping(Some("siedzibę"));
    let settings = RetrieveSettings::default();
    let prompt = FilterPrompt::factory();
    let query = axis(0);
    let run = || {
        retrieve(
            &s.pool,
            &s.key,
            question("Gdzie ma siedzibę Alfa?", &query),
            &prompt,
            &filter,
            &settings,
        )
    };
    let Retrieval::Ranked(first) = run().await.expect("retrieve") else {
        panic!("a ready graph is searched");
    };
    assert_eq!(first.candidates, 3);
    assert_eq!(first.kept_facts, 1);
    assert_eq!(first.seed_entities, 2, "kraków and alfa");
    let order: Vec<u64> = first.passages.iter().map(|p| p.ref_id).collect();
    assert_eq!(order.len(), 4);
    assert_eq!(order[0], 12, "the passage holding both seeds leads");
    assert_eq!(order[1], 11, "then the other passage of alfa");
    assert_eq!(first.passages[0].doc_id, "umowa");
    assert_eq!(first.passages[0].chunk_index, 1);
    let total: f64 = first.passages.iter().map(|p| p.score).sum();
    assert!(total > 0.0 && total < 1.0, "entity nodes hold the rest");

    let Retrieval::Ranked(second) = run().await.expect("retrieve again") else {
        panic!("ready");
    };
    assert_eq!(first, second, "same graph, same question, same bits");
    assert_eq!(filter.calls.load(Ordering::SeqCst), 2);

    let capped = RetrieveSettings {
        top_k: 2,
        ..RetrieveSettings::default()
    };
    let Retrieval::Ranked(top) =
        retrieve(&s.pool, &s.key, question("q", &axis(0)), &FilterPrompt::factory(), &filter, &capped)
            .await
            .unwrap()
    else {
        panic!("ready");
    };
    assert_eq!(top.passages.iter().map(|p| p.ref_id).collect::<Vec<_>>(), vec![12, 11]);
}

#[tokio::test]
async fn an_empty_filter_gives_an_empty_list() {
    let s = retrieval_store().await;
    let filter = ScriptedFilter::keeping(None);
    let outcome = retrieve(
        &s.pool,
        &s.key,
        question("Ile kosztuje bilet?", &axis(0)),
        &FilterPrompt::factory(),
        &filter,
        &RetrieveSettings::default(),
    )
    .await
    .unwrap();
    let Retrieval::Ranked(ranking) = outcome else {
        panic!("ready graph");
    };
    assert_eq!((ranking.candidates, ranking.kept_facts), (3, 0));
    assert!(ranking.passages.is_empty());
    assert_eq!(filter.calls.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn a_graph_that_is_not_ready_is_skipped_without_a_model_call() {
    async fn run(s: &Store, filter: &ScriptedFilter, query: Vec<f32>) -> Retrieval {
        retrieve(
            &s.pool,
            &s.key,
            question("q", &query),
            &FilterPrompt::factory(),
            filter,
            &RetrieveSettings::default(),
        )
        .await
        .unwrap()
    }
    let filter = ScriptedFilter::keeping(Some("siedzibę"));

    // A file indexed without a graph.
    let s = retrieval_store().await;
    s.add_file("bez-grafu");
    assert_eq!(run(&s, &filter, axis(0)).await, Retrieval::Skipped(SkipReason::Incomplete));

    // A file whose graph failed.
    let s = retrieval_store().await;
    s.add_file("nieudany");
    s.build(
        document("nieudany", vec![passage_fragment(21, 0, axis(7), &[["Ola", "zna", "Ewa"]])]),
        &TestEmbedder::default(),
    )
    .await
    .unwrap();
    {
        let gate = write_gate(&s.key).await;
        let conn = s.pool.write().unwrap();
        let tx = conn.unchecked_transaction().unwrap();
        mark_failed(&tx, &gate, "nieudany", "model backend unavailable").unwrap();
        tx.commit().unwrap();
    }
    assert_eq!(run(&s, &filter, axis(0)).await, Retrieval::Skipped(SkipReason::Incomplete));

    // Vectors invalidated.
    let s = retrieval_store().await;
    {
        let gate = write_gate(&s.key).await;
        let conn = s.pool.write().unwrap();
        let tx = conn.unchecked_transaction().unwrap();
        mark_stale_embeddings(&tx, &gate).unwrap();
        tx.commit().unwrap();
    }
    assert_eq!(run(&s, &filter, axis(0)).await, Retrieval::Skipped(SkipReason::StaleEmbeddings));

    // A question embedded in another space.
    let s = retrieval_store().await;
    assert_eq!(
        run(&s, &filter, vec![1.0; DIM / 2]).await,
        Retrieval::Skipped(SkipReason::EmbeddingMismatch)
    );
    // Another model with the same number of dimensions: its vectors measure
    // nothing against the graph's.
    let other_model = retrieve(
        &s.pool,
        &s.key,
        Question {
            text: "q",
            vector: &axis(0),
            embedding_model: "e5-large",
        },
        &FilterPrompt::factory(),
        &filter,
        &RetrieveSettings::default(),
    )
    .await
    .unwrap();
    assert_eq!(other_model, Retrieval::Skipped(SkipReason::EmbeddingMismatch));
    assert_eq!(filter.calls.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn the_graph_cache_is_bounded_and_keyed_by_store_state() {
    let s = retrieval_store().await;
    let index = Arc::new(GraphIndex::load(&s.pool.read().unwrap(), DIM).expect("graph"));

    let mut cache = GraphCache::new(2, usize::MAX);
    cache.put("a", "store", 1, index.clone());
    cache.put("b", "store", 1, index.clone());
    assert!(cache.get("a", "store", 1).is_some(), "a is now the most recent");
    cache.put("c", "store", 1, index.clone());
    assert_eq!(cache.sources(), vec![("a", 1), ("c", 1)], "b was least recently used");
    assert!(cache.get("a", "store", 2).is_none(), "a newer graph version misses");
    assert!(cache.get("a", "other-store", 1).is_none(), "another store misses");
    cache.put("a", "store", 2, index.clone());
    assert_eq!(cache.sources(), vec![("c", 1), ("a", 2)], "one entry per source");

    let mut tight = GraphCache::new(8, 1);
    tight.put("a", "store", 1, index.clone());
    tight.put("b", "store", 1, index.clone());
    assert!(tight.sources().is_empty(), "a graph over the whole budget is never kept");

    let bytes = {
        let mut probe = GraphCache::new(1, usize::MAX);
        probe.put("x", "store", 1, index.clone());
        probe.bytes()
    };
    let mut two = GraphCache::new(8, 2 * bytes);
    for source in ["a", "b", "c"] {
        two.put(source, "store", 1, index.clone());
    }
    assert_eq!(two.sources(), vec![("b", 1), ("c", 1)], "the byte budget evicts the oldest");
}

#[test]
fn the_entity_matrix_cache_is_bounded_by_bytes() {
    let mut matrix = EntityVectors::new(4);
    for i in 0..10 {
        assert!(matrix.push(format!("e{i}"), "encja", &[1.0, 0.0, 0.0, 0.0]));
    }
    let matrix = Arc::new(matrix);
    let one = matrix.heap_bytes();
    assert!(one > matrix.data.len() * 4, "ids and signatures count too");

    let mut cache = MatrixCache::new(8, 2 * one);
    for source in ["a", "b", "c"] {
        cache.put(source, "store", 1, matrix.clone());
    }
    assert_eq!(cache.sources(), vec!["b", "c"], "the oldest goes over the budget");
    assert!(cache.get("b", "store", 1).is_some());
    assert!(cache.get("b", "store", 2).is_none(), "another graph version misses");
    assert_eq!(cache.sources(), vec!["c"], "and drops the stale entry");
    cache.forget("c");
    assert!(cache.sources().is_empty());

    let mut tight = MatrixCache::new(8, one - 1);
    tight.put("a", "store", 1, matrix);
    assert!(tight.sources().is_empty(), "a matrix over the whole budget is never kept");
}
