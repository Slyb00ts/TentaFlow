// ===== File: services/tentagraf/tests.rs - TentaGraf tests on a real project.db =====
//
// Every graph test runs against a migrated project.db in a temporary
// directory. The embedder returns hand-picked vectors for the texts a test
// cares about and a fresh basis vector (cosine 0 to everything else) for any
// other text; the chat model answers from a per-fragment script and counts
// its calls.

use std::collections::{BTreeSet, HashMap};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use async_trait::async_trait;
use rusqlite::params;

use super::normalize::*;
use super::openie::*;
use super::*;
use crate::db::DbPool;

const DIM: usize = 512;
const FIRST_FREE_AXIS: usize = 300;

pub(crate) fn axis(i: usize) -> Vec<f32> {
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
pub(crate) struct TestEmbedder {
    fixed: HashMap<String, Vec<f32>>,
    assigned: parking_lot::Mutex<HashMap<String, usize>>,
    calls: AtomicUsize,
    fail: AtomicBool,
    on_call: Option<Box<dyn Fn() + Send + Sync>>,
}

impl TestEmbedder {
    pub(crate) fn with(fixed: &[(&str, Vec<f32>)]) -> Self {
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

struct Store {
    _dir: tempfile::TempDir,
    pool: DbPool,
    key: String,
}

fn store() -> Store {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("proj");
    std::fs::create_dir_all(&path).expect("project dir");
    let (pool, version) =
        crate::project_studio::project_db::open_pool_at(&path).expect("project.db");
    assert_eq!(
        version,
        crate::project_studio::project_db::LATEST_SCHEMA_VERSION
    );
    pool.write()
        .expect("write")
        .execute(
            "INSERT INTO sources (source_id, kind, name, created_by) VALUES ('s', 'document', 'docs', 'u')",
            [],
        )
        .expect("source");
    Store {
        _dir: dir,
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

pub(crate) fn fragment(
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

pub(crate) fn document(doc_id: &str, fragments: Vec<FragmentInput>) -> DocumentInput {
    DocumentInput {
        doc_id: doc_id.into(),
        embedding: identity(),
        fragments,
    }
}

// ---------------------------------------------------------------- normalize

// ------------------------------------------------------------------- parser

// ------------------------------------------------------------------- OpenIE

// -------------------------------------------------------------- graph build

// ----------------------------------------------------------------- synonyms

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

// ---------------------------------------------------------------- retrieval

