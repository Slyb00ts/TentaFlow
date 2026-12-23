// ===== File: dispatch/documents.rs - handlers of the Dokumenty screen =====
//
// Purposes and their DOCX/PPTX templates, the brand kit with its fonts and
// logos, previews and the history of generated files. Writes are admin-only;
// a user lists the purposes open to their groups and reads their own files.
// Uploads are staged in memory per user (bounded) and committed by a second
// request that says what the file is, so a half-sent file never lands in the
// replicated store.

use std::collections::{BTreeMap, HashMap};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use tentaflow_macros::{handler, observed, policy};
use tentaflow_protocol::{
    BrandColors, BrandFont, BrandKit as WireKit, BrandLogo, DocumentPurpose, DocumentTemplate,
    DocumentsPayload, FieldIssue, GeneratedDocument, GroupRef, LayoutBox, MessageBody, PptxLayout,
    ProtocolError, ProtocolErrorCode, SessionAuth, TemplateCheck, TemplateReport, UploadKind,
};

use super::HandlerContext;
use crate::db::{repository, DbPool};
use crate::documents::brand::{self, BrandKit, DateStyle, PageSize};
use crate::documents::service::{self, Caller};
use crate::documents::spec::{Format, SlideRole};
use crate::documents::store::{self, FileKind, Generated, Purpose, Template};
use crate::documents::{docx, fonts, ooxml, pdf, pptx, Assets, RenderContext, RenderError};
use crate::services::org::DEFAULT_ORG_ID;

fn payload(req: &MessageBody) -> Result<&DocumentsPayload, ProtocolError> {
    match req {
        MessageBody::DocumentsBody(p) => Ok(p),
        _ => Err(ProtocolError::bad_request("expected DocumentsBody")),
    }
}

fn reply(payload: DocumentsPayload) -> Result<MessageBody, ProtocolError> {
    Ok(MessageBody::DocumentsBody(payload))
}

fn internal(e: impl std::fmt::Display) -> ProtocolError {
    ProtocolError::internal(e.to_string())
}

fn render_err(e: RenderError) -> ProtocolError {
    match e {
        RenderError::Template(m) => ProtocolError::bad_request(m),
        RenderError::MissingFile(m) => ProtocolError::new(ProtocolErrorCode::Conflict, m),
        RenderError::Engine(m) => ProtocolError::internal(m),
    }
}

fn generate_err(e: service::GenerateError) -> ProtocolError {
    match e {
        service::GenerateError::Invalid(m) | service::GenerateError::NotAllowed(m) => {
            ProtocolError::bad_request(m)
        }
        service::GenerateError::Render(e) => render_err(e),
        service::GenerateError::Internal(e) => internal(format!("{e:#}")),
    }
}

fn org_id(ctx: &HandlerContext) -> String {
    ctx.org_context
        .as_ref()
        .map(|o| o.org_id.clone())
        .unwrap_or_else(|| DEFAULT_ORG_ID.to_string())
}

fn user_id(ctx: &HandlerContext) -> Option<String> {
    match &ctx.session {
        SessionAuth::UserSession { user_id, .. } => Some(super::handlers::user_id_to_uuid(user_id)),
        _ => None,
    }
}

fn is_admin(ctx: &HandlerContext) -> bool {
    super::handlers::session_is_admin(ctx)
}

fn format_of(value: &str) -> Result<Format, ProtocolError> {
    Format::parse(value)
        .ok_or_else(|| ProtocolError::bad_request(format!("unknown format '{value}'")))
}

// ---- Wire mapping --------------------------------------------------------

fn template_wire(t: Template) -> DocumentTemplate {
    let available = store::file_path(&t.file_sha256)
        .map(|p| p.exists())
        .unwrap_or(false);
    DocumentTemplate {
        id: t.id,
        purpose_id: t.purpose_id,
        format: t.format.as_str().into(),
        version: t.version,
        file_sha256: t.file_sha256,
        file_name: t.file_name,
        size_bytes: t.size_bytes.max(0) as u64,
        layout_map: t.layout_map,
        uploaded_at: t.uploaded_at,
        uploaded_by: t.uploaded_by,
        available,
    }
}

fn purpose_wire(
    db: &DbPool,
    p: Purpose,
    counts: &BTreeMap<String, i64>,
) -> Result<DocumentPurpose, ProtocolError> {
    let mut active: Vec<DocumentTemplate> = Vec::new();
    for t in store::list_templates(db, &p.id).map_err(internal)? {
        if !active.iter().any(|a| a.format == t.format.as_str()) {
            active.push(template_wire(t));
        }
    }
    Ok(DocumentPurpose {
        document_count: counts.get(&p.id).copied().unwrap_or(0).max(0) as u64,
        id: p.id,
        name: p.name,
        description: p.description,
        instructions: p.instructions,
        skill_name: p.skill_name,
        formats: p.formats.iter().map(|f| f.as_str().to_string()).collect(),
        group_ids: p.group_ids,
        enabled: p.enabled,
        sort_order: p.sort_order,
        templates: active,
        updated_at: p.updated_at,
    })
}

fn generated_wire(doc: Generated, names: &HashMap<String, String>) -> GeneratedDocument {
    GeneratedDocument {
        purpose_name: doc
            .purpose_id
            .as_ref()
            .and_then(|id| names.get(id).cloned()),
        id: doc.id,
        title: doc.title,
        file_name: doc.file_name,
        format: doc.format.as_str().into(),
        size_bytes: doc.size_bytes.max(0) as u64,
        purpose_id: doc.purpose_id,
        user_id: doc.user_id,
        source: doc.source,
        created_at: doc.created_at,
    }
}

fn purpose_names(db: &DbPool, org: &str) -> HashMap<String, String> {
    store::list_purposes(db, org)
        .map(|list| list.into_iter().map(|p| (p.id, p.name)).collect())
        .unwrap_or_default()
}

fn kit_wire(kit: &BrandKit) -> WireKit {
    WireKit {
        company_name: kit.company_name.clone(),
        colors: BrandColors {
            primary: kit.colors.primary.clone(),
            accent: kit.colors.accent.clone(),
            text: kit.colors.text.clone(),
            table_fill: kit.colors.table_fill.clone(),
            negative: kit.colors.negative.clone(),
            series: kit.colors.series.clone(),
        },
        heading_font: kit.heading_font.clone(),
        body_font: kit.body_font.clone(),
        fonts: kit
            .fonts
            .iter()
            .map(|f| BrandFont {
                family: f.family.clone(),
                bold: f.bold,
                italic: f.italic,
                sha256: f.sha256.clone(),
                file_name: f.file_name.clone(),
            })
            .collect(),
        fonts_license_confirmed: kit.fonts_license_confirmed,
        logo_light: kit.logo_light.as_ref().map(logo_wire),
        logo_dark: kit.logo_dark.as_ref().map(logo_wire),
        footer_text: kit.footer_text.clone(),
        confidential_text: kit.confidential_text.clone(),
        locale: kit.locale.clone(),
        date_style: match kit.date_style {
            DateStyle::Numeric => "numeric".into(),
            DateStyle::Long => "long".into(),
        },
        currency: kit.currency.clone(),
        page_size: match kit.page_size {
            PageSize::A4 => "a4".into(),
            PageSize::Letter => "letter".into(),
        },
        margin_mm: kit.margin_mm,
    }
}

fn logo_wire(logo: &brand::LogoFile) -> BrandLogo {
    BrandLogo {
        sha256: logo.sha256.clone(),
        file_name: logo.file_name.clone(),
        kind: logo.kind.clone(),
    }
}

fn logo_core(logo: &BrandLogo) -> brand::LogoFile {
    brand::LogoFile {
        sha256: logo.sha256.clone(),
        file_name: logo.file_name.clone(),
        kind: logo.kind.clone(),
    }
}

fn kit_core(wire: &WireKit) -> BrandKit {
    BrandKit {
        company_name: wire.company_name.trim().to_string(),
        colors: brand::BrandColors {
            primary: wire.colors.primary.trim().to_string(),
            accent: wire.colors.accent.trim().to_string(),
            text: wire.colors.text.trim().to_string(),
            table_fill: wire.colors.table_fill.trim().to_string(),
            negative: wire.colors.negative.trim().to_string(),
            series: wire
                .colors
                .series
                .iter()
                .map(|c| c.trim().to_string())
                .collect(),
        },
        heading_font: wire.heading_font.trim().to_string(),
        body_font: wire.body_font.trim().to_string(),
        fonts: wire
            .fonts
            .iter()
            .map(|f| brand::FontFile {
                family: f.family.clone(),
                bold: f.bold,
                italic: f.italic,
                sha256: f.sha256.clone(),
                file_name: f.file_name.clone(),
            })
            .collect(),
        fonts_license_confirmed: wire.fonts_license_confirmed,
        logo_light: wire.logo_light.as_ref().map(logo_core),
        logo_dark: wire.logo_dark.as_ref().map(logo_core),
        footer_text: wire.footer_text.trim().to_string(),
        confidential_text: wire.confidential_text.trim().to_string(),
        locale: wire.locale.trim().to_string(),
        date_style: if wire.date_style == "long" {
            DateStyle::Long
        } else {
            DateStyle::Numeric
        },
        currency: wire.currency.trim().to_uppercase(),
        page_size: if wire.page_size == "letter" {
            PageSize::Letter
        } else {
            PageSize::A4
        },
        margin_mm: wire.margin_mm,
    }
}

/// Brand kit problems an admin must fix before saving: the kit's own
/// validation plus the files it points at, which must exist in the store.
fn kit_issues(kit: &BrandKit) -> Vec<FieldIssue> {
    let mut issues: Vec<FieldIssue> = kit
        .validate()
        .into_iter()
        .map(|i| FieldIssue {
            field: i.field,
            message: i.message,
        })
        .collect();
    for font in &kit.fonts {
        if store::read_file(&font.sha256).ok().flatten().is_none() {
            issues.push(FieldIssue {
                field: "fonts".into(),
                message: format!("{} is not in the file store", font.file_name),
            });
        }
    }
    if !kit.fonts.is_empty() && !kit.fonts_license_confirmed {
        issues.push(FieldIssue {
            field: "fonts_license_confirmed".into(),
            message: "confirm that the font license allows embedding in documents".into(),
        });
    }
    for (field, logo) in [
        ("logo_light", &kit.logo_light),
        ("logo_dark", &kit.logo_dark),
    ] {
        if let Some(logo) = logo {
            if store::read_file(&logo.sha256).ok().flatten().is_none() {
                issues.push(FieldIssue {
                    field: field.into(),
                    message: format!("{} is not in the file store", logo.file_name),
                });
            }
        }
    }
    issues
}

// ---- Template reports ----------------------------------------------------

fn template_report(format: Format, bytes: &[u8]) -> Result<TemplateReport, RenderError> {
    match format {
        Format::Docx => Ok(TemplateReport {
            checks: docx::inspect(bytes)?.into_iter().map(check_wire).collect(),
            layouts: Vec::new(),
            auto_map: BTreeMap::new(),
            slide_ratio: 0.0,
        }),
        Format::Pptx => {
            let info = pptx::inspect(bytes)?;
            let (cx, cy) = (
                info.slide_width_emu.max(1) as f32,
                info.slide_height_emu.max(1) as f32,
            );
            Ok(TemplateReport {
                checks: info.checks.into_iter().map(check_wire).collect(),
                layouts: info
                    .layouts
                    .into_iter()
                    .map(|l| PptxLayout {
                        part: l.id,
                        name: l.name,
                        boxes: l
                            .placeholders
                            .into_iter()
                            .map(|p| LayoutBox {
                                kind: p.kind,
                                x: p.x as f32 / cx,
                                y: p.y as f32 / cy,
                                w: p.w as f32 / cx,
                                h: p.h as f32 / cy,
                            })
                            .collect(),
                    })
                    .collect(),
                auto_map: info.auto_map,
                slide_ratio: cx / cy,
            })
        }
        Format::Xlsx | Format::Pdf => Err(RenderError::Template(format!(
            "{} files take their look from the brand kit, not a template",
            format.as_str()
        ))),
    }
}

fn check_wire(c: crate::documents::TemplateCheck) -> TemplateCheck {
    TemplateCheck {
        key: c.key,
        ok: c.ok,
        detail: c.detail,
    }
}

// ---- Upload staging --------------------------------------------------------

const MAX_CHUNK_BYTES: usize = 1024 * 1024;
const MAX_STAGED_PER_USER: usize = 8;
/// Every signed-in person may stage uploads, so what one of them holds in
/// memory is bounded as a whole.
const MAX_STAGED_BYTES_PER_USER: usize = 64 * 1024 * 1024;
const STAGING_TTL: Duration = Duration::from_secs(15 * 60);

struct Staged {
    user_id: String,
    /// The connection the chunks come over. Without it nobody can finish or use the upload.
    connection: u64,
    total_chunks: u32,
    chunks: BTreeMap<u32, Vec<u8>>,
    bytes: usize,
    touched: Instant,
}

impl Staged {
    fn complete(&self) -> bool {
        self.chunks.len() as u32 == self.total_chunks
    }
}

fn staging() -> &'static Mutex<HashMap<String, Staged>> {
    static STAGING: OnceLock<Mutex<HashMap<String, Staged>>> = OnceLock::new();
    STAGING.get_or_init(|| Mutex::new(HashMap::new()))
}

fn forget(which: impl Fn(&String, &Staged) -> bool) {
    if let Ok(mut map) = staging().lock() {
        map.retain(|id, staged| !which(id, staged));
    }
}

/// Forgets what a closed connection was uploading.
pub(crate) fn release_connection(connection: u64) {
    forget(|_, staged| staged.connection == connection);
}

/// Forgets an upload nobody goes on with, also when no other one ever follows.
fn expire(upload_id: String) {
    let Ok(runtime) = tokio::runtime::Handle::try_current() else {
        return;
    };
    runtime.spawn(async move {
        loop {
            tokio::time::sleep(STAGING_TTL).await;
            forget(|_, staged| staged.touched.elapsed() >= STAGING_TTL);
            let held = staging().lock().is_ok_and(|map| map.contains_key(&upload_id));
            if !held {
                return;
            }
        }
    });
}

/// Removes and assembles a completed upload of `user_id`.
pub(super) fn take_upload(upload_id: &str, user_id: &str) -> Result<Vec<u8>, ProtocolError> {
    let mut map = staging()
        .lock()
        .map_err(|_| internal("upload staging poisoned"))?;
    match map.get(upload_id) {
        Some(s) if s.user_id == user_id && s.complete() => {}
        Some(s) if s.user_id == user_id => {
            return Err(ProtocolError::bad_request("the upload is not complete"))
        }
        _ => return Err(ProtocolError::not_found("no such upload")),
    }
    let staged = map.remove(upload_id).expect("checked above");
    Ok(staged.chunks.into_values().flatten().collect())
}

// ---- Handlers -------------------------------------------------------------

#[handler(variant = "DocumentsPurposesListRequest", since = (1, 0))]
#[policy(UserSession)]
#[observed]
pub fn purposes_list(
    req: &MessageBody,
    ctx: &HandlerContext,
) -> Result<MessageBody, ProtocolError> {
    payload(req)?;
    let db = &ctx.state.db;
    let org = org_id(ctx);
    let admin = is_admin(ctx);
    let uid = user_id(ctx);
    let list = if admin {
        store::list_purposes(db, &org).map_err(internal)?
    } else {
        service::purposes_for(
            db,
            &Caller {
                org_id: &org,
                user_id: uid.as_deref(),
                is_admin: false,
            },
        )
        .map_err(internal)?
    };
    let counts = store::generated_counts(db).map_err(internal)?;
    let purposes = list
        .into_iter()
        .map(|p| purpose_wire(db, p, &counts))
        .collect::<Result<Vec<_>, _>>()?;
    let groups = if admin {
        repository::list_groups(db)
            .map_err(internal)?
            .into_iter()
            .map(|g| GroupRef {
                id: g.id,
                name: g.name,
            })
            .collect()
    } else {
        Vec::new()
    };
    reply(DocumentsPayload::PurposesListResponse {
        purposes,
        groups,
        is_admin: admin,
    })
}

#[handler(variant = "DocumentsPurposeSaveRequest", since = (1, 0))]
#[policy(Admin)]
#[observed]
pub fn purpose_save(req: &MessageBody, ctx: &HandlerContext) -> Result<MessageBody, ProtocolError> {
    let DocumentsPayload::PurposeSaveRequest { purpose } = payload(req)? else {
        return Err(ProtocolError::bad_request("expected PurposeSaveRequest"));
    };
    let name = purpose.name.trim();
    if name.is_empty() || name.chars().count() > 120 {
        return Err(ProtocolError::bad_request(
            "the name must have 1 to 120 characters",
        ));
    }
    if purpose.description.chars().count() > 1000 {
        return Err(ProtocolError::bad_request(
            "the description is longer than 1000 characters",
        ));
    }
    if purpose.instructions.chars().count() > 8000 {
        return Err(ProtocolError::bad_request(
            "the instructions are longer than 8000 characters",
        ));
    }
    let mut formats = Vec::new();
    for f in &purpose.formats {
        let f = format_of(f)?;
        if !formats.contains(&f) {
            formats.push(f);
        }
    }
    if formats.is_empty() {
        return Err(ProtocolError::bad_request("choose at least one format"));
    }
    let skill = purpose
        .skill_name
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let write = store::PurposeWrite {
        name,
        description: purpose.description.trim(),
        instructions: purpose.instructions.trim(),
        skill_name: skill,
        formats: &formats,
        group_ids: &purpose.group_ids,
        enabled: purpose.enabled,
        sort_order: purpose.sort_order,
    };
    let uid = user_id(ctx);
    let id = (!purpose.id.is_empty()).then_some(purpose.id.as_str());
    let saved = store::save_purpose(&ctx.state.db, &org_id(ctx), id, &write, uid.as_deref())
        .map_err(internal)?
        .ok_or_else(|| ProtocolError::not_found("no such purpose"))?;
    reply(DocumentsPayload::PurposeSaveResponse { id: saved })
}

#[handler(variant = "DocumentsPurposeDeleteRequest", since = (1, 0))]
#[policy(Admin)]
#[observed]
pub fn purpose_delete(
    req: &MessageBody,
    ctx: &HandlerContext,
) -> Result<MessageBody, ProtocolError> {
    let DocumentsPayload::PurposeDeleteRequest { id } = payload(req)? else {
        return Err(ProtocolError::bad_request("expected PurposeDeleteRequest"));
    };
    let uid = user_id(ctx);
    let deleted = store::delete_purpose(&ctx.state.db, id, uid.as_deref()).map_err(internal)?;
    reply(DocumentsPayload::PurposeDeleteResponse { deleted })
}

#[handler(variant = "DocumentsTemplatesListRequest", since = (1, 0))]
#[policy(Admin)]
#[observed]
pub fn templates_list(
    req: &MessageBody,
    ctx: &HandlerContext,
) -> Result<MessageBody, ProtocolError> {
    let DocumentsPayload::TemplatesListRequest { purpose_id } = payload(req)? else {
        return Err(ProtocolError::bad_request("expected TemplatesListRequest"));
    };
    let templates = store::list_templates(&ctx.state.db, purpose_id)
        .map_err(internal)?
        .into_iter()
        .map(template_wire)
        .collect();
    reply(DocumentsPayload::TemplatesListResponse { templates })
}

#[handler(variant = "DocumentsUploadChunkRequest", since = (1, 0))]
#[policy(UserSession)]
#[observed]
pub fn upload_chunk(req: &MessageBody, ctx: &HandlerContext) -> Result<MessageBody, ProtocolError> {
    let DocumentsPayload::UploadChunkRequest {
        upload_id,
        seq,
        total_chunks,
        bytes,
    } = payload(req)?
    else {
        return Err(ProtocolError::bad_request("expected UploadChunkRequest"));
    };
    let uid =
        user_id(ctx).ok_or_else(|| ProtocolError::bad_request("a user session is required"))?;
    if upload_id.is_empty() || upload_id.len() > 64 {
        return Err(ProtocolError::bad_request("invalid upload id"));
    }
    if *total_chunks == 0 || seq >= total_chunks || bytes.len() > MAX_CHUNK_BYTES {
        return Err(ProtocolError::bad_request("invalid chunk"));
    }
    let max_chunks = store::MAX_FILE_BYTES.div_ceil(512 * 1024) as u32 + 1;
    if *total_chunks > max_chunks {
        return Err(ProtocolError::bad_request("the file is too large"));
    }
    let mut map = staging()
        .lock()
        .map_err(|_| internal("upload staging poisoned"))?;
    map.retain(|_, s| s.touched.elapsed() < STAGING_TTL);
    if !map.contains_key(upload_id) {
        if map.values().filter(|s| s.user_id == uid).count() >= MAX_STAGED_PER_USER {
            return Err(ProtocolError::new(
                ProtocolErrorCode::RateLimited,
                "too many uploads in progress",
            ));
        }
        map.insert(
            upload_id.clone(),
            Staged {
                user_id: uid.clone(),
                connection: ctx.connection_id,
                total_chunks: *total_chunks,
                chunks: BTreeMap::new(),
                bytes: 0,
                touched: Instant::now(),
            },
        );
        expire(upload_id.clone());
    }
    let held: usize = map.values().filter(|s| s.user_id == uid).map(|s| s.bytes).sum();
    if held + bytes.len() > MAX_STAGED_BYTES_PER_USER {
        map.retain(|id, s| id != upload_id || s.user_id != uid);
        return Err(ProtocolError::new(
            ProtocolErrorCode::RateLimited,
            "too many uploads in progress",
        ));
    }
    let staged = map.get_mut(upload_id).expect("inserted above");
    if staged.user_id != uid || staged.total_chunks != *total_chunks {
        return Err(ProtocolError::bad_request("upload id already in use"));
    }
    if let Some(old) = staged.chunks.insert(*seq, bytes.clone()) {
        staged.bytes -= old.len();
    }
    staged.bytes += bytes.len();
    staged.touched = Instant::now();
    if staged.bytes > store::MAX_FILE_BYTES {
        map.remove(upload_id);
        return Err(ProtocolError::bad_request("the file is too large"));
    }
    reply(DocumentsPayload::UploadChunkResponse {
        upload_id: upload_id.clone(),
        received_bytes: staged.bytes as u64,
        complete: staged.complete(),
    })
}

#[handler(variant = "DocumentsUploadDiscardRequest", since = (1, 0))]
#[policy(UserSession)]
#[observed]
pub fn upload_discard(
    req: &MessageBody,
    ctx: &HandlerContext,
) -> Result<MessageBody, ProtocolError> {
    let DocumentsPayload::UploadDiscardRequest { upload_id } = payload(req)? else {
        return Err(ProtocolError::bad_request("expected UploadDiscardRequest"));
    };
    let uid =
        user_id(ctx).ok_or_else(|| ProtocolError::bad_request("a user session is required"))?;
    forget(|id, staged| id == upload_id && staged.user_id == uid);
    reply(DocumentsPayload::UploadDiscardResponse)
}

#[handler(variant = "DocumentsTemplateCommitRequest", since = (1, 0))]
#[policy(Admin)]
#[observed]
pub fn template_commit(
    req: &MessageBody,
    ctx: &HandlerContext,
) -> Result<MessageBody, ProtocolError> {
    let DocumentsPayload::TemplateCommitRequest {
        upload_id,
        purpose_id,
        format,
        file_name,
    } = payload(req)?
    else {
        return Err(ProtocolError::bad_request("expected TemplateCommitRequest"));
    };
    let uid =
        user_id(ctx).ok_or_else(|| ProtocolError::bad_request("a user session is required"))?;
    let format = format_of(format)?;
    if !format.takes_template() {
        return Err(ProtocolError::bad_request(
            "only docx and pptx purposes take a template",
        ));
    }
    let db = &ctx.state.db;
    let purpose = store::get_purpose(db, purpose_id)
        .map_err(internal)?
        .ok_or_else(|| ProtocolError::not_found("no such purpose"))?;
    let bytes = take_upload(upload_id, &uid)?;
    // The report is also the proof the file is an Office package of the
    // right kind: nothing that fails it reaches the replicated store.
    let report = template_report(format, &bytes).map_err(render_err)?;
    let name = clean_file_name(file_name);
    let sha = store::put_file(
        db,
        &purpose.org_id,
        FileKind::Template,
        &name,
        format.mime(),
        &bytes,
        Some(&uid),
    )
    .map_err(internal)?;
    let layout_map = report.auto_map.clone();
    let template = store::add_template_version(
        db,
        &purpose.org_id,
        &purpose.id,
        format,
        &sha,
        &name,
        &layout_map,
        Some(&uid),
    )
    .map_err(internal)?;
    reply(DocumentsPayload::TemplateCommitResponse {
        template: template_wire(template),
        report,
    })
}

fn clean_file_name(name: &str) -> String {
    let base = name.rsplit(['/', '\\']).next().unwrap_or(name).trim();
    let clean: String = base.chars().filter(|c| !c.is_control()).take(160).collect();
    if clean.is_empty() {
        "plik".into()
    } else {
        clean
    }
}

fn template_bytes(t: &Template) -> Result<Vec<u8>, ProtocolError> {
    store::read_file(&t.file_sha256)
        .map_err(internal)?
        .ok_or_else(|| {
            ProtocolError::new(
                ProtocolErrorCode::Conflict,
                "the template file has not reached this node yet",
            )
        })
}

#[handler(variant = "DocumentsTemplateInspectRequest", since = (1, 0))]
#[policy(Admin)]
#[observed]
pub fn template_inspect(
    req: &MessageBody,
    ctx: &HandlerContext,
) -> Result<MessageBody, ProtocolError> {
    let DocumentsPayload::TemplateInspectRequest { template_id } = payload(req)? else {
        return Err(ProtocolError::bad_request(
            "expected TemplateInspectRequest",
        ));
    };
    let template = store::get_template(&ctx.state.db, template_id)
        .map_err(internal)?
        .ok_or_else(|| ProtocolError::not_found("no such template"))?;
    let report =
        template_report(template.format, &template_bytes(&template)?).map_err(render_err)?;
    reply(DocumentsPayload::TemplateInspectResponse { report })
}

#[handler(variant = "DocumentsTemplateLayoutSaveRequest", since = (1, 0))]
#[policy(Admin)]
#[observed]
pub fn template_layout_save(
    req: &MessageBody,
    ctx: &HandlerContext,
) -> Result<MessageBody, ProtocolError> {
    let DocumentsPayload::TemplateLayoutSaveRequest {
        template_id,
        layout_map,
    } = payload(req)?
    else {
        return Err(ProtocolError::bad_request(
            "expected TemplateLayoutSaveRequest",
        ));
    };
    let db = &ctx.state.db;
    let template = store::get_template(db, template_id)
        .map_err(internal)?
        .ok_or_else(|| ProtocolError::not_found("no such template"))?;
    if template.format != Format::Pptx {
        return Err(ProtocolError::bad_request(
            "only a pptx template has layouts",
        ));
    }
    let report =
        template_report(template.format, &template_bytes(&template)?).map_err(render_err)?;
    for (role, part) in layout_map {
        if SlideRole::parse(role).is_none() {
            return Err(ProtocolError::bad_request(format!(
                "unknown slide role '{role}'"
            )));
        }
        if !report.layouts.iter().any(|l| &l.part == part) {
            return Err(ProtocolError::bad_request(format!(
                "the template has no layout '{part}'"
            )));
        }
    }
    let uid = user_id(ctx);
    let saved =
        store::set_layout_map(db, template_id, layout_map, uid.as_deref()).map_err(internal)?;
    reply(DocumentsPayload::TemplateLayoutSaveResponse { saved })
}

#[handler(variant = "DocumentsTemplateDeleteRequest", since = (1, 0))]
#[policy(Admin)]
#[observed]
pub fn template_delete(
    req: &MessageBody,
    ctx: &HandlerContext,
) -> Result<MessageBody, ProtocolError> {
    let DocumentsPayload::TemplateDeleteRequest { template_id } = payload(req)? else {
        return Err(ProtocolError::bad_request("expected TemplateDeleteRequest"));
    };
    let uid = user_id(ctx);
    let deleted =
        store::delete_template(&ctx.state.db, template_id, uid.as_deref()).map_err(internal)?;
    reply(DocumentsPayload::TemplateDeleteResponse { deleted })
}

#[handler(variant = "DocumentsBrandAssetCommitRequest", since = (1, 0))]
#[policy(Admin)]
#[observed]
pub fn brand_asset_commit(
    req: &MessageBody,
    ctx: &HandlerContext,
) -> Result<MessageBody, ProtocolError> {
    let DocumentsPayload::BrandAssetCommitRequest {
        upload_id,
        kind,
        file_name,
    } = payload(req)?
    else {
        return Err(ProtocolError::bad_request(
            "expected BrandAssetCommitRequest",
        ));
    };
    let uid =
        user_id(ctx).ok_or_else(|| ProtocolError::bad_request("a user session is required"))?;
    let bytes = take_upload(upload_id, &uid)?;
    let name = clean_file_name(file_name);
    let db = &ctx.state.db;
    let org = org_id(ctx);
    match kind {
        UploadKind::Font => {
            let facts = fonts::inspect(&bytes).ok_or_else(|| {
                ProtocolError::bad_request("the file is not a TrueType or OpenType font")
            })?;
            let sha = store::put_file(
                db,
                &org,
                FileKind::Font,
                &name,
                "font/ttf",
                &bytes,
                Some(&uid),
            )
            .map_err(internal)?;
            reply(DocumentsPayload::BrandAssetCommitResponse {
                font: Some(BrandFont {
                    family: facts.family,
                    bold: facts.bold,
                    italic: facts.italic,
                    sha256: sha,
                    file_name: name,
                }),
                logo: None,
            })
        }
        UploadKind::Logo => {
            let kind = logo_kind(&bytes)?;
            let logo = brand::LogoFile {
                sha256: store::sha256_hex(&bytes),
                file_name: name.clone(),
                kind: kind.into(),
            };
            // An SVG Typst cannot draw would break every document; the check
            // runs before the file enters the replicated store.
            if kind == "svg" {
                svg_check(&bytes)?;
            }
            let mime = if kind == "svg" {
                "image/svg+xml"
            } else {
                "image/png"
            };
            let sha = store::put_file(db, &org, FileKind::Logo, &name, mime, &bytes, Some(&uid))
                .map_err(internal)?;
            reply(DocumentsPayload::BrandAssetCommitResponse {
                font: None,
                logo: Some(BrandLogo {
                    sha256: sha,
                    file_name: logo.file_name,
                    kind: logo.kind,
                }),
            })
        }
        UploadKind::Template => Err(ProtocolError::bad_request(
            "templates are committed with TemplateCommitRequest",
        )),
    }
}

fn logo_kind(bytes: &[u8]) -> Result<&'static str, ProtocolError> {
    if ooxml::png_size(bytes).is_some() {
        return Ok("png");
    }
    let head = String::from_utf8_lossy(&bytes[..bytes.len().min(1024)]).to_lowercase();
    if head.contains("<svg") {
        return Ok("svg");
    }
    Err(ProtocolError::bad_request(
        "a logo must be a PNG or SVG image",
    ))
}

fn svg_check(svg: &[u8]) -> Result<(), ProtocolError> {
    let mut files = HashMap::new();
    files.insert("logo.svg".to_string(), svg.to_vec());
    crate::documents::typst_engine::png_first_page(
        crate::documents::typst_engine::TypstJob {
            source: "#set page(width: auto, height: auto, margin: 0pt)\n#image(\"logo.svg\", height: 40pt)\n".into(),
            files,
            fonts: Vec::new(),
            today: chrono::Local::now().date_naive(),
        },
        1.0,
    )
    .map(|_| ())
    .map_err(|_| ProtocolError::bad_request("the SVG logo cannot be drawn"))
}

#[handler(variant = "DocumentsBrandKitGetRequest", since = (1, 0))]
#[policy(Admin)]
#[observed]
pub fn brand_kit_get(
    req: &MessageBody,
    ctx: &HandlerContext,
) -> Result<MessageBody, ProtocolError> {
    payload(req)?;
    let kit = store::brand_kit(&ctx.state.db, &org_id(ctx)).map_err(internal)?;
    reply(DocumentsPayload::BrandKitGetResponse {
        kit: kit_wire(&kit),
    })
}

#[handler(variant = "DocumentsBrandKitSaveRequest", since = (1, 0))]
#[policy(Admin)]
#[observed]
pub fn brand_kit_save(
    req: &MessageBody,
    ctx: &HandlerContext,
) -> Result<MessageBody, ProtocolError> {
    let DocumentsPayload::BrandKitSaveRequest { kit } = payload(req)? else {
        return Err(ProtocolError::bad_request("expected BrandKitSaveRequest"));
    };
    let kit = kit_core(kit);
    let issues = kit_issues(&kit);
    if issues.is_empty() {
        let uid = user_id(ctx);
        store::save_brand_kit(&ctx.state.db, &org_id(ctx), &kit, uid.as_deref())
            .map_err(internal)?;
    }
    reply(DocumentsPayload::BrandKitSaveResponse { issues })
}

/// Pixels per point of the brand preview: an A4 page 893 px wide.
const PREVIEW_SCALE: f32 = 1.5;

#[handler(variant = "DocumentsBrandPreviewRequest", since = (1, 0))]
#[policy(Admin)]
#[observed]
pub async fn brand_preview(
    req: &MessageBody,
    ctx: &HandlerContext,
) -> Result<MessageBody, ProtocolError> {
    let DocumentsPayload::BrandPreviewRequest { kit, purpose_id } = payload(req)? else {
        return Err(ProtocolError::bad_request("expected BrandPreviewRequest"));
    };
    let kit = kit_core(kit);
    if let Some(issue) = kit.validate().into_iter().next() {
        return Err(ProtocolError::bad_request(format!(
            "{}: {}",
            issue.field, issue.message
        )));
    }
    let title = match purpose_id {
        Some(id) => store::get_purpose(&ctx.state.db, id)
            .map_err(internal)?
            .map(|p| p.name)
            .unwrap_or_else(|| "Raport".into()),
        None => "Raport".into(),
    };
    let png = tokio::task::spawn_blocking(move || -> Result<Vec<u8>, RenderError> {
        let assets: Assets = service::load_assets(&kit)?;
        let spec = service::sample_spec(&title, Format::Pdf);
        let ctx = RenderContext {
            brand: &kit,
            assets: &assets,
            today: chrono::Local::now().date_naive(),
        };
        pdf::first_page_png(&spec, &ctx, PREVIEW_SCALE)
    })
    .await
    .map_err(internal)?
    .map_err(render_err)?;
    reply(DocumentsPayload::BrandPreviewResponse { png })
}

#[handler(variant = "DocumentsSampleRequest", since = (1, 0))]
#[policy(Admin)]
#[observed]
pub async fn sample(req: &MessageBody, ctx: &HandlerContext) -> Result<MessageBody, ProtocolError> {
    let DocumentsPayload::SampleRequest { purpose_id, format } = payload(req)? else {
        return Err(ProtocolError::bad_request("expected SampleRequest"));
    };
    let format = format_of(format)?;
    let db = &ctx.state.db;
    let purpose = store::get_purpose(db, purpose_id)
        .map_err(internal)?
        .ok_or_else(|| ProtocolError::not_found("no such purpose"))?;
    let spec = service::sample_spec(&purpose.name, format);
    let title = spec.title.clone();
    let prepared = service::prepare(db, purpose, format).map_err(generate_err)?;
    let (prepared, bytes) = service::render_blocking(prepared, spec)
        .await
        .map_err(generate_err)?;
    let uid = user_id(ctx);
    let org = org_id(ctx);
    let file_name = service::file_name(None, &format!("{title} - przykład"), format);
    let doc = store::save_generated(
        db,
        &store::NewGenerated {
            org_id: &org,
            user_id: uid.as_deref(),
            purpose_id: Some(&prepared.purpose.id),
            template_id: prepared.template_id.as_deref(),
            format,
            title: &title,
            file_name: &file_name,
            source: "sample",
            session_id: None,
        },
        &bytes,
    )
    .map_err(internal)?;
    let names = purpose_names(db, &org);
    reply(DocumentsPayload::SampleResponse {
        document: generated_wire(doc, &names),
    })
}

#[handler(variant = "DocumentsGeneratedListRequest", since = (1, 0))]
#[policy(UserSession)]
#[observed]
pub fn generated_list(
    req: &MessageBody,
    ctx: &HandlerContext,
) -> Result<MessageBody, ProtocolError> {
    let DocumentsPayload::GeneratedListRequest { all, offset, limit } = payload(req)? else {
        return Err(ProtocolError::bad_request("expected GeneratedListRequest"));
    };
    if *all && !is_admin(ctx) {
        return Err(ProtocolError::new(
            ProtocolErrorCode::PolicyDenied,
            "admin only",
        ));
    }
    let uid =
        user_id(ctx).ok_or_else(|| ProtocolError::bad_request("a user session is required"))?;
    let db = &ctx.state.db;
    let filter = if *all { None } else { Some(uid.as_str()) };
    let (rows, total) = store::list_generated(
        db,
        filter,
        (*limit).clamp(1, 200) as usize,
        *offset as usize,
    )
    .map_err(internal)?;
    let names = purpose_names(db, &org_id(ctx));
    reply(DocumentsPayload::GeneratedListResponse {
        documents: rows
            .into_iter()
            .map(|d| generated_wire(d, &names))
            .collect(),
        total: total.max(0) as u64,
    })
}

/// A generated file the caller may read: their own, or any for an admin.
/// Someone else's file is reported missing, not forbidden.
fn owned_generated(ctx: &HandlerContext, id: &str) -> Result<Generated, ProtocolError> {
    let doc = store::get_generated(&ctx.state.db, id)
        .map_err(internal)?
        .ok_or_else(|| ProtocolError::not_found("no such document"))?;
    if is_admin(ctx) || (doc.user_id.is_some() && doc.user_id == user_id(ctx)) {
        Ok(doc)
    } else {
        Err(ProtocolError::not_found("no such document"))
    }
}

const MAX_READ_BYTES: u32 = 512 * 1024;

#[handler(variant = "DocumentsGeneratedReadRequest", since = (1, 0))]
#[policy(UserSession)]
#[observed]
pub fn generated_read(
    req: &MessageBody,
    ctx: &HandlerContext,
) -> Result<MessageBody, ProtocolError> {
    use std::io::{Read, Seek, SeekFrom};
    let DocumentsPayload::GeneratedReadRequest { id, offset, length } = payload(req)? else {
        return Err(ProtocolError::bad_request("expected GeneratedReadRequest"));
    };
    let doc = owned_generated(ctx, id)?;
    let path = store::generated_path(&doc.id, doc.format).map_err(internal)?;
    let mut file = std::fs::File::open(&path)
        .map_err(|_| ProtocolError::not_found("the file is no longer on this node"))?;
    let total_size = file.metadata().map_err(internal)?.len();
    let length = (*length).min(MAX_READ_BYTES) as u64;
    let start = (*offset).min(total_size);
    let end = start.saturating_add(length).min(total_size);
    file.seek(SeekFrom::Start(start)).map_err(internal)?;
    let mut bytes = vec![0u8; (end - start) as usize];
    file.read_exact(&mut bytes).map_err(internal)?;
    reply(DocumentsPayload::GeneratedReadResponse {
        bytes,
        total_size,
        mime: doc.format.mime().into(),
    })
}

#[handler(variant = "DocumentsGeneratedDeleteRequest", since = (1, 0))]
#[policy(UserSession)]
#[observed]
pub fn generated_delete(
    req: &MessageBody,
    ctx: &HandlerContext,
) -> Result<MessageBody, ProtocolError> {
    let DocumentsPayload::GeneratedDeleteRequest { id } = payload(req)? else {
        return Err(ProtocolError::bad_request(
            "expected GeneratedDeleteRequest",
        ));
    };
    let doc = owned_generated(ctx, id)?;
    let deleted = store::delete_generated(&ctx.state.db, &doc.id).map_err(internal)?;
    reply(DocumentsPayload::GeneratedDeleteResponse { deleted })
}

/// Documents a chat answer created, for `ChatStreamEnd`: those made in its
/// conversation from `since` up to `until`, when the next question was asked. A
/// failure here only costs the attachment card, never the answer.
pub(crate) fn session_documents(
    db: &DbPool,
    org_id: Option<&str>,
    user_id: &str,
    session_id: &str,
    since: &str,
    until: Option<&str>,
) -> Vec<GeneratedDocument> {
    let org = org_id.unwrap_or(DEFAULT_ORG_ID);
    match store::generated_in_session(db, org, user_id, session_id, since, until) {
        Ok(rows) if rows.is_empty() => Vec::new(),
        Ok(rows) => {
            let names = purpose_names(db, org);
            rows.into_iter()
                .map(|d| generated_wire(d, &names))
                .collect()
        }
        Err(e) => {
            tracing::warn!(error = %format!("{e:#}"), "chat documents lookup failed");
            Vec::new()
        }
    }
}
