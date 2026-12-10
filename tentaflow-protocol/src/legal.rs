// =============================================================================
// File: legal.rs
// Purpose: Admin-side binary protocol for RODO/GDPR legal document management
//          (F2 P8.c). All RPCs are packed into a single `LegalAdminPayload`
//          inner enum so the whole legal surface occupies one `MessageBody`
//          variant - same pattern as `CameraAdminPayload` and
//          `ProfilingPayload`. (There is no 256-variant cap: tags are NAMES.)
// =============================================================================

use serde::{Deserialize as SerdeDeserialize, Serialize as SerdeSerialize};

/// One row in `legal_documents` projected onto the wire. Mirrors the columns
/// the dashboard list view needs without exposing the on-disk PDF path -
/// downloads always go through the signed-URL endpoint, never the listing.
#[derive(SerdeSerialize, SerdeDeserialize, Debug, Clone, PartialEq)]
pub struct LegalDocumentSummary {
    pub doc_id: String,
    pub org_id: String,
    /// Canonical lowercase variant string: `short` | `standard` | `full`.
    pub variant: String,
    /// Unix-ms timestamp the row was inserted.
    pub generated_at: i64,
    /// Membership id of the user that generated the PDF (TEXT, not legacy i64).
    pub generated_by_user_id: String,
    /// Blake3 hex of the on-disk PDF - 64 lowercase hex chars.
    pub content_hash: String,
    /// `revoked_at` unix-ms if the row has been soft-deleted, otherwise 0.
    /// `0` is the sentinel for "active" so the wire shape stays fixed.
    pub revoked_at_ms: i64,
}

#[derive(SerdeSerialize, SerdeDeserialize, Debug, Clone, PartialEq)]
pub struct LegalDocumentsListRequest {
    /// When `true`, soft-deleted rows are included. Default `false` matches
    /// the default dashboard view.
    pub include_revoked: bool,
}

#[derive(SerdeSerialize, SerdeDeserialize, Debug, Clone, PartialEq)]
pub struct LegalDocumentsListResponse {
    pub documents: Vec<LegalDocumentSummary>,
}

#[derive(SerdeSerialize, SerdeDeserialize, Debug, Clone, PartialEq)]
pub struct LegalDocumentGenerateRequest {
    /// Canonical lowercase variant string: `short` | `standard` | `full`.
    /// Validated against `services::legal::RodoVariant::from_str` server-side.
    pub variant: String,
}

#[derive(SerdeSerialize, SerdeDeserialize, Debug, Clone, PartialEq)]
pub struct LegalDocumentGenerateResponse {
    pub doc_id: String,
    /// 64 lowercase hex chars (blake3 hex of the on-disk PDF).
    pub content_hash: String,
    /// Fully-formed signed download URL - relative to the server root,
    /// `/legal/<doc_id>?token=...&exp=...&org=...&nonce=...`. Multi-use within
    /// the 1 h TTL. Clients render this as a download link.
    pub signed_url: String,
}

#[derive(SerdeSerialize, SerdeDeserialize, Debug, Clone, PartialEq)]
pub struct LegalDocumentRevokeRequest {
    pub doc_id: String,
}

#[derive(SerdeSerialize, SerdeDeserialize, Debug, Clone, PartialEq)]
pub struct LegalDocumentRevokeResponse {
    pub doc_id: String,
    pub revoked_at_ms: i64,
}

/// Inner-enum pack - keeps every admin legal RPC in a single
/// `MessageBody::LegalAdminBody` slot. Same shape as `CameraAdminPayload`.
#[derive(SerdeSerialize, SerdeDeserialize, Debug, Clone, PartialEq)]
pub enum LegalAdminPayload {
    ListRequest(LegalDocumentsListRequest),
    ListResponse(LegalDocumentsListResponse),
    GenerateRequest(LegalDocumentGenerateRequest),
    GenerateResponse(LegalDocumentGenerateResponse),
    RevokeRequest(LegalDocumentRevokeRequest),
    RevokeResponse(LegalDocumentRevokeResponse),
}
