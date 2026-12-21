// ============ File: recall.rs - Measure filtered zvec recall against the N5 visibility matrix ============

use super::{mgr, ORG_A};
use crate::benchmark::stats::percentile;
use crate::project_studio::ingest::VECTOR_NAMESPACE;
use crate::services::knowledge::{addon_index, interleave_hits};
use crate::services::vector::{
    backend::{Field, FieldSpec, FieldValue, Filter, Metric, UpsertItem},
    doc_vectors, NamespaceManager, SearchHit,
};
use serde::Deserialize;
use serde_json::json;
use sha2::{Digest, Sha256};
use std::collections::{BTreeSet, HashMap, HashSet};
use std::io::{BufRead, BufReader};
use std::time::{Duration, Instant};
use tentaflow_sdk_spec::FieldType;

const USERS: usize = 200;
const NOTES: usize = 1000;
const K: usize = 10;
const DIM: usize = 8;
const SOURCE: &str = "addon:notes-00000501/notes";
const CORPUS_SHA256: &str = "1585f241cb0d5270af3383d7547512db50f0f91b23a329624a29c692593bd81f";
type Vector = [f32; DIM];

#[derive(Deserialize)]
struct Row {
    source: String,
    doc_id: String,
    owner: usize,
    content: String,
    marker: String,
    grants: HashMap<String, Vec<Grant>>,
    readers: HashMap<String, String>,
}

#[derive(Deserialize)]
struct Grant {
    principal: String,
    valid: bool,
    revoked: bool,
}

struct Passage {
    id: String,
    marker: String,
    short: bool,
    vector: Vector,
    reference: u64,
    class: usize,
    private: bool,
    readers: [u8; USERS / 8],
}

impl Passage {
    fn visible(&self, user: usize) -> bool {
        self.readers[self.readers.len() - 1 - user / 8] & (1 << (user % 8)) != 0
    }

    fn fields(&self) -> [Field; 4] {
        [
            ("doc_id", FieldValue::Str(self.id.clone())),
            ("chunk_index", FieldValue::Int(0)),
            ("text", FieldValue::Str(self.marker.clone())),
            ("acl_class", FieldValue::Int(self.class as i64)),
        ]
        .map(|(name, value)| Field {
            name: name.into(),
            value,
        })
    }
}

fn unit(vector: Vector) -> [f64; DIM] {
    let v = vector.map(f64::from);
    let len = v.iter().map(|x| x * x).sum::<f64>().sqrt();
    assert!(len > 0.0);
    v.map(|x| x / len)
}

// Use identical synthetic inputs in both layouts, including across processes.
// This tests the index and its filters, independently of any inference model.
fn signal(marker: &str) -> Vector {
    let hash = addon_index::fragment_key(marker);
    let values = std::array::from_fn(|i| {
        i32::from_le_bytes(hash[4 * i..4 * i + 4].try_into().unwrap()) as f32
    });
    unit(values).map(|x| x as f32)
}

struct Corpus {
    docs: Vec<Passage>,
    positions: HashMap<u64, usize>,
    classes: HashMap<Vec<String>, usize>,
}

impl Corpus {
    fn read(profile: &str) -> Self {
        let path = std::env::var_os("NOTES_N5_CORPUS").expect("uncompressed N5 corpus");
        let mut input = BufReader::new(std::fs::File::open(path).unwrap());
        let mut digest = Sha256::new();
        let mut docs = Vec::with_capacity(USERS * NOTES);
        let mut positions = HashMap::with_capacity(USERS * NOTES);
        let mut classes = HashMap::new();
        let mut line = String::new();
        while input.read_line(&mut line).unwrap() != 0 {
            digest.update(line.as_bytes());
            let row: Row = serde_json::from_str(&line).unwrap();
            line.clear();
            assert_eq!(row.source, SOURCE);
            assert_eq!(row.owner, docs.len() / NOTES);
            assert_eq!(row.doc_id, format!("n{:06}", docs.len()));
            let mut words = row.content.split_whitespace();
            assert_eq!(words.next(), Some(row.marker.as_str()));
            let short = words.nth(29).is_none();
            let reference = doc_vectors::ref_id_for(&row.doc_id, 0);
            assert!(positions.insert(reference, docs.len()).is_none());

            // As in kn_acl_classes, class identity includes the owner and
            // principals, never the materialized list of current members.
            let mut principals = vec![format!("user/{}", row.owner)];
            for grant in &row.grants[profile] {
                if grant.valid && !grant.revoked {
                    principals.push(grant.principal.clone());
                }
            }
            principals.sort_unstable();
            principals.dedup();
            let private = principals.len() == 1;
            let next = classes.len() + 1;
            let class = *classes.entry(principals).or_insert(next);
            let mut readers = [0; USERS / 8];
            hex::decode_to_slice(&row.readers[profile], &mut readers).unwrap();
            docs.push(Passage {
                vector: signal(&row.marker),
                id: row.doc_id,
                marker: row.marker,
                short,
                reference,
                class,
                private,
                readers,
            });
        }
        assert_eq!(hex::encode(digest.finalize()), CORPUS_SHA256);
        assert_eq!(docs.len(), USERS * NOTES);
        Self {
            docs,
            positions,
            classes,
        }
    }

    fn grants(&self, user: usize) -> Vec<bool> {
        let principals = [
            format!("user/{user}"),
            format!("group/{}", user / 10),
            "org".into(),
        ];
        let mut allowed = vec![false; self.classes.len() + 1];
        for (members, &class) in &self.classes {
            allowed[class] = members.iter().any(|m| principals.contains(m));
        }
        allowed
    }
}

struct Probe {
    query: Vector,
    target: Option<usize>,
    expected: Vec<usize>,
}

fn closest(query: Vector, candidates: &[(usize, [f64; DIM])]) -> Vec<usize> {
    let q = unit(query);
    let mut best = Vec::with_capacity(K + 1);
    let mut cutoff = f64::INFINITY;
    // In the full profile this visits 400 million vectors in a debug build.
    // Normalize once and keep only the best ten rather than sorting the corpus.
    for (index, v) in candidates {
        let distance = 1.0
            - (q[0] * v[0]
                + q[1] * v[1]
                + q[2] * v[2]
                + q[3] * v[3]
                + q[4] * v[4]
                + q[5] * v[5]
                + q[6] * v[6]
                + q[7] * v[7]);
        // Rows are in ascending (source, document id, chunk) order.
        if distance >= cutoff {
            continue;
        }
        let item = (distance, *index);
        let at = best.partition_point(|p| *p < item);
        best.insert(at, item);
        best.truncate(K);
        if best.len() == K {
            cutoff = best[K - 1].0;
        }
    }
    best.into_iter().map(|(_, index)| index).collect()
}

fn probes(corpus: &Corpus, units: &[[f64; DIM]], user: usize, visible: usize) -> Vec<Probe> {
    let allowed = corpus.grants(user);
    let mut candidates = Vec::with_capacity(visible);
    for (index, doc) in corpus.docs.iter().enumerate() {
        let readable = doc.visible(user);
        assert_eq!(
            readable, allowed[doc.class],
            "class mismatch for {user}/{index}"
        );
        if readable {
            candidates.push((index, units[index]));
        }
    }
    assert_eq!(candidates.len(), visible);
    let mut result = Vec::new();
    let start = user * NOTES;
    for offset in (0..NOTES).step_by(100) {
        let index = (start + offset..start + offset + 100)
            .find(|&i| corpus.docs[i].short)
            .unwrap();
        let query = corpus.docs[index].vector;
        let expected = closest(query, &candidates);
        assert_eq!(expected.first(), Some(&index));
        result.push(Probe {
            query,
            target: Some(index),
            expected,
        });
    }
    if visible < corpus.docs.len() {
        let next = (user + 1) % USERS * NOTES;
        for index in (next..next + NOTES)
            .filter(|&i| !corpus.docs[i].visible(user))
            .take(10)
        {
            let mut query = corpus.docs[index].vector;
            query[0] += 0.001;
            let query = unit(query).map(|x| x as f32);
            let expected = closest(query, &candidates);
            assert!(!expected.contains(&index));
            result.push(Probe {
                query,
                target: None,
                expected,
            });
        }
        assert_eq!(result.len(), 20);
    }
    result
}

struct Store {
    key: String,
    classes: BTreeSet<usize>,
}

fn index(
    mgr: &NamespaceManager,
    docs: &[Passage],
    owner: Option<usize>,
    positions: Vec<usize>,
) -> Store {
    let owner = owner.map(|u| u.to_string());
    let key = addon_index::scope_key(ORG_A, "notes-00000501", "notes", owner.as_deref());
    let schema = [
        ("doc_id", FieldType::Str),
        ("chunk_index", FieldType::Int),
        ("text", FieldType::Str),
        ("acl_class", FieldType::Int),
    ]
    .map(|(name, field_type)| FieldSpec {
        name: name.into(),
        field_type,
        indexed: name != "text",
    });
    let backend = mgr
        .get_or_create(
            ORG_A,
            &key,
            VECTOR_NAMESPACE,
            DIM as u32,
            Metric::Cosine,
            &schema,
            false,
        )
        .unwrap();
    let mut classes = BTreeSet::new();
    for batch in positions.chunks(4096) {
        let fields: Vec<_> = batch.iter().map(|&i| docs[i].fields()).collect();
        let items: Vec<_> = batch
            .iter()
            .zip(&fields)
            .map(|(&i, fields)| {
                classes.insert(docs[i].class);
                UpsertItem {
                    ref_id: docs[i].reference,
                    vector: &docs[i].vector,
                    fields,
                    sparse: None,
                }
            })
            .collect();
        backend.upsert_batch(&items).unwrap();
    }
    assert_eq!(backend.count(), positions.len() as u64);
    Store { key, classes }
}

#[derive(Default)]
struct Measurements {
    micros: Vec<f64>,
    checked_hits: usize,
    possible: usize,
    distance_recalled: usize,
    interleaved_recalled: usize,
    distance_markers: usize,
    interleaved_markers: usize,
}

impl Measurements {
    fn record(
        &mut self,
        probe: &Probe,
        ranked: Vec<doc_vectors::NamespaceHits>,
        elapsed: Duration,
    ) {
        self.checked_hits += ranked.iter().map(|p| p.hits.len()).sum::<usize>();
        self.micros.push(elapsed.as_secs_f64() * 1e6);
        let lists = ranked.iter().map(|p| p.hits.clone()).collect();
        let interleaved = interleave_hits(lists, K, |row: &SearchHit| row.ref_id);
        let nearest = doc_vectors::combine_partitions(ranked, K);
        assert_eq!(nearest.len(), 1);
        self.possible += probe.expected.len();
        let common = |hits: &[SearchHit]| {
            hits.iter()
                .filter(|hit| probe.expected.contains(&(hit.ref_id as usize)))
                .count()
        };
        self.distance_recalled += common(&nearest[0]);
        self.interleaved_recalled += common(&interleaved);
        if let Some(target) = probe.target {
            let found = |hit: &SearchHit| hit.ref_id == target as u64;
            self.distance_markers += usize::from(nearest[0].iter().any(found));
            self.interleaved_markers += usize::from(interleaved.iter().any(found));
        }
    }

    fn report(&mut self, profile: &str, layout: &str, kind: &str) {
        if self.micros.is_empty() {
            assert_eq!((profile, kind), ("full", "near_hidden"));
            return;
        }
        let count = self.micros.len();
        assert_eq!(count, USERS * 10);
        assert!(self.checked_hits > 0 && self.possible > 0);
        self.micros.sort_unstable_by(f64::total_cmp);
        let marker_rate = |hits: usize| (kind == "marker").then_some(hits as f64 / count as f64);
        eprintln!(
            "N5_VECTOR {}",
            json!({
                "profile": profile, "layout": layout, "kind": kind, "probes": count,
                "checked_hits": self.checked_hits, "denominator": self.possible,
                "recall_at_10": self.distance_recalled as f64 / self.possible as f64,
                "interleaved_recall_at_10": self.interleaved_recalled as f64 / self.possible as f64,
                "marker_hit_at_10": marker_rate(self.distance_markers),
                "interleaved_marker_hit_at_10": marker_rate(self.interleaved_markers),
                "lookup_us": {
                    "p50": percentile(&self.micros, 50.0),
                    "p95": percentile(&self.micros, 95.0),
                    "p99": percentile(&self.micros, 99.0),
                }
            })
        );
    }
}

fn measure(corpus: &Corpus, queries: &[Vec<Probe>], profile: &str, split: bool) {
    let (_dir, mgr) = mgr();
    let layout = if split { "split" } else { "single" };
    let started = Instant::now();
    let global: Vec<_> = (0..corpus.docs.len())
        .filter(|&i| !split || !corpus.docs[i].private)
        .collect();
    let mut indexed = global.len();
    let shared = (!global.is_empty()).then(|| index(&mgr, &corpus.docs, None, global));
    let mut build = started.elapsed();
    let mut metrics = [Measurements::default(), Measurements::default()];
    let output = [
        "doc_id",
        "chunk_index",
        "text",
        "location",
        "path",
        "acl_class",
    ]
    .map(String::from);
    let mut empty_checks = 0;
    for (user, probes) in queries.iter().enumerate() {
        let private = split.then(|| {
            let start = Instant::now();
            let positions: Vec<_> = (user * NOTES..(user + 1) * NOTES)
                .filter(|&i| corpus.docs[i].private)
                .collect();
            assert!(!positions.is_empty());
            indexed += positions.len();
            let local = index(&mgr, &corpus.docs, Some(user), positions);
            build += start.elapsed();
            local
        });
        let allowed = corpus.grants(user);
        // ReadSet visits the personal store first. These profiles contain
        // complete ACL classes, so no additional document subset is needed.
        let stores: Vec<_> = private
            .iter()
            .chain(&shared)
            .map(|store| {
                let ids: Vec<_> = store
                    .classes
                    .iter()
                    .copied()
                    .filter(|&id| allowed[id])
                    .map(|id| FieldValue::Int(id as i64))
                    .collect();
                assert!(!ids.is_empty());
                (store, Filter::In("acl_class".into(), ids))
            })
            .collect();
        for (store, filter) in &stores {
            assert!(doc_vectors::search_namespace(
                &mgr,
                ORG_A,
                &store.key,
                VECTOR_NAMESPACE,
                &probes[0].query,
                None,
                &[],
                K,
                Some(filter),
                Some(&[]),
                &output,
                false,
            )
            .unwrap()
            .hits
            .is_empty());
            empty_checks += 1;
        }
        for probe in probes {
            let mut ranked = Vec::new();
            let mut seen = HashSet::new();
            let mut elapsed = Duration::ZERO;
            for (store, filter) in &stores {
                let start = Instant::now();
                // Search::read requests twice its 50-hit ranking limit.
                let mut raw = doc_vectors::search_namespace(
                    &mgr,
                    ORG_A,
                    &store.key,
                    VECTOR_NAMESPACE,
                    &probe.query,
                    None,
                    &[],
                    100,
                    Some(filter),
                    None,
                    &output,
                    false,
                )
                .unwrap();
                elapsed += start.elapsed();
                for hit in &mut raw.hits {
                    let i = corpus.positions[&hit.ref_id];
                    let doc = &corpus.docs[i];
                    assert!(
                        doc.visible(user),
                        "{profile}/{layout}: unauthorized row {user}/{i}"
                    );
                    assert!(store.classes.contains(&doc.class) && hit.score.is_finite());
                    assert!(seen.insert(i), "duplicate fragment {i}");
                    let fields = doc.fields();
                    assert_eq!(hit.fields.len(), fields.len());
                    assert!(fields.iter().all(|field| hit.fields.contains(field)));
                    hit.ref_id = i as u64;
                    hit.fields = Vec::new();
                }
                ranked.push(raw);
            }
            metrics[usize::from(probe.target.is_none())].record(probe, ranked, elapsed);
        }
        if let Some(local) = private {
            mgr.invalidate_addon(&local.key);
        }
    }
    assert_eq!(indexed, corpus.docs.len());
    metrics[0].report(profile, layout, "marker");
    metrics[1].report(profile, layout, "near_hidden");
    eprintln!(
        "N5_VECTOR {}",
        json!({
            "profile": profile, "layout": layout, "indexed": indexed, "empty_checks": empty_checks,
            "build_s": build.as_secs_f64(), "elapsed_s": started.elapsed().as_secs_f64(),
        })
    );
}

#[test]
#[ignore = "N5 corpus, 200,000 passages. Run one NOTES_N5_PROFILE in isolation."]
fn n5_acl_recall() {
    let profile = std::env::var("NOTES_N5_PROFILE").expect("private, mixed, narrow or full");
    let (visible, personal) = match profile.as_str() {
        "private" => (1000, 1000),
        "mixed" => (5800, 800),
        "narrow" => (2000, 0),
        "full" => (200000, 0),
        _ => panic!("unknown profile {profile}"),
    };
    let started = Instant::now();
    let corpus = Corpus::read(&profile);
    assert_eq!(
        corpus.docs.iter().filter(|doc| doc.private).count(),
        USERS * personal
    );
    let scan = Instant::now();
    let units: Vec<_> = corpus.docs.iter().map(|doc| unit(doc.vector)).collect();
    let queries: Vec<_> = (0..USERS)
        .map(|user| probes(&corpus, &units, user, visible))
        .collect();
    drop(units);
    eprintln!(
        "N5_VECTOR {}",
        json!({
            "profile": profile, "sha256": CORPUS_SHA256, "users": USERS, "visible": visible,
            "classes": corpus.classes.len(), "synthetic": "marker-sha256-i32le-unit", "dim": DIM,
            "full_scan_s": scan.elapsed().as_secs_f64(), "preparation_s": started.elapsed().as_secs_f64(),
        })
    );
    measure(&corpus, &queries, &profile, false);
    if personal > 0 {
        measure(&corpus, &queries, &profile, true);
    }
}
