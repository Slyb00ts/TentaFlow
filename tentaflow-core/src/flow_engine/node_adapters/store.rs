// =============================================================================
// Plik: flow_engine/node_adapters/store.rs
// Opis: StoreNodeAdapter - zapis chunków z embeddingami do przestrzeni wektorowej
//       (ctx.vectors), scoped do (org, addon_instance, namespace). Odtwarza
//       transakcyjny cleanup z addona RAG: cleanup-then-reingest (kasuje stare
//       wektory dokumentu PRZED zapisem) + cleanup-on-failure (kasuje wszystko
//       co już zapisał, gdy któryś chunk padnie). Bez modelu.
// =============================================================================

use anyhow::{anyhow, Result};
use async_trait::async_trait;

use crate::flow_engine::envelope::{FlowEnvelope, FlowValue, NodeInput};
use crate::flow_engine::node_adapter::{ExecutionContext, NodeAdapter, PortSpec};
use crate::flow_engine::types::{FlowDataType, FlowNode};
use crate::services::vector::backend::{Field, FieldSpec, Metric, UpsertItem};
use tentaflow_sdk_spec::{FieldType, FieldValue};

const NODE_TYPE: &str = "store";

/// Envelope key listing the indexes a run is asked to (re)build. Without
/// `"dense"` in it (a TentaGraf build of files indexed earlier) the block does
/// not write: it checks that the index already holds exactly these fragments
/// and passes them on, and only a mismatch makes it write the document again.
pub const META_INDEX_TARGETS: &str = "rag_index_targets";

/// Pojedynczy chunk przygotowany do zapisu: deterministyczny ref_id (z doc_id +
/// chunk_index) + wektor + tekst.
struct PreparedChunk {
    ref_id: u64,
    chunk_index: u64,
    vector: Vec<f32>,
    text: String,
    /// Human-readable position within the source ("s. 3", "l. 10–42"). Per-chunk,
    /// bo w jednym dokumencie kazdy chunk siedzi gdzie indziej.
    location: Option<String>,
}

pub struct StoreNodeAdapter;

impl StoreNodeAdapter {
    pub fn new() -> Self {
        Self
    }

    fn pick_namespace(node: &FlowNode) -> Result<String> {
        node.config
            .get("namespace")
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())
            .map(|s| s.to_string())
            .ok_or_else(|| anyhow!("store: brak wymaganego 'namespace' w node.config"))
    }

    fn pick_metric(node: &FlowNode) -> Result<Metric> {
        match node.config.get("metric").and_then(|v| v.as_str()) {
            None => Ok(Metric::Cosine),
            Some(s) => Metric::parse(s)
                .ok_or_else(|| anyhow!("store: nieznana metryka '{s}' (cosine|euclidean|dot)")),
        }
    }

    /// doc_id z node.config albo z envelope.meta["doc_id"]/["collection_id"
    /// kontekstu]. To klucz tożsamości dokumentu - po nim robimy
    /// cleanup-then-reingest. Brak → błąd (bez doc_id nie ma stabilnego
    /// re-ingestu ani izolacji per-dokument).
    fn pick_doc_id(node: &FlowNode, envelope: &FlowEnvelope) -> Result<String> {
        if let Some(d) = node
            .config
            .get("doc_id")
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())
        {
            return Ok(d.to_string());
        }
        if let Some(d) = envelope
            .meta
            .get("doc_id")
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())
        {
            return Ok(d.to_string());
        }
        Err(anyhow!(
            "store: brak 'doc_id' (node.config ani envelope.meta) - wymagany do \
             cleanup-then-reingest i izolacji per-dokument"
        ))
    }

    /// Opcjonalne pole per-DOKUMENT z node.config, z fallbackiem na envelope.meta.
    /// Wzorzec `collection_id`: wartosc jest taka sama dla wszystkich chunkow, wiec
    /// nie ma sensu powtarzac jej w kazdym elemencie `chunks`.
    fn pick_doc_field(node: &FlowNode, envelope: &FlowEnvelope, key: &str) -> Option<String> {
        node.config
            .get(key)
            .and_then(|v| v.as_str())
            .or_else(|| envelope.meta.get(key).and_then(|v| v.as_str()))
            .filter(|s| !s.is_empty())
            .map(|s| s.to_string())
    }

    /// Parsuje wejściowe chunki+embeddingi z payloadu Json. Akceptujemy
    /// `{chunks:[{index,text,embedding|vector:[f32]}]}` - upstream embed dokłada
    /// wektor do każdego chunka. WALIDACJA-PRZED-ZAPISEM: wszystkie chunki
    /// parsujemy i sprawdzamy PRZED jakimkolwiek zapisem (zły chunk w batchu → nic
    /// nie zapisane, jak w vector.rs::op_upsert).
    fn parse_chunks(envelope: &FlowEnvelope, doc_id: &str) -> Result<Vec<PreparedChunk>> {
        let obj = match &envelope.payload {
            FlowValue::Json(v) => v,
            other => {
                return Err(anyhow!(
                    "store: payload musi być Json{{chunks:[...]}}, dostał {}",
                    other.kind()
                ))
            }
        };
        let items = obj
            .get("chunks")
            .and_then(|v| v.as_array())
            .ok_or_else(|| anyhow!("store: payload Json bez 'chunks' (tablica)"))?;
        if items.is_empty() {
            return Err(anyhow!("store: pusta lista 'chunks'"));
        }

        let mut prepared = Vec::with_capacity(items.len());
        let mut dim: Option<usize> = None;
        for (i, item) in items.iter().enumerate() {
            let chunk_index = item
                .get("index")
                .and_then(|v| v.as_u64())
                .unwrap_or(i as u64);
            let text = item
                .get("text")
                .and_then(|v| v.as_str())
                .ok_or_else(|| anyhow!("store: chunk[{i}] brak 'text'"))?
                .to_string();
            let vector_raw = item
                .get("embedding")
                .or_else(|| item.get("vector"))
                .and_then(|v| v.as_array())
                .ok_or_else(|| {
                    anyhow!("store: chunk[{i}] brak 'embedding'/'vector' (upstream embed musi dołożyć wektor)")
                })?;
            let vector: Vec<f32> = vector_raw
                .iter()
                .enumerate()
                .map(|(j, v)| {
                    v.as_f64()
                        .map(|f| f as f32)
                        .ok_or_else(|| anyhow!("store: chunk[{i}] embedding[{j}] nie jest liczbą"))
                })
                .collect::<Result<_>>()?;
            if vector.is_empty() {
                return Err(anyhow!("store: chunk[{i}] embedding jest pusty"));
            }
            match dim {
                None => dim = Some(vector.len()),
                Some(d) if d != vector.len() => {
                    return Err(anyhow!(
                        "store: chunk[{i}] dim {} != dim {d} wcześniejszych chunków",
                        vector.len()
                    ))
                }
                Some(_) => {}
            }
            let location = item
                .get("location")
                .and_then(|v| v.as_str())
                .filter(|s| !s.is_empty())
                .map(|s| s.to_string());
            prepared.push(PreparedChunk {
                ref_id: crate::services::vector::doc_vectors::ref_id_for(doc_id, chunk_index),
                chunk_index,
                vector,
                text,
                location,
            });
        }
        Ok(prepared)
    }
}

impl Default for StoreNodeAdapter {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait]
impl NodeAdapter for StoreNodeAdapter {
    fn node_type(&self) -> &str {
        NODE_TYPE
    }

    fn input_ports(&self) -> Vec<PortSpec> {
        vec![PortSpec::new("in", FlowDataType::Json)]
    }

    fn output_ports(&self) -> Vec<PortSpec> {
        vec![PortSpec::new("full", FlowDataType::Json)]
    }

    async fn execute(
        &self,
        node: &FlowNode,
        inputs: &[NodeInput],
        ctx: &ExecutionContext,
    ) -> Result<FlowEnvelope> {
        let input = inputs
            .first()
            .ok_or_else(|| anyhow!("store: brak krawędzi wejściowej"))?;
        let envelope = &input.envelope;

        let target = ctx.storage_scope("store")?;
        // A read-only source (a chat) must not be written, and nothing may be
        // withdrawn from it either, so the check comes before any change.
        target.require_write("store")?;
        let org = target.org_id.clone();
        let addon = target.scope.as_str();
        let namespace = Self::pick_namespace(node)?;
        let metric = Self::pick_metric(node)?;
        let doc_id = Self::pick_doc_id(node, envelope)?;
        let collection_id = Self::pick_doc_field(node, envelope, "collection_id");
        // Metadane zrodla (Projekty): bez nich cytaty w czacie projektowym trafiaja
        // na puste nazwe zrodla i pusta sciezke - `knowledge::search` czyta
        // dokladnie te trzy pola.
        let source_id = Self::pick_doc_field(node, envelope, "source_id");
        let path = Self::pick_doc_field(node, envelope, "path");

        // Faza 1: pełna walidacja chunków PRZED jakimkolwiek zapisem.
        let prepared = Self::parse_chunks(envelope, &doc_id)?;
        let dim = prepared[0].vector.len() as u32;

        let verify_only = envelope
            .meta
            .get(META_INDEX_TARGETS)
            .and_then(|v| v.as_array())
            .is_some_and(|targets| !targets.iter().any(|t| t.as_str() == Some("dense")));
        if verify_only {
            let stored = match ctx.vectors.get(&org, addon, &namespace) {
                Ok(backend) => {
                    let expected: Vec<_> = prepared
                        .iter()
                        .map(|c| crate::services::vector::doc_vectors::ExpectedFragment {
                            index: c.chunk_index,
                            text: &c.text,
                            vector: &c.vector,
                        })
                        .collect();
                    crate::services::vector::doc_vectors::document_matches(
                        &*backend, &doc_id, &expected,
                    )
                    .map_err(|e| anyhow!("store: verifying the stored document: {e}"))?
                }
                Err(crate::services::vector::error::VectorError::NamespaceNotFound { .. }) => false,
                Err(e) => return Err(anyhow!("store: verifying the stored document: {e}")),
            };
            if stored {
                return Ok(Self::answer(envelope, &namespace, &doc_id, &prepared, 0, false));
            }
        }

        // Schema pól metadanych: doc_id, chunk_index, text zawsze; collection_id,
        // source_id, path i location gdy caller je poda. Te same nazwy czyta
        // retrieval - vector.rs (citations_from_hits / merge_collection_filter) oraz
        // project_studio::knowledge::search, ktory z source_id/path/location buduje
        // cytat w czacie projektowym.
        let mut field_specs = vec![
            FieldSpec {
                name: "doc_id".to_string(),
                field_type: FieldType::Str,
                indexed: true,
            },
            FieldSpec {
                name: "chunk_index".to_string(),
                field_type: FieldType::Int,
                indexed: true,
            },
            FieldSpec {
                name: "text".to_string(),
                field_type: FieldType::Str,
                indexed: false,
            },
        ];
        if collection_id.is_some() {
            field_specs.push(FieldSpec {
                name: "collection_id".to_string(),
                field_type: FieldType::Str,
                indexed: true,
            });
        }
        // Pola opcjonalne deklarujemy tylko gdy caller je poda - zapisany schemat
        // przestrzeni jest nadrzedny przy ponownym otwarciu, wiec przestrzenie
        // addona (bez tych pol) i projektu (z nimi) nie wchodza sobie w droge.
        if source_id.is_some() {
            field_specs.push(FieldSpec {
                name: "source_id".to_string(),
                field_type: FieldType::Str,
                indexed: true,
            });
        }
        if path.is_some() {
            field_specs.push(FieldSpec {
                name: "path".to_string(),
                field_type: FieldType::Str,
                indexed: false,
            });
        }
        if prepared.iter().any(|c| c.location.is_some()) {
            field_specs.push(FieldSpec {
                name: "location".to_string(),
                field_type: FieldType::Str,
                indexed: false,
            });
        }

        // Cleanup-then-reingest: skasuj WSZYSTKIE stare wektory tego dokumentu
        // PRZED zapisem nowych. Re-ingest tego samego doc_id ze ZMIENIONĄ liczbą
        // chunków zostawiłby orphany (stare chunki o wyższym indeksie), gdyby nie
        // ten krok - deterministyczny ref_id nadpisuje tylko chunki o tym samym
        // indeksie. Szukamy istniejących wektorów po filtrze doc_id i kasujemy je.
        // Namespace może jeszcze nie istnieć (pierwszy ingest) - NamespaceNotFound
        // traktujemy jako „nic do sprzątania", nie błąd.
        match ctx.vectors.get(&org, addon, &namespace) {
            Ok(backend) => crate::services::vector::doc_vectors::delete_doc_vectors(
                &*backend,
                &doc_id,
                Some(&prepared[0].vector),
            )
            .map_err(|e| anyhow!("store: cleanup-then-reingest: {e}"))?,
            Err(crate::services::vector::error::VectorError::NamespaceNotFound { .. }) => {
                // Pierwszy ingest do tej przestrzeni - nic do sprzątania.
            }
            Err(e) => return Err(anyhow!("store: cleanup-then-reingest: {e}")),
        }

        // Word search rides on sparse vectors, and a collection either has the
        // sparse field from its creation or never. A namespace made before word
        // search existed is replaced the moment it holds nothing (its last
        // document was just withdrawn above); while other documents live in it,
        // this one is stored the old way and found by meaning only.
        let lexical = node
            .config
            .get("lexical")
            .and_then(|v| v.as_bool())
            .unwrap_or(true);
        let sparse = match ctx
            .vectors
            .stores_sparse(&org, addon, &namespace)
            .map_err(|e| anyhow!("store: {e}"))?
        {
            Some(stored) if stored == lexical => stored,
            Some(stored) => {
                let empty = ctx
                    .vectors
                    .get(&org, addon, &namespace)
                    .map(|backend| backend.count() == 0)
                    .map_err(|e| anyhow!("store: {e}"))?;
                if empty {
                    ctx.vectors
                        .delete_namespace(&org, addon, &namespace)
                        .map_err(|e| anyhow!("store: recreating the namespace: {e}"))?;
                    lexical
                } else {
                    stored
                }
            }
            None => lexical,
        };
        let word_vectors = if sparse {
            let texts: Vec<&str> = prepared.iter().map(|chunk| chunk.text.as_str()).collect();
            crate::services::vector::lexical::encode_passages(&texts)
        } else {
            Vec::new()
        };

        // Faza 2: zapis. Cały dokument idzie JEDNYM batched upsertem - zvec buduje
        // graf HNSW znacznie taniej z N doków naraz niż z N pojedynczych insertów
        // (pojedyncze insert+flush per chunk to anty-wzorzec: ~100-150 s na
        // dokument). Metadane chunków budujemy z wyprzedzeniem (muszą przeżyć
        // pożyczające je `UpsertItem`), wektory pożyczamy wprost z `prepared`.
        let mut fields_per_chunk: Vec<Vec<Field>> = Vec::with_capacity(prepared.len());
        for chunk in &prepared {
            let mut field_values = vec![
                Field {
                    name: "doc_id".to_string(),
                    value: FieldValue::Str(doc_id.clone()),
                },
                Field {
                    name: "chunk_index".to_string(),
                    value: FieldValue::Int(chunk.chunk_index as i64),
                },
                Field {
                    name: "text".to_string(),
                    value: FieldValue::Str(chunk.text.clone()),
                },
            ];
            if let Some(cid) = &collection_id {
                field_values.push(Field {
                    name: "collection_id".to_string(),
                    value: FieldValue::Str(cid.clone()),
                });
            }
            if let Some(sid) = &source_id {
                field_values.push(Field {
                    name: "source_id".to_string(),
                    value: FieldValue::Str(sid.clone()),
                });
            }
            if let Some(p) = &path {
                field_values.push(Field {
                    name: "path".to_string(),
                    value: FieldValue::Str(p.clone()),
                });
            }
            if let Some(loc) = &chunk.location {
                field_values.push(Field {
                    name: "location".to_string(),
                    value: FieldValue::Str(loc.clone()),
                });
            }
            fields_per_chunk.push(field_values);
        }

        let items: Vec<UpsertItem<'_>> = prepared
            .iter()
            .zip(fields_per_chunk.iter())
            .enumerate()
            .map(|(position, (chunk, fields))| UpsertItem {
                ref_id: chunk.ref_id,
                vector: &chunk.vector,
                fields: fields.as_slice(),
                sparse: word_vectors.get(position),
            })
            .collect();

        if let Err(e) = ctx.vectors.upsert_batch_with_quota(
            &org,
            addon,
            &namespace,
            dim,
            metric,
            &field_specs,
            sparse,
            &items,
            target.vectors_home().as_deref(),
        ) {
            // Cleanup-on-failure: batch jest transakcyjny po stronie quoty i
            // robi jeden insert, ale gdyby częściowo zapisał (błąd backendu po
            // wstawieniu części doków), kasujemy wszystkie ref_id dokumentu -
            // zero częściowego ingestu (lustro run_ingest_pipeline z addona).
            let all_refs: Vec<u64> = prepared.iter().map(|c| c.ref_id).collect();
            let cleanup_err = Self::rollback(ctx, &org, addon, &namespace, &all_refs);
            return match cleanup_err {
                Some(ce) => Err(anyhow!(
                    "store: batch upsert dokumentu nieudany: {e}; dodatkowo cleanup nieudany: {ce}"
                )),
                None => Err(anyhow!("store: batch upsert dokumentu nieudany: {e}")),
            };
        }

        Ok(Self::answer(
            envelope,
            &namespace,
            &doc_id,
            &prepared,
            prepared.len(),
            verify_only,
        ))
    }
}

impl StoreNodeAdapter {
    /// The block's output: the report `flow_outcome_to_ingest_response` reads,
    /// plus every stored fragment with its `ref_id` and vector for the
    /// TentaGraf branch, which must key its passages exactly as this index.
    /// `dense_rewritten` = a verification found the stored document out of
    /// date and it was written again.
    fn answer(
        envelope: &FlowEnvelope,
        namespace: &str,
        doc_id: &str,
        prepared: &[PreparedChunk],
        written: usize,
        dense_rewritten: bool,
    ) -> FlowEnvelope {
        // Markdown rekonstrukcji do raportu. Tekstów chunków NIE przepychamy przez
        // ABI (cap 8 MiB → PayloadTooLarge na dużym dokumencie): addon czyta je z
        // przestrzeni wektorowej `passages` po `doc_id`.
        let markdown = prepared
            .iter()
            .map(|c| c.text.as_str())
            .collect::<Vec<_>>()
            .join("\n\n");

        // page_count: ustawia go `pdf_rasterize` w meta (`pdf_page_count`) i
        // przenosi przez vision_parse_pages -> document_merge -> combine -> chunk
        // -> embed -> store (każdy klonuje base envelope). store, jako terminalny
        // węzeł, przepisuje go do finalnego JSON, by `flow_outcome_to_ingest_response`
        // zwrócił REALNĄ liczbę stron zamiast defaultu 1. Brak meta (obraz/office/
        // tekst - pojedyncza "strona") = mapper defaultuje na 1.
        let page_count = envelope
            .meta
            .get("pdf_page_count")
            .and_then(|v| v.as_u64())
            .filter(|n| *n > 0);

        let fragments: Vec<serde_json::Value> = prepared
            .iter()
            .map(|c| {
                serde_json::json!({
                    "index": c.chunk_index,
                    "ref_id": c.ref_id,
                    "text": c.text,
                    "embedding": c.vector,
                })
            })
            .collect();
        let mut payload = serde_json::json!({
            "op": "store",
            "namespace": namespace,
            "doc_id": doc_id,
            "written": written,
            "markdown": markdown,
            "chunks": prepared.len(),
            "dense_rewritten": dense_rewritten,
            "fragments": fragments,
        });
        if let Some(pc) = page_count {
            payload["page_count"] = serde_json::json!(pc);
        }

        let mut out = envelope.clone();
        out.payload = FlowValue::Json(payload);
        out.meta.insert(
            "stored_chunks".to_string(),
            serde_json::json!(prepared.len()),
        );
        out
    }

    /// Kasuje listę ref_id z przestrzeni (cleanup-on-failure). Zwraca `Some(msg)`
    /// gdy KTÓRYKOLWIEK delete padł - caller doklei to do błędu ingestu.
    fn rollback(
        ctx: &ExecutionContext,
        org: &str,
        addon: &str,
        namespace: &str,
        refs: &[u64],
    ) -> Option<String> {
        if refs.is_empty() {
            return None;
        }
        let backend = match ctx.vectors.get(org, addon, namespace) {
            Ok(b) => b,
            Err(e) => return Some(format!("backend niedostępny do rollbacku: {e}")),
        };
        crate::services::vector::doc_vectors::rollback_refs(&*backend, refs)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::flow_engine::node_adapter::test_support::{stub_ctx, stub_vectors};
    use serde_json::json;
    use std::sync::Arc;
    use tentaflow_sdk_spec::Filter;

    fn node(config: serde_json::Value) -> FlowNode {
        FlowNode {
            id: "store-1".into(),
            node_type: NODE_TYPE.into(),
            config,
            position: None,
            label: None,
            region: None,
        }
    }

    fn addon_ctx(
        addon: &str,
        org: &str,
        vectors: Arc<crate::services::vector::NamespaceManager>,
    ) -> ExecutionContext {
        let mut ctx = stub_ctx();
        ctx.addon_id = Some(addon.to_string());
        ctx.org_id = Some(org.to_string());
        ctx.vectors = vectors;
        ctx
    }

    /// Buduje payload {chunks:[{index,text,embedding}]}.
    fn chunks_payload(chunks: &[(u64, &str, Vec<f32>)]) -> FlowValue {
        let arr: Vec<serde_json::Value> = chunks
            .iter()
            .map(|(i, t, v)| json!({"index": i, "text": t, "embedding": v}))
            .collect();
        FlowValue::Json(json!({ "chunks": arr }))
    }

    fn input(payload: FlowValue, meta: serde_json::Value) -> NodeInput {
        let mut env = FlowEnvelope::empty();
        env.payload = payload;
        if let Some(obj) = meta.as_object() {
            for (k, v) in obj {
                env.meta.insert(k.clone(), v.clone());
            }
        }
        NodeInput {
            from_node_id: "embed".into(),
            from_port: "full".into(),
            envelope: Arc::new(env),
        }
    }

    fn payload_field<'a>(out: &'a FlowEnvelope, key: &str) -> &'a serde_json::Value {
        match &out.payload {
            FlowValue::Json(v) => &v[key],
            other => panic!("expected Json, got {other:?}"),
        }
    }

    /// The TentaGraf branch keys its passages by the `ref_id` of this index and
    /// reuses the vectors, so `store` hands both on for every fragment.
    #[tokio::test]
    async fn stored_fragments_are_passed_on_with_their_keys_and_vectors() {
        let ctx = addon_ctx("inst-f", "org-1", stub_vectors());
        let out = StoreNodeAdapter::new()
            .execute(
                &node(json!({"namespace": "passages", "doc_id": "docF"})),
                &[input(
                    chunks_payload(&[
                        (0, "pasaz 0", vec![1.0, 0.0, 0.0]),
                        (1, "pasaz 1", vec![0.0, 1.0, 0.0]),
                    ]),
                    json!({}),
                )],
                &ctx,
            )
            .await
            .unwrap();
        let fragments = payload_field(&out, "fragments").as_array().unwrap().clone();
        assert_eq!(fragments.len(), 2);
        for (i, fragment) in fragments.iter().enumerate() {
            assert_eq!(fragment["index"], i as u64);
            assert_eq!(
                fragment["ref_id"].as_u64(),
                Some(crate::services::vector::doc_vectors::ref_id_for("docF", i as u64))
            );
            assert_eq!(fragment["text"], format!("pasaz {i}"));
            assert_eq!(fragment["embedding"].as_array().unwrap().len(), 3);
        }
        assert_eq!(payload_field(&out, "dense_rewritten"), &json!(false));
    }

    /// A TentaGraf build of an indexed file asks for no dense index: `store`
    /// verifies what is stored and writes nothing when it matches, and writes
    /// the document again (and says so) when the chunker's fragments changed.
    #[tokio::test]
    async fn a_graph_only_run_verifies_the_stored_fragments() {
        let vectors = stub_vectors();
        let ctx = addon_ctx("inst-v", "org-1", vectors.clone());
        let store = StoreNodeAdapter::new();
        let config = json!({"namespace": "passages", "doc_id": "docV", "lexical": false});
        let original = || {
            chunks_payload(&[
                (0, "pierwszy fragment", vec![1.0, 0.0, 0.0]),
                (1, "drugi fragment", vec![0.0, 1.0, 0.0]),
            ])
        };
        store
            .execute(&node(config.clone()), &[input(original(), json!({}))], &ctx)
            .await
            .unwrap();
        let graph_only = json!({ (META_INDEX_TARGETS): ["tentagraf"] });

        let same = store
            .execute(&node(config.clone()), &[input(original(), graph_only.clone())], &ctx)
            .await
            .unwrap();
        assert_eq!(payload_field(&same, "written"), &json!(0), "nothing is written");
        assert_eq!(payload_field(&same, "dense_rewritten"), &json!(false));
        assert_eq!(payload_field(&same, "fragments").as_array().unwrap().len(), 2);

        let changed = store
            .execute(
                &node(config.clone()),
                &[input(
                    chunks_payload(&[
                        (0, "pierwszy fragment", vec![1.0, 0.0, 0.0]),
                        (1, "drugi fragment po zmianie", vec![0.0, 1.0, 0.0]),
                        (2, "trzeci fragment", vec![0.0, 0.0, 1.0]),
                    ]),
                    graph_only,
                )],
                &ctx,
            )
            .await
            .unwrap();
        assert_eq!(payload_field(&changed, "written"), &json!(3));
        assert_eq!(payload_field(&changed, "dense_rewritten"), &json!(true));
        let backend = vectors.get("org-1", "inst-v", "passages").expect("namespace");
        assert_eq!(backend.count(), 3, "the document was written again");
    }

    #[tokio::test]
    async fn stores_chunks_and_reports_count() {
        let v = stub_vectors();
        let ctx = addon_ctx("inst-a", "org-1", v);
        let out = StoreNodeAdapter::new()
            .execute(
                &node(json!({"namespace": "passages", "doc_id": "docA"})),
                &[input(
                    chunks_payload(&[
                        (0, "pasaz 0", vec![1.0, 0.0, 0.0]),
                        (1, "pasaz 1", vec![0.0, 1.0, 0.0]),
                    ]),
                    json!({}),
                )],
                &ctx,
            )
            .await
            .unwrap();
        let written = match &out.payload {
            FlowValue::Json(v) => v.get("written").and_then(|n| n.as_u64()).unwrap(),
            other => panic!("expected Json, got {other:?}"),
        };
        assert_eq!(written, 2);
        assert_eq!(
            out.meta.get("stored_chunks").and_then(|n| n.as_u64()),
            Some(2)
        );
    }

    /// Metadane źródła (`source_id`/`path`/`location`) muszą realnie trafić na
    /// wektor. `project_studio::knowledge::search` czyta dokładnie te trzy pola i
    /// buduje z nich cytat - gdyby węzeł ich nie zapisywał, czat projektowy
    /// pokazywałby puste nazwy źródeł, nie zgłaszając żadnego błędu.
    #[tokio::test]
    async fn source_metadata_is_written_to_the_vector() {
        let v = stub_vectors();
        let home = tempfile::tempdir().expect("tempdir");
        let ctx = knowledge_ctx(
            crate::services::knowledge::KnowledgeAccess::Write,
            home.path(),
            v.clone(),
        );
        let store = StoreNodeAdapter::new();

        let payload = FlowValue::Json(json!({"chunks": [
            {"index": 0, "text": "a", "embedding": [1.0, 0.0, 0.0], "location": "s. 3"},
        ]}));
        store
            .execute(
                &node(json!({"namespace": "p", "doc_id": "file-1"})),
                &[input(
                    payload,
                    json!({"source_id": "src-9", "path": "docs/readme.md"}),
                )],
                &ctx,
            )
            .await
            .unwrap();

        let backend = ctx.vectors.get("org-1", "ps-p-1", "p").unwrap();
        let out: Vec<String> = ["source_id", "path", "location"]
            .iter()
            .map(|s| s.to_string())
            .collect();
        let hits = backend.search(&[1.0, 0.0, 0.0], 10, None, &out).unwrap();
        assert_eq!(hits.len(), 1);
        let got: std::collections::HashMap<String, String> = hits[0]
            .fields
            .iter()
            .filter_map(|f| match &f.value {
                FieldValue::Str(s) => Some((f.name.clone(), s.clone())),
                _ => None,
            })
            .collect();
        assert_eq!(got.get("source_id").map(String::as_str), Some("src-9"));
        assert_eq!(got.get("path").map(String::as_str), Some("docs/readme.md"));
        assert_eq!(got.get("location").map(String::as_str), Some("s. 3"));
    }

    /// Wołający, który tych pól nie podaje (addon RAG), nie dostaje ich w
    /// schemacie - przestrzenie obu właścicieli zostają takie, jakie były.
    #[tokio::test]
    async fn optional_fields_stay_absent_when_not_supplied() {
        let v = stub_vectors();
        let ctx = addon_ctx("inst-a", "org-1", v.clone());
        let store = StoreNodeAdapter::new();
        store
            .execute(
                &node(json!({"namespace": "p", "doc_id": "docA"})),
                &[input(
                    chunks_payload(&[(0, "a", vec![1.0, 0.0, 0.0])]),
                    json!({}),
                )],
                &ctx,
            )
            .await
            .unwrap();
        let backend = ctx.vectors.get("org-1", "inst-a", "p").unwrap();
        // Zapisany chunk jest wyszukiwalny...
        assert_eq!(
            backend
                .search(&[1.0, 0.0, 0.0], 10, None, &[])
                .unwrap()
                .len(),
            1
        );
        // ...ale przestrzen NIE ma pol projektowych: backend odrzuca zapytanie o
        // pole spoza schematu, wiec to twardszy dowod niz pusta wartosc w wyniku.
        let err = backend
            .search(&[1.0, 0.0, 0.0], 10, None, &["source_id".to_string()])
            .expect_err("pole spoza schematu musi byc odrzucone");
        assert!(
            format!("{err}").contains("source_id"),
            "nieoczekiwany blad: {err}"
        );
    }

    /// Cleanup-then-reingest: drugi ingest tego samego doc_id z MNIEJSZĄ liczbą
    /// chunków nie zostawia orphanów (stary chunk index=1 ma zniknąć).
    #[tokio::test]
    async fn reingest_removes_orphan_chunks() {
        let v = stub_vectors();
        let ctx = addon_ctx("inst-a", "org-1", v);
        let store = StoreNodeAdapter::new();

        // Pierwszy ingest: 3 chunki.
        store
            .execute(
                &node(json!({"namespace": "p", "doc_id": "docA"})),
                &[input(
                    chunks_payload(&[
                        (0, "a", vec![1.0, 0.0, 0.0]),
                        (1, "b", vec![0.0, 1.0, 0.0]),
                        (2, "c", vec![0.0, 0.0, 1.0]),
                    ]),
                    json!({}),
                )],
                &ctx,
            )
            .await
            .unwrap();

        // Re-ingest: tylko 1 chunk. Stare chunki 1 i 2 muszą zniknąć.
        store
            .execute(
                &node(json!({"namespace": "p", "doc_id": "docA"})),
                &[input(
                    chunks_payload(&[(0, "a2", vec![1.0, 0.0, 0.0])]),
                    json!({}),
                )],
                &ctx,
            )
            .await
            .unwrap();

        // Przestrzeń ma dokładnie 1 wektor doc_id=docA.
        let backend = ctx.vectors.get("org-1", "inst-a", "p").unwrap();
        let filter = Filter::Eq("doc_id".to_string(), FieldValue::Str("docA".into()));
        let hits = backend
            .search(&[1.0, 0.0, 0.0], 100, Some(&filter), &["text".to_string()])
            .unwrap();
        assert_eq!(hits.len(), 1, "re-ingest nie zostawia orphanów");
        let text = hits[0]
            .fields
            .iter()
            .find(|f| f.name == "text")
            .map(|f| match &f.value {
                FieldValue::Str(s) => s.clone(),
                _ => String::new(),
            })
            .unwrap();
        assert_eq!(text, "a2", "zostaje nowy chunk, nie stary");
    }

    #[tokio::test]
    async fn doc_id_from_meta_when_config_absent() {
        let v = stub_vectors();
        let ctx = addon_ctx("inst-a", "org-1", v);
        let out = StoreNodeAdapter::new()
            .execute(
                &node(json!({"namespace": "p"})),
                &[input(
                    chunks_payload(&[(0, "x", vec![1.0, 0.0])]),
                    json!({"doc_id": "from-meta"}),
                )],
                &ctx,
            )
            .await
            .unwrap();
        let doc = match &out.payload {
            FlowValue::Json(v) => v
                .get("doc_id")
                .and_then(|d| d.as_str())
                .unwrap()
                .to_string(),
            _ => panic!("expected Json"),
        };
        assert_eq!(doc, "from-meta");
    }

    #[tokio::test]
    async fn missing_doc_id_is_error() {
        let v = stub_vectors();
        let ctx = addon_ctx("inst-a", "org-1", v);
        let err = StoreNodeAdapter::new()
            .execute(
                &node(json!({"namespace": "p"})),
                &[input(
                    chunks_payload(&[(0, "x", vec![1.0, 0.0])]),
                    json!({}),
                )],
                &ctx,
            )
            .await
            .unwrap_err();
        assert!(err.to_string().contains("doc_id"), "{err}");
    }

    #[tokio::test]
    async fn missing_embedding_in_chunk_is_error_writes_nothing() {
        let v = stub_vectors();
        let ctx = addon_ctx("inst-a", "org-1", v);
        // Drugi chunk bez embeddingu → cały batch odrzucony przed zapisem.
        let payload = FlowValue::Json(json!({"chunks": [
            {"index": 0, "text": "a", "embedding": [1.0, 0.0]},
            {"index": 1, "text": "b"},
        ]}));
        let err = StoreNodeAdapter::new()
            .execute(
                &node(json!({"namespace": "p", "doc_id": "docA"})),
                &[input(payload, json!({}))],
                &ctx,
            )
            .await
            .unwrap_err();
        assert!(err.to_string().contains("embedding"), "{err}");
        // Namespace nie powstał (walidacja przed zapisem) - search pada.
        assert!(ctx.vectors.get("org-1", "inst-a", "p").is_err());
    }

    #[tokio::test]
    async fn missing_addon_id_is_error() {
        let v = stub_vectors();
        let mut ctx = stub_ctx();
        ctx.vectors = v;
        let err = StoreNodeAdapter::new()
            .execute(
                &node(json!({"namespace": "p", "doc_id": "docA"})),
                &[input(
                    chunks_payload(&[(0, "x", vec![1.0, 0.0])]),
                    json!({}),
                )],
                &ctx,
            )
            .await
            .unwrap_err();
        assert!(err.to_string().contains("neither a knowledge source"), "{err}");
    }

    fn knowledge_ctx(
        access: crate::services::knowledge::KnowledgeAccess,
        home: &std::path::Path,
        vectors: Arc<crate::services::vector::NamespaceManager>,
    ) -> ExecutionContext {
        let mut ctx = stub_ctx();
        ctx.vectors = vectors;
        ctx.knowledge = Some(Arc::new(crate::services::knowledge::KnowledgeScope::for_test(
            "p-1", "org-1", home, access, None,
        )));
        ctx
    }

    /// A chat holds its source for reading: `store` refuses before touching
    /// anything, so the source's namespace is not even created.
    #[tokio::test]
    async fn a_read_only_source_is_never_written() {
        let home = tempfile::tempdir().expect("tempdir");
        let v = stub_vectors();
        let ctx = knowledge_ctx(crate::services::knowledge::KnowledgeAccess::Read, home.path(), v.clone());
        let err = StoreNodeAdapter::new()
            .execute(
                &node(json!({"namespace": "passages", "doc_id": "docA"})),
                &[input(chunks_payload(&[(0, "pasaz", vec![1.0, 0.0])]), json!({}))],
                &ctx,
            )
            .await
            .unwrap_err();
        assert!(err.to_string().contains("read-only"), "{err}");
        assert!(matches!(
            v.get("org-1", "ps-p-1", "passages"),
            Err(crate::services::vector::error::VectorError::NamespaceNotFound { .. })
        ));
        assert!(!home.path().join("vectors").exists());
    }

    /// An ingest holds its source for writing: the chunks land in the source's
    /// namespace, created under the source's own data home.
    #[tokio::test]
    async fn a_writable_source_is_written_under_its_data_home() {
        let home = tempfile::tempdir().expect("tempdir");
        let v = stub_vectors();
        let ctx = knowledge_ctx(crate::services::knowledge::KnowledgeAccess::Write, home.path(), v.clone());
        StoreNodeAdapter::new()
            .execute(
                &node(json!({"namespace": "passages", "doc_id": "docA"})),
                &[input(chunks_payload(&[(0, "pasaz", vec![1.0, 0.0])]), json!({}))],
                &ctx,
            )
            .await
            .expect("store into the bound source");
        let backend = v.get("org-1", "ps-p-1", "passages").expect("namespace of the source");
        assert!(backend.has_ref(crate::services::vector::doc_vectors::ref_id_for("docA", 0)));
        assert!(home.path().join("vectors").exists());
    }
}
