// =============================================================================
// Plik: tests/addon_manifest_parsing.rs
// Opis: Testy parsera manifest.toml dla rozszerzen F1a - sekcje [storage],
//       [[alias]], [[gate]], [[vector_namespace]], [[flow_template]],
//       [[ui_component]], [gpu] oraz pole [addon].sdk_version.
//       Uruchomienie: cargo test --test addon_manifest_parsing
// =============================================================================

use tentaflow_core::addon::lifecycle::parse_manifest_toml;

// =============================================================================
// Minimalny manifest - backward compat
// =============================================================================

// =============================================================================
// Pelny manifest TentaVision (kopia z notes/tentavision-plan.md §5)
// =============================================================================

const TENTAVISION_MANIFEST: &str = r##"
[addon]
id = "tentavision"
name = "TentaVision"
version = "0.1.0"
description = "Analiza obrazu z kamer"
category = "surveillance"
keywords = ["video","cctv"]
author = "TentaFlow"
license = "Commercial"
icon = "video"
runtime = "wasmtime"
platforms = ["linux"]
wasm_file = "tentavision.wasm"
sdk_version = ">=0.2.0"

[application]
entry_panel = "dashboard"
title = "TentaVision"
icon = "video"
sort_order = 100

[service]
enabled = true
tick_interval_ms = 250
tick_fuel_budget = 5000000
tick_timeout_ms = 1000

[visibility]
admin_only = false
show_in_catalog = true

[resources]
memory_mb = 256
fuel_limit = 10000000
storage_total_mb = 64
http_requests_per_minute = 60

[storage]
kv = true
sql = true
sql_backends = ["sqlite"]
sql_dialect = "ansi"
migrations_dir = "migrations"
encryption = "at-rest"

[[vector_namespace]]
name = "attributes"
dimensions = 768
distance = "cosine"
data_class = "B"

[[vector_namespace]]
name = "plates"
dimensions = 256
distance = "cosine"
data_class = "B"

[[vector_namespace]]
name = "faces"
dimensions = 512
distance = "cosine"
data_class = "C"
gate = "d4-historical"

[[vector_namespace]]
name = "persons"
dimensions = 512
distance = "cosine"
data_class = "C"
gate = "d4-historical"

[[alias]]
id = "tentavision-yolo"
display_name = "Detektor obiektow"
methods = ["detect", "track"]
suggested_default = "yolo11m-detector"

[[alias]]
id = "tentavision-ocr"
display_name = "OCR ADR"
methods = ["recognize", "recognize_cropped"]
suggested_default = "ppocrv5-ocr"

[[alias]]
id = "tentavision-action"
display_name = "Klasyfikator akcji"
methods = ["classify_window"]
suggested_default = ""

[[alias]]
id = "tentavision-vlm"
display_name = "VLM atrybuty"
methods = ["embed", "caption"]
suggested_default = "siglip2-vit-l14"

[[alias]]
id = "tentavision-face-embed"
display_name = "Face embedding"
methods = ["embed"]
suggested_default = ""
gate = "d4-historical"

[[alias]]
id = "tentavision-reid"
display_name = "Person re-id"
methods = ["embed", "match"]
suggested_default = ""
gate = "d4-historical"

[[permission]]
id = "service.call"
display_name = "service_call"
description = "..."
risk = "medium"

[[permission]]
id = "service.read"
display_name = "service.read"
description = "..."
risk = "low"

[[permission]]
id = "alias.read"
display_name = "alias.read"
description = "..."
risk = "medium"

[[permission]]
id = "camera.manage"
display_name = "camera.manage"
description = "..."
risk = "medium"

[[permission]]
id = "camera.read"
display_name = "camera.read"
description = "..."
risk = "low"

[[permission]]
id = "stream.subscribe"
display_name = "stream.subscribe"
description = "..."
risk = "medium"

[[permission]]
id = "sql.read"
display_name = "sql.read"
description = "..."
risk = "low"

[[permission]]
id = "sql.write"
display_name = "sql.write"
description = "..."
risk = "low"

[[permission]]
id = "vector.read"
display_name = "vector.read"
description = "..."
risk = "low"

[[permission]]
id = "vector.write"
display_name = "vector.write"
description = "..."
risk = "low"

[[permission]]
id = "recording.save"
display_name = "recording.save"
description = "..."
risk = "medium"

[[permission]]
id = "recording.read"
display_name = "recording.read"
description = "..."
risk = "medium"

[[permission]]
id = "evidence.sign"
display_name = "evidence.sign"
description = "..."
risk = "high"

[[permission]]
id = "events.publish"
display_name = "events.publish"
description = "..."
risk = "low"

[[permission]]
id = "events.subscribe"
display_name = "events.subscribe"
description = "..."
risk = "low"

[[permission]]
id = "flow.invoke"
display_name = "flow.invoke"
description = "..."
risk = "medium"

[[permission]]
id = "secrets.read"
display_name = "secrets.read"
description = "..."
risk = "high"

[[permission]]
id = "secrets.write"
display_name = "secrets.write"
description = "..."
risk = "medium"

[[permission]]
id = "audit.read"
display_name = "audit.read"
description = "..."
risk = "low"

[[permission]]
id = "audit.write_classC"
display_name = "audit.write_classC"
description = "..."
risk = "high"

[[permission]]
id = "claim.write"
display_name = "claim.write"
description = "..."
risk = "high"

[[permission]]
id = "ui.render"
display_name = "ui.render"
description = "..."
risk = "low"

[[flow_template]]
id = "tv-realtime-adr"
display_name = "Real-time ADR"
path = "flows/tv-realtime-adr.flow.json"
description = "real-time"

[[flow_template]]
id = "tv-alarm-enrich"
display_name = "Wzbogacenie alarmu"
path = "flows/tv-alarm-enrich.flow.json"
description = "enrich"

[[flow_template]]
id = "tv-evidence-export"
display_name = "Eksport dowodowy"
path = "flows/tv-evidence-export.flow.json"
description = "export"

[[gate]]
id = "d4-historical"
display_name = "Re-id historyczna"
required_claims = [
  { type = "approval", subject = "dpia", status = "signed" },
  { type = "grant", scope = "biometric:historical", valid = true, has_expiry = true },
]

[[gate]]
id = "d4-realtime"
display_name = "Re-id realtime"
required_claims = [
  { type = "approval", subject = "dpia", status = "signed" },
  { type = "approval", subject = "fria", status = "signed" },
  { type = "grant", scope = "biometric:realtime", valid = true, has_expiry = true },
  { type = "deployment_profile", oneof = ["lea", "critical_infra"] },
]

[[gate]]
id = "deployment_profile_lea_or_critical"
required_claims = [
  { type = "deployment_profile", oneof = ["lea", "critical_infra"] },
]

[publisher]
ed25519_public_key = "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA="
label = "TentaVision Inc"

[[ui_component]]
id = "tv-video-grid"
display_name = "Video grid"
slot = "main"
src = "components/tv-video-grid.js"
signature = "ed25519:<base64-signature-placeholder>"
risk = "high"

[[ui_component]]
id = "tv-zone-editor"
display_name = "Zone editor"
slot = "main"
src = "components/tv-zone-editor.js"
signature = "ed25519:<base64-signature-placeholder>"
risk = "high"

[[ui_component]]
id = "tv-heatmap"
display_name = "Heatmap"
slot = "main"
src = "components/tv-heatmap.js"
signature = "ed25519:<base64-signature-placeholder>"
risk = "low"

[[ui_component]]
id = "tv-results-grid"
display_name = "Results grid"
slot = "main"
src = "components/tv-results-grid.js"
signature = "ed25519:<base64-signature-placeholder>"
risk = "medium"

[gpu]
recommended_vram_mb = 12000
notes = "Dla D2+D5 zalecane 24 GB"
"##;

#[test]
fn test_parse_full_tentavision_manifest_ok() {
    let m = parse_manifest_toml(TENTAVISION_MANIFEST).expect("TentaVision manifest must parse");

    assert_eq!(m.addon_id, "tentavision");
    assert_eq!(m.sdk_version.as_deref(), Some(">=0.2.0"));

    assert_eq!(
        m.declared_permissions.len(),
        22,
        "expected 22 permissions, got {}",
        m.declared_permissions.len()
    );
    assert_eq!(m.aliases.len(), 6);
    assert_eq!(m.vector_namespaces.len(), 4);
    assert_eq!(m.flow_templates.len(), 3);
    assert_eq!(m.ui_components.len(), 4);
    assert_eq!(m.gates.len(), 3);

    let storage = m.storage.expect("[storage] expected");
    assert!(storage.kv);
    assert!(storage.sql);
    assert_eq!(storage.sql_backends, vec!["sqlite".to_string()]);
    assert_eq!(storage.sql_dialect, "ansi");
    assert_eq!(storage.encryption, "at-rest");

    let gpu = m.gpu.expect("[gpu] expected");
    assert_eq!(gpu.recommended_vram_mb, Some(12000));

    // Aliasy z gate
    let face = m
        .aliases
        .iter()
        .find(|a| a.id == "tentavision-face-embed")
        .unwrap();
    assert_eq!(face.gate.as_deref(), Some("d4-historical"));

    // Vector namespace z gate
    let faces_ns = m
        .vector_namespaces
        .iter()
        .find(|v| v.name == "faces")
        .unwrap();
    assert_eq!(faces_ns.gate.as_deref(), Some("d4-historical"));
    assert_eq!(faces_ns.dimensions, 512);

    // Gate d4-realtime: 4 claimy
    let realtime = m.gates.iter().find(|g| g.id == "d4-realtime").unwrap();
    assert_eq!(realtime.required_claims.len(), 4);
}

// =============================================================================
// Storage
// =============================================================================

// =============================================================================
// Aliasy
// =============================================================================

// =============================================================================
// Vector namespace
// =============================================================================

// =============================================================================
// UI component
// =============================================================================

// =============================================================================
// Strict signature regex - Ed25519 = 64 bajty → base64 z paddingiem = 88 znakow.
// =============================================================================

// =============================================================================
// sdk_version
// =============================================================================

// =============================================================================
// Gate z required_claims
// =============================================================================

// =============================================================================
// Backward compatibility - istniejace addony
// =============================================================================

#[test]
fn test_backward_compat_sdk_showcase() {
    let manifest =
        std::fs::read_to_string("addons/sdk-showcase/manifest.toml").expect("read manifest");
    let m = parse_manifest_toml(&manifest).expect("sdk-showcase manifest must still parse");
    assert_eq!(m.addon_id, "sdk-showcase");
    assert!(m.storage.is_some());
    assert!(m.aliases.is_empty());
    assert!(m.gpu.is_none());
}

#[test]
fn test_backward_compat_mcp() {
    let manifest = std::fs::read_to_string("addons/mcp/manifest.toml").expect("read manifest");
    let m = parse_manifest_toml(&manifest).expect("mcp manifest must still parse");
    assert_eq!(m.addon_id, "mcp");
    assert_eq!(m.tools.len(), 5);
    assert!(m.network_rules.iter().any(|r| r.host == "*" && r.required));
}

#[test]
fn test_backward_compat_ibm_mcp() {
    let manifest = std::fs::read_to_string("addons/ibm-mcp/manifest.toml").expect("read manifest");
    let m = parse_manifest_toml(&manifest).expect("ibm-mcp manifest must still parse");
    assert_eq!(m.addon_id, "ibm-mcp");
    assert_eq!(m.tools.len(), 5);
    assert!(m.tools.iter().all(|t| t.name.starts_with("ibm_mcp_")));
    assert!(m
        .network_rules
        .iter()
        .any(|r| r.host == "*.ibm.com" && r.required));
}

// =============================================================================
// Duplikaty pozostalych kolekcji
// =============================================================================

// =============================================================================
// F2 P3 - [runtime] section (per-addon concurrency / rate-limit overrides)
// =============================================================================

// =============================================================================
// App-platform: [native] section, runtime = "native", permission defaults,
// [[uses_app]] / [[uses_service]] declarations.
// =============================================================================

