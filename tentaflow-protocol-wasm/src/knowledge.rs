// ============ File: knowledge.rs - Browser bindings for first-party knowledge views ============

use js_sys::{Array, Object, Uint32Array, Uint8Array};
use tentaflow_sdk_spec::protocol::knowledge::{
    KnowledgeFrame, KnowledgeGraphPage, KnowledgeSubscription, KNOWLEDGE_FRAME_MAX_BYTES,
};
use wasm_bindgen::prelude::*;

use crate::{interned, set};

fn put(obj: &Object, key: &'static str, value: impl Into<JsValue>) {
    set(obj, key, value.into());
}

fn optional(obj: &Object, key: &'static str, value: Option<String>) {
    if let Some(value) = value {
        put(obj, key, value);
    }
}

fn graph(obj: &Object, page: KnowledgeGraphPage) -> Result<(), JsError> {
    let n = page.nodes.len();
    let m = page.edges.len();
    if [
        page.labels.len(),
        page.types.len(),
        page.weights.len(),
        page.groups.len(),
    ]
    .into_iter()
    .any(|len| len != n)
        || [
            page.sources.len(),
            page.targets.len(),
            page.kinds.len(),
            page.strengths.len(),
        ]
        .into_iter()
        .any(|len| len != m)
    {
        return Err(JsError::new("knowledge graph column length"));
    }
    put(obj, "start", page.start);
    put(obj, "done", page.done);
    put(obj, "scope", page.scope);
    if let Some(id) = page.center_id {
        put(obj, "centerId", id.to_string());
        put(obj, "depth", page.depth);
    }
    let nodes = Array::new_with_length(n as u32);
    for (i, label) in page.labels.into_iter().enumerate() {
        let node = Object::new();
        put(&node, "id", page.nodes[i].to_string());
        put(&node, "nodeType", interned(page.types[i].as_str()));
        put(&node, "weight", page.weights[i]);
        put(&node, "group", page.groups[i].to_string());
        put(&node, "stableKey", label.stable_key);
        put(&node, "label", label.label);
        optional(&node, "docId", label.doc_id);
        if !label.tags.is_empty() {
            put(
                &node,
                "tags",
                label.tags.into_iter().map(JsValue::from).collect::<Array>(),
            );
        }
        optional(&node, "folder", label.folder);
        optional(&node, "owner", label.owner);
        optional(&node, "project", label.project);
        optional(&node, "projectId", label.project_id);
        if let Some(ms) = label.date {
            put(&node, "date", ms as f64);
        }
        nodes.set(i as u32, node.into());
    }
    put(obj, "nodes", nodes);
    let links = Object::new();
    put(&links, "ids", Uint32Array::from(page.edges.as_slice()));
    put(
        &links,
        "sources",
        Uint32Array::from(page.sources.as_slice()),
    );
    put(
        &links,
        "targets",
        Uint32Array::from(page.targets.as_slice()),
    );
    put(
        &links,
        "weights",
        Uint8Array::from(page.strengths.as_slice()),
    );
    put(
        &links,
        "kinds",
        page.kinds
            .iter()
            .map(|k| interned(k.as_str()))
            .collect::<Array>(),
    );
    put(obj, "links", links);
    put(
        obj,
        "removeNodes",
        Uint32Array::from(page.remove_nodes.as_slice()),
    );
    put(
        obj,
        "removeEdges",
        Uint32Array::from(page.remove_edges.as_slice()),
    );
    Ok(())
}

#[wasm_bindgen(js_name = decodeKnowledgeFrame)]
pub fn decode_knowledge_frame(bytes: &[u8]) -> Result<JsValue, JsError> {
    if bytes.len() > KNOWLEDGE_FRAME_MAX_BYTES {
        return Err(JsError::new("knowledge frame limit"));
    }
    let mut decoder = minicbor::Decoder::new(bytes);
    let frame: KnowledgeFrame = decoder.decode().map_err(|e| JsError::new(&e.to_string()))?;
    if decoder.position() != bytes.len() {
        return Err(JsError::new("trailing knowledge bytes"));
    }
    let obj = Object::new();
    put(&obj, "kind", interned(frame.kind.as_str()));
    put(&obj, "handle", frame.handle);
    put(&obj, "noModel", frame.no_model);
    put(&obj, "pending", frame.pending);
    if let Some(error) = frame.error {
        put(&obj, "code", interned(error.as_str()));
    }
    if let Some(page) = frame.page {
        graph(&obj, page)?;
    }
    optional(&obj, "delta", frame.delta);
    if let Some(order) = frame.hit_order {
        put(&obj, "hitOrder", Uint32Array::from(order.as_slice()));
    }
    if let Some(results) = frame.hits {
        let hits = Array::new();
        for r in results {
            let item = Object::new();
            optional(&item, "docId", r.doc_id);
            put(&item, "title", r.title);
            put(&item, "author", r.author);
            put(&item, "text", r.text);
            optional(&item, "projectId", r.project_id);
            optional(&item, "projectName", r.project_name);
            optional(&item, "fileId", r.file_id);
            put(&item, "location", r.location);
            put(&item, "number", r.number);
            hits.push(&item);
        }
        put(&obj, "hits", hits);
    }
    Ok(obj.into())
}

#[wasm_bindgen(js_name = encodeKnowledgeSubscription)]
pub fn encode_knowledge_subscription(handle: String, open: bool) -> Result<Vec<u8>, JsError> {
    let encoded = minicbor::to_vec(KnowledgeSubscription { handle, open })
        .map_err(|e| JsError::new(&e.to_string()))?;
    tentaflow_codec_core::encode_body_with(
        &[],
        "KnowledgeCbor",
        &serde_json::json!({ "$bytes": 0 }),
        &[&encoded],
    )
    .map_err(|e| JsError::new(&e.to_string()))
}
