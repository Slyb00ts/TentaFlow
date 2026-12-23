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
use crate::services::vector::NamespaceLocation;
use tentaflow_sdk_spec::{FieldType, FieldValue};

pub const NODE_TYPE: &str = "store";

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
        let bound = target.knowledge.and_then(|scope| scope.addon_ingest());
        let doc_id = match bound {
            Some(doc) => {
                anyhow::ensure!(
                    namespace == crate::project_studio::ingest::VECTOR_NAMESPACE,
                    "invalid document namespace"
                );
                doc.doc_id.clone()
            }
            None => Self::pick_doc_id(node, envelope)?,
        };
        let collection_id = Self::pick_doc_field(node, envelope, "collection_id");
        // Metadane zrodla (Projekty): bez nich cytaty w czacie projektowym trafiaja
        // na puste nazwe zrodla i pusta sciezke - `knowledge::search` czyta
        // dokladnie te trzy pola.
        let source_id = Self::pick_doc_field(node, envelope, "source_id");
        let path = Self::pick_doc_field(node, envelope, "path");

        // Faza 1: pełna walidacja chunków PRZED jakimkolwiek zapisem.
        let prepared = Self::parse_chunks(envelope, &doc_id)?;
        let source = if let Some(scope) = target.knowledge.filter(|scope|
            scope.kind() == crate::services::knowledge::KnowledgeKind::Project
                && namespace == crate::project_studio::ingest::VECTOR_NAMESPACE)
        {
            // A flow may override document metadata. Only the authoritative binding can
            // associate a vector with a version in the project's inventory.
            let expected = crate::compliance::governance::catalog::asset_id(
                &org, "project_file", scope.source_id(), &doc_id,
            )?;
            let source = ctx.settle.lineage.lock().inputs.iter()
                .find(|input| input.asset_id == expected)
                .cloned()
                .ok_or_else(|| anyhow!("store: document has no bound version"))?;
            let (db, _) = ctx.evidence.as_ref().ok_or_else(|| anyhow!("store: evidence unavailable"))?;
            Some((db,source))
        } else {
            None
        };
        let bind = || -> Result<()> {
            if let Some((db,source)) = &source {
                crate::compliance::governance::passages::index(db, &org, source,
                    prepared.iter().map(|chunk| (chunk.chunk_index,chunk.text.as_str())))?;
            }
            Ok(())
        };
        // Only the bound document of the ingest is followed: `source` proves that `doc_id` is it.
        let writes = source
            .as_ref()
            .and(target.knowledge)
            .and_then(|scope| scope.index_writes());
        let dim = prepared[0].vector.len() as u32;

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
        if bound.is_some() {
            field_specs.push(FieldSpec {
                name: "acl_class".into(),
                field_type: FieldType::Int,
                indexed: true,
            });
        }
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
        let previous = match ctx.vectors.get(&org, addon, &namespace) {
            Ok(backend) => Some(backend),
            Err(crate::services::vector::error::VectorError::NamespaceNotFound { .. }) => None,
            Err(e) => return Err(anyhow!("store: cleanup-then-reingest: {e}")),
        };
        if let Some(writes) = writes {
            writes.begin()?;
        }
        if let Some(backend) = previous {
            crate::services::vector::doc_vectors::delete_doc_vectors(
                &*backend,
                &doc_id,
                Some(&prepared[0].vector),
            )
            .map_err(|e| anyhow!("store: cleanup-then-reingest: {e}"))?;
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
                        .delete_namespace(&org, addon, &namespace, NamespaceLocation::Registered)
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

        // One logical batch avoids a graph rebuild and flush per chunk.
        // The metadata must outlive the borrowed UpsertItems.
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
            if let Some(doc) = bound {
                field_values.push(Field {
                    name: "acl_class".into(),
                    value: FieldValue::Int(doc.class),
                });
            }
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
        ).map_err(anyhow::Error::from).and_then(|_| bind()) {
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

        if let Some(writes) = writes {
            writes.finish(prepared.len() as u32);
        }

        Ok(Self::answer(
            envelope,
            &namespace,
            &doc_id,
            &prepared,
            prepared.len(),
        ))
    }
}

/// What this block answered when it stored `fragments` of `doc_id` (index, text, vector), for a
/// run that starts behind it. Nothing is written now, and the answer says so.
pub(crate) fn stored_answer(
    envelope: &FlowEnvelope,
    doc_id: &str,
    fragments: impl IntoIterator<Item = (u64, String, Vec<f32>)>,
) -> FlowEnvelope {
    let prepared: Vec<_> = fragments
        .into_iter()
        .map(|(chunk_index, text, vector)| PreparedChunk {
            ref_id: crate::services::vector::doc_vectors::ref_id_for(doc_id, chunk_index),
            chunk_index,
            vector,
            text,
            location: None,
        })
        .collect();
    let namespace = crate::project_studio::ingest::VECTOR_NAMESPACE;
    StoreNodeAdapter::answer(envelope, namespace, doc_id, &prepared, 0)
}

impl StoreNodeAdapter {
    /// The block's output: the report `flow_outcome_to_ingest_response` reads,
    /// plus every stored fragment with its `ref_id` and vector for the
    /// TentaGraf branch, which must key its passages exactly as this index.
    fn answer(
        envelope: &FlowEnvelope,
        namespace: &str,
        doc_id: &str,
        prepared: &[PreparedChunk],
        written: usize,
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

    /// The job of an ingest has to know what became of the stored fragments even if the run fails
    /// behind this block: it would otherwise report a searchable file as broken, or a broken one
    /// as searchable. A build of the graph alone must not get as far as touching them.
    #[tokio::test]
    async fn an_ingest_knows_whether_the_stored_fragments_were_replaced() {
        use crate::compliance::governance::{catalog, digest};
        use crate::project_studio::{db, project_db, repository, summary::Reading};
        use crate::services::knowledge::{FileIndex, FileIndexWrites, KnowledgeScope};
        const ORG: &str = "org-default";

        let root = tempfile::tempdir().unwrap();
        let _ = db::init(&root.path().join("projects.db"));
        let id = uuid::Uuid::new_v4().to_string();
        let home = root.path().join(&id);
        std::fs::create_dir_all(&home).unwrap();
        repository::create_project(
            &id,
            ORG,
            &id,
            "",
            "knowledge",
            "[\"knowledge\"]",
            "tester",
            &home.to_string_lossy(),
            "",
            None,
            false,
            false,
            false,
            &[],
        )
        .unwrap();
        let pool = project_db::open(&id).unwrap();
        repository::create_source(&pool, "src-1", "document", "Skany", "{}", "tester").unwrap();
        let sha = digest(b"scan");
        let file =
            repository::upsert_source_file(&pool, "src-1", "a.pdf", &sha, 4, "application/pdf")
                .unwrap();
        let core = crate::db::init(std::path::Path::new(":memory:")).unwrap();
        let version = catalog::register(
            &core,
            ORG,
            catalog::Source {
                kind: "project_file",
                namespace: &id,
                native_id: &file,
                name: "a.pdf",
                owner: None,
                source_version: &sha,
                digest: &sha,
                manifest: &json!({}),
            },
        )
        .unwrap();

        repository::create_ingest_job(&pool, "job", "src-1", 1, "tester").unwrap();

        let vectors = stub_vectors();
        let store = |text: &'static str, scope: KnowledgeScope| {
            let mut ctx = stub_ctx();
            ctx.vectors = vectors.clone();
            ctx.evidence = Some((core.clone(), "node".into()));
            ctx.settle.lineage.lock().inputs.push(version.clone());
            ctx.knowledge = Some(Arc::new(scope));
            let node = node(json!({"namespace": "passages", "doc_id": file}));
            let chunks = chunks_payload(&[(0, text, vec![1.0, 0.0, 0.0])]);
            async move {
                StoreNodeAdapter::new()
                    .execute(&node, &[input(chunks, json!({}))], &ctx)
                    .await
            }
        };
        let row = || repository::get_source_file(&pool, &file).unwrap().unwrap();
        repository::record_file_progress(&pool, "", &file, "ready", "", 1, false).unwrap();
        let writes = FileIndexWrites::new(pool.clone(), &file);
        let ingest = KnowledgeScope::for_project_ingest(ORG, &id, writes.clone()).unwrap();
        store("Umowa", ingest).await.unwrap();
        assert_eq!(writes.state(), FileIndex::Written(1));
        assert_eq!(row().status, "indexing", "the job says when the file is ready");

        repository::record_file_progress(&pool, "", &file, "ready", "", 1, false).unwrap();
        let reading = Arc::new(Reading {
            pool: pool.clone(),
            org: ORG.into(),
            project: id.clone(),
            file: row(),
            job: repository::get_ingest_job(&pool, "job").unwrap().unwrap(),
        });
        let graph = KnowledgeScope::for_graph_build(reading).unwrap();
        let refused = store("Umowa najmu", graph).await.unwrap_err();
        assert!(refused.to_string().contains("does not write the index"), "{refused}");
        assert_eq!(row().status, "ready");
        let scope = crate::services::knowledge::project_vector_scope(&id);
        let first = crate::services::vector::doc_vectors::ref_id_for(&file, 0);
        let kept = vectors
            .get(ORG, &scope, "passages")
            .unwrap()
            .fetch(&[first], &["text".to_string()])
            .unwrap();
        let text = &kept[0].fields[0].value;
        assert!(matches!(text, FieldValue::Str(text) if text == "Umowa"), "{text:?}");
    }
}
