// =============================================================================
// File: documents.rs - wire of document generation (the "Dokumenty" screen)
// Purpose: one `MessageBody::DocumentsBody` slot for purposes, their DOCX/PPTX
//          templates, the organization's brand kit and the history of
//          generated files. Uploads (templates, fonts, logos) travel in chunks
//          under the binary frame limit and are committed by a second request
//          that says what the staged file is.
// =============================================================================

use std::collections::BTreeMap;

use serde::{Deserialize as SerdeDeserialize, Serialize as SerdeSerialize};

/// A purpose documents are made for (report, minutes, ...). `formats` holds
/// `docx`, `pptx`, `xlsx`, `pdf`; an empty `group_ids` means everyone.
#[derive(Debug, Clone, PartialEq, Eq, SerdeSerialize, SerdeDeserialize)]
pub struct DocumentPurpose {
    /// Empty when creating.
    pub id: String,
    pub name: String,
    pub description: String,
    pub instructions: String,
    pub skill_name: Option<String>,
    pub formats: Vec<String>,
    pub group_ids: Vec<String>,
    pub enabled: bool,
    pub sort_order: i64,
    /// Read-only: documents generated on this node with the purpose.
    pub document_count: u64,
    /// Read-only: the template in use per format (highest version).
    pub templates: Vec<DocumentTemplate>,
    pub updated_at: String,
}

/// One uploaded version of a purpose's template.
#[derive(Debug, Clone, PartialEq, Eq, SerdeSerialize, SerdeDeserialize)]
pub struct DocumentTemplate {
    pub id: String,
    pub purpose_id: String,
    pub format: String,
    pub version: i64,
    pub file_sha256: String,
    pub file_name: String,
    pub size_bytes: u64,
    /// PPTX: slide role (`title`, `content`, ...) -> layout part name.
    pub layout_map: BTreeMap<String, String>,
    pub uploaded_at: String,
    pub uploaded_by: Option<String>,
    /// False while the file's bytes have not replicated to this node.
    pub available: bool,
}

/// One finding of a template inspection.
#[derive(Debug, Clone, PartialEq, Eq, SerdeSerialize, SerdeDeserialize)]
pub struct TemplateCheck {
    pub key: String,
    pub ok: bool,
    pub detail: String,
}

/// A placeholder of a PPTX layout, as a share of the slide (0..1), for the
/// layout schematic.
#[derive(Debug, Clone, PartialEq, SerdeSerialize, SerdeDeserialize)]
pub struct LayoutBox {
    /// `title`, `body`, `subtitle`, `picture`, `chart`, `table`, `other`.
    pub kind: String,
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

#[derive(Debug, Clone, PartialEq, SerdeSerialize, SerdeDeserialize)]
pub struct PptxLayout {
    /// Part name, the key of `layout_map`.
    pub part: String,
    pub name: String,
    pub boxes: Vec<LayoutBox>,
}

/// What a template file offers and how the writer will use it.
#[derive(Debug, Clone, PartialEq, SerdeSerialize, SerdeDeserialize)]
pub struct TemplateReport {
    pub checks: Vec<TemplateCheck>,
    /// PPTX only.
    pub layouts: Vec<PptxLayout>,
    /// PPTX only: role -> layout the writer picks when nothing is mapped.
    pub auto_map: BTreeMap<String, String>,
    /// Slide aspect ratio (width / height), PPTX only.
    pub slide_ratio: f32,
}

#[derive(Debug, Clone, PartialEq, Eq, SerdeSerialize, SerdeDeserialize)]
pub struct BrandColors {
    pub primary: String,
    pub accent: String,
    pub text: String,
    pub table_fill: String,
    pub negative: String,
    pub series: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, SerdeSerialize, SerdeDeserialize)]
pub struct BrandFont {
    pub family: String,
    pub bold: bool,
    pub italic: bool,
    pub sha256: String,
    pub file_name: String,
}

#[derive(Debug, Clone, PartialEq, Eq, SerdeSerialize, SerdeDeserialize)]
pub struct BrandLogo {
    pub sha256: String,
    pub file_name: String,
    /// `png` or `svg`.
    pub kind: String,
}

/// The organization's look: colours, fonts, logo, footer and number style.
#[derive(Debug, Clone, PartialEq, Eq, SerdeSerialize, SerdeDeserialize)]
pub struct BrandKit {
    pub company_name: String,
    pub colors: BrandColors,
    pub heading_font: String,
    pub body_font: String,
    pub fonts: Vec<BrandFont>,
    pub fonts_license_confirmed: bool,
    pub logo_light: Option<BrandLogo>,
    pub logo_dark: Option<BrandLogo>,
    pub footer_text: String,
    pub confidential_text: String,
    pub locale: String,
    /// `numeric` or `long`.
    pub date_style: String,
    pub currency: String,
    /// `a4` or `letter`.
    pub page_size: String,
    pub margin_mm: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, SerdeSerialize, SerdeDeserialize)]
pub struct FieldIssue {
    pub field: String,
    pub message: String,
}

#[derive(Debug, Clone, PartialEq, Eq, SerdeSerialize, SerdeDeserialize)]
pub struct GroupRef {
    pub id: String,
    pub name: String,
}

/// A file in the node's document history.
#[derive(Debug, Clone, PartialEq, Eq, SerdeSerialize, SerdeDeserialize)]
pub struct GeneratedDocument {
    pub id: String,
    pub title: String,
    pub file_name: String,
    pub format: String,
    pub size_bytes: u64,
    pub purpose_id: Option<String>,
    pub purpose_name: Option<String>,
    pub user_id: Option<String>,
    /// `chat`, `flow`, `sample`.
    pub source: String,
    pub created_at: String,
}

/// What a staged upload is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, SerdeSerialize, SerdeDeserialize)]
pub enum UploadKind {
    Template,
    Font,
    Logo,
}

#[derive(Debug, Clone, PartialEq, SerdeSerialize, SerdeDeserialize)]
pub enum DocumentsPayload {
    /// Purposes (all for an admin, the usable ones for a user) and the groups
    /// a purpose can be limited to.
    PurposesListRequest,
    PurposesListResponse {
        purposes: Vec<DocumentPurpose>,
        groups: Vec<GroupRef>,
        is_admin: bool,
    },
    PurposeSaveRequest {
        purpose: DocumentPurpose,
    },
    PurposeSaveResponse {
        id: String,
    },
    PurposeDeleteRequest {
        id: String,
    },
    PurposeDeleteResponse {
        deleted: bool,
    },
    /// Every version of every template of a purpose, newest first.
    TemplatesListRequest {
        purpose_id: String,
    },
    TemplatesListResponse {
        templates: Vec<DocumentTemplate>,
    },
    /// One chunk of a file being uploaded (`seq` 0..total_chunks).
    UploadChunkRequest {
        upload_id: String,
        seq: u32,
        total_chunks: u32,
        #[serde(with = "serde_bytes")]
        bytes: Vec<u8>,
    },
    UploadChunkResponse {
        upload_id: String,
        received_bytes: u64,
        complete: bool,
    },
    /// Forgets an upload that will not be finished or used.
    UploadDiscardRequest {
        upload_id: String,
    },
    UploadDiscardResponse,
    /// Stores a completed upload as a new template version of the purpose.
    TemplateCommitRequest {
        upload_id: String,
        purpose_id: String,
        format: String,
        file_name: String,
    },
    TemplateCommitResponse {
        template: DocumentTemplate,
        report: TemplateReport,
    },
    TemplateInspectRequest {
        template_id: String,
    },
    TemplateInspectResponse {
        report: TemplateReport,
    },
    TemplateLayoutSaveRequest {
        template_id: String,
        layout_map: BTreeMap<String, String>,
    },
    TemplateLayoutSaveResponse {
        saved: bool,
    },
    TemplateDeleteRequest {
        template_id: String,
    },
    TemplateDeleteResponse {
        deleted: bool,
    },
    /// Stores a completed upload as a brand font or logo; the brand kit
    /// itself changes only with `BrandKitSaveRequest`.
    BrandAssetCommitRequest {
        upload_id: String,
        kind: UploadKind,
        file_name: String,
    },
    BrandAssetCommitResponse {
        font: Option<BrandFont>,
        logo: Option<BrandLogo>,
    },
    BrandKitGetRequest,
    BrandKitGetResponse {
        kit: BrandKit,
    },
    BrandKitSaveRequest {
        kit: BrandKit,
    },
    /// `issues` empty = saved.
    BrandKitSaveResponse {
        issues: Vec<FieldIssue>,
    },
    /// First page of a sample PDF in the given (possibly unsaved) brand kit.
    BrandPreviewRequest {
        kit: BrandKit,
        purpose_id: Option<String>,
    },
    BrandPreviewResponse {
        #[serde(with = "serde_bytes")]
        png: Vec<u8>,
    },
    /// Generates the sample document of a purpose in `format` with its
    /// current template and brand kit; download it like any generated file.
    SampleRequest {
        purpose_id: String,
        format: String,
    },
    SampleResponse {
        document: GeneratedDocument,
    },
    /// `all` lists everyone's documents (admin only), otherwise the caller's.
    GeneratedListRequest {
        all: bool,
        offset: u32,
        limit: u32,
    },
    GeneratedListResponse {
        documents: Vec<GeneratedDocument>,
        total: u64,
    },
    /// A byte range of a generated file (at most 512 KiB).
    GeneratedReadRequest {
        id: String,
        offset: u64,
        length: u32,
    },
    GeneratedReadResponse {
        #[serde(with = "serde_bytes")]
        bytes: Vec<u8>,
        total_size: u64,
        mime: String,
    },
    GeneratedDeleteRequest {
        id: String,
    },
    GeneratedDeleteResponse {
        deleted: bool,
    },
}
