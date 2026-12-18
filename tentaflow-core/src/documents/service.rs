// =============================================================================
// File: documents/service.rs - one entry point from a spec to a stored file
// Purpose: resolves the purpose a caller may use, loads the brand kit with its
//          fonts and logos and the purpose's template, renders on a blocking
//          thread and records the result in the node's document history. The
//          agent tool, the flow block and the dashboard preview all come
//          through here, so a document looks the same whoever asked for it.
// =============================================================================

use std::collections::BTreeMap;

use serde_json::{json, Value};

use crate::db::DbPool;

use super::brand::BrandKit;
use super::spec::{self, DocumentSpec, Format, SlideRole};
use super::store::{self, Generated, NewGenerated, Purpose};
use super::{docx, fonts, markdown, ooxml, pdf, pptx, typst_engine, xlsx};
use super::{Assets, FontBytes, Logo, RenderContext, RenderError};

/// Why a document was not created. `Invalid` and `NotAllowed` are for the
/// caller (a model repairs its spec, a user picks another purpose).
#[derive(Debug)]
pub enum GenerateError {
    Invalid(String),
    NotAllowed(String),
    Render(RenderError),
    Internal(anyhow::Error),
}

impl std::fmt::Display for GenerateError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Invalid(m) | Self::NotAllowed(m) => write!(f, "{m}"),
            Self::Render(e) => write!(f, "{e}"),
            Self::Internal(e) => write!(f, "{e:#}"),
        }
    }
}

impl From<anyhow::Error> for GenerateError {
    fn from(e: anyhow::Error) -> Self {
        Self::Internal(e)
    }
}

impl From<RenderError> for GenerateError {
    fn from(e: RenderError) -> Self {
        Self::Render(e)
    }
}

/// Who asks, for the purpose filter and the history row.
pub struct Caller<'a> {
    pub org_id: &'a str,
    pub user_id: Option<&'a str>,
    /// Admins manage purposes; a purpose limited to groups still applies to
    /// them when they generate, so this only lifts the `enabled` filter for
    /// previews.
    pub is_admin: bool,
}

/// Purposes the caller may generate with, in display order. A purpose with
/// no groups is open to everyone in the organization.
pub fn purposes_for(pool: &DbPool, caller: &Caller<'_>) -> anyhow::Result<Vec<Purpose>> {
    let groups = match caller.user_id {
        Some(uid) => store::user_group_ids(pool, uid)?,
        None => Vec::new(),
    };
    Ok(store::list_purposes(pool, caller.org_id)?
        .into_iter()
        .filter(|p| p.enabled)
        .filter(|p| p.group_ids.is_empty() || p.group_ids.iter().any(|g| groups.contains(g)))
        .collect())
}

/// Finds a purpose by id or by name (case-insensitive), among those the
/// caller may use.
pub fn resolve_purpose(
    pool: &DbPool,
    caller: &Caller<'_>,
    wanted: &str,
) -> Result<Purpose, GenerateError> {
    let wanted = wanted.trim();
    let allowed = purposes_for(pool, caller)?;
    let found = allowed.iter().find(|p| p.id == wanted).or_else(|| {
        let lower = wanted.to_lowercase();
        allowed.iter().find(|p| p.name.to_lowercase() == lower)
    });
    match found {
        Some(p) => Ok(p.clone()),
        None => {
            let names = allowed
                .iter()
                .map(|p| format!("{} ({})", p.name, p.id))
                .collect::<Vec<_>>()
                .join(", ");
            Err(GenerateError::NotAllowed(format!(
                "unknown document purpose '{wanted}'. Available: {names}"
            )))
        }
    }
}

/// Fonts and logos of a brand kit, read from the document file store. A file
/// that has not replicated to this node yet is a `MissingFile` error rather
/// than a silently different look.
pub fn load_assets(kit: &BrandKit) -> Result<Assets, RenderError> {
    let mut assets = Assets::default();
    for font in &kit.fonts {
        let bytes = read_required(&font.sha256, &font.file_name)?;
        assets
            .fonts
            .extend(fonts::parse_uploaded(std::slice::from_ref(&bytes)));
        assets.font_files.push(FontBytes {
            family: font.family.clone(),
            bold: font.bold,
            italic: font.italic,
            bytes,
        });
    }
    if let Some(logo) = &kit.logo_light {
        assets.logo_light = Some(load_logo(logo, &assets)?);
    }
    if let Some(logo) = &kit.logo_dark {
        assets.logo_dark = Some(load_logo(logo, &assets)?);
    }
    Ok(assets)
}

fn read_required(sha256: &str, name: &str) -> Result<Vec<u8>, RenderError> {
    match store::read_file(sha256) {
        Ok(Some(bytes)) => Ok(bytes),
        Ok(None) => Err(RenderError::MissingFile(format!(
            "{name} has not reached this node yet, try again in a moment"
        ))),
        Err(e) => Err(RenderError::Engine(format!("{name}: {e}"))),
    }
}

/// Logo height the SVG is rasterized at for Office files; Word and
/// PowerPoint scale it down, so this only bounds the sharpness.
const LOGO_RASTER_HEIGHT_PT: f64 = 120.0;

fn load_logo(logo: &super::brand::LogoFile, assets: &Assets) -> Result<Logo, RenderError> {
    let bytes = read_required(&logo.sha256, &logo.file_name)?;
    if logo.kind == "svg" {
        let mut files = std::collections::HashMap::new();
        files.insert("logo.svg".to_string(), bytes.clone());
        let png = typst_engine::png_first_page(
            typst_engine::TypstJob {
                source: format!(
                    "#set page(width: auto, height: auto, margin: 0pt, fill: none)\n#image(\"logo.svg\", height: {}pt)\n",
                    LOGO_RASTER_HEIGHT_PT
                ),
                files,
                fonts: assets.fonts.clone(),
                today: chrono::Local::now().date_naive(),
            },
            2.0,
        )?;
        let (width_px, height_px) = ooxml::png_size(&png)
            .ok_or_else(|| RenderError::Engine("rasterized logo is not a PNG".into()))?;
        Ok(Logo {
            png,
            svg: Some(bytes),
            width_px,
            height_px,
        })
    } else {
        let (width_px, height_px) = ooxml::png_size(&bytes).ok_or_else(|| {
            RenderError::Template(format!("{} is not a PNG image", logo.file_name))
        })?;
        Ok(Logo {
            png: bytes,
            svg: None,
            width_px,
            height_px,
        })
    }
}

/// Role -> layout part map as stored (`{"title": "ppt/slideLayouts/..."}`).
pub fn layout_roles(stored: &BTreeMap<String, String>) -> BTreeMap<SlideRole, String> {
    stored
        .iter()
        .filter_map(|(role, layout)| SlideRole::parse(role).map(|r| (r, layout.clone())))
        .collect()
}

/// Writes one document. CPU-bound; callers on the async runtime go through
/// `render_blocking`.
pub fn render(
    format: Format,
    spec: &DocumentSpec,
    kit: &BrandKit,
    assets: &Assets,
    template: Option<&[u8]>,
    layout_map: &BTreeMap<SlideRole, String>,
) -> Result<Vec<u8>, RenderError> {
    let ctx = RenderContext {
        brand: kit,
        assets,
        today: chrono::Local::now().date_naive(),
    };
    match format {
        Format::Pdf => pdf::write(spec, &ctx),
        Format::Xlsx => xlsx::write(spec, &ctx),
        Format::Docx => docx::write(spec, &ctx, template),
        Format::Pptx => pptx::write(spec, &ctx, template, layout_map),
    }
}

/// Everything `render` needs for one purpose and format, read up front so
/// the blocking part touches no database.
pub struct Prepared {
    pub purpose: Purpose,
    pub format: Format,
    pub kit: BrandKit,
    pub assets: Assets,
    pub template_id: Option<String>,
    pub template: Option<Vec<u8>>,
    pub layout_map: BTreeMap<SlideRole, String>,
}

pub fn prepare(pool: &DbPool, purpose: Purpose, format: Format) -> Result<Prepared, GenerateError> {
    if !purpose.formats.contains(&format) {
        let allowed = purpose
            .formats
            .iter()
            .map(|f| f.as_str())
            .collect::<Vec<_>>()
            .join(", ");
        return Err(GenerateError::NotAllowed(format!(
            "purpose '{}' does not produce {} files (allowed: {allowed})",
            purpose.name,
            format.as_str()
        )));
    }
    let kit = store::brand_kit(pool, &purpose.org_id)?;
    let assets = load_assets(&kit)?;
    let (template_id, template, layout_map) = if format.takes_template() {
        match store::active_template(pool, &purpose.id, format)? {
            Some(t) => {
                let bytes = read_required(&t.file_sha256, &t.file_name)?;
                (Some(t.id), Some(bytes), layout_roles(&t.layout_map))
            }
            None => (None, None, BTreeMap::new()),
        }
    } else {
        (None, None, BTreeMap::new())
    };
    Ok(Prepared {
        purpose,
        format,
        kit,
        assets,
        template_id,
        template,
        layout_map,
    })
}

pub async fn render_blocking(
    prepared: Prepared,
    spec: DocumentSpec,
) -> Result<(Prepared, Vec<u8>), GenerateError> {
    tokio::task::spawn_blocking(move || {
        let bytes = render(
            prepared.format,
            &spec,
            &prepared.kit,
            &prepared.assets,
            prepared.template.as_deref(),
            &prepared.layout_map,
        )?;
        Ok((prepared, bytes))
    })
    .await
    .map_err(|e| GenerateError::Internal(anyhow::anyhow!("render task: {e}")))?
}

/// What a caller asks for.
/// What a caller wrote: the structured spec, or Markdown (what a small model
/// writes reliably), turned into the same spec.
pub enum Content<'a> {
    Spec(&'a Value),
    Markdown {
        text: &'a str,
        title: Option<&'a str>,
        subtitle: Option<&'a str>,
    },
}

pub struct Request<'a> {
    pub purpose: &'a str,
    pub format: &'a str,
    pub file_name: Option<&'a str>,
    pub content: Content<'a>,
    /// `chat`, `flow`, `preview`, ... for the history.
    pub source: &'a str,
    /// Conversation the document belongs to, when there is one.
    pub session_id: Option<&'a str>,
}

/// Validates, renders and stores one document.
pub async fn generate(
    pool: &DbPool,
    caller: &Caller<'_>,
    request: &Request<'_>,
) -> Result<Generated, GenerateError> {
    let format = Format::parse(request.format).ok_or_else(|| {
        GenerateError::Invalid(format!(
            "unknown format '{}', use docx, pptx, xlsx or pdf",
            request.format
        ))
    })?;
    let purpose = resolve_purpose(pool, caller, request.purpose)?;
    let spec = match &request.content {
        Content::Spec(value) => spec::parse(value, format).map_err(|issues| {
            GenerateError::Invalid(format!(
                "the document spec has problems, fix them and call again:\n{}",
                spec::issues_text(&issues)
            ))
        })?,
        Content::Markdown {
            text,
            title,
            subtitle,
        } => {
            let converted = markdown::to_spec(text, *title, *subtitle, format);
            spec::parse(&converted.spec, format).map_err(|issues| {
                let listed: String = issues
                    .iter()
                    .take(40)
                    .map(|i| format!("- {}\n", converted.describe(i)))
                    .collect();
                GenerateError::Invalid(format!(
                    "the document has problems, fix them in the Markdown and call again:\n{listed}"
                ))
            })?
        }
    };
    let prepared = prepare(pool, purpose, format)?;
    let title = spec.title.clone();
    let (prepared, bytes) = render_blocking(prepared, spec).await?;
    let file_name = file_name(request.file_name, &title, format);
    let generated = store::save_generated(
        pool,
        &NewGenerated {
            org_id: caller.org_id,
            user_id: caller.user_id,
            purpose_id: Some(&prepared.purpose.id),
            template_id: prepared.template_id.as_deref(),
            format,
            title: &title,
            file_name: &file_name,
            source: request.source,
            session_id: request.session_id,
        },
        &bytes,
    )?;
    Ok(generated)
}

/// A safe download name: the requested one or the title, without path or
/// control characters, ending in the format's extension.
pub fn file_name(requested: Option<&str>, title: &str, format: Format) -> String {
    let base = requested
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(title);
    let ext = format.as_str();
    let base = base.strip_suffix(&format!(".{ext}")).unwrap_or(base);
    let mut clean: String = base
        .chars()
        .map(|c| match c {
            '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|' => '-',
            c if c.is_control() => ' ',
            c => c,
        })
        .collect::<String>()
        .trim()
        .trim_matches('.')
        .to_string();
    if clean.chars().count() > 120 {
        clean = clean
            .chars()
            .take(120)
            .collect::<String>()
            .trim()
            .to_string();
    }
    if clean.is_empty() {
        clean = "dokument".into();
    }
    format!("{clean}.{ext}")
}

/// A document showing every element, for template and brand kit previews.
pub fn sample_spec(purpose_name: &str, format: Format) -> DocumentSpec {
    let table = json!({
        "type": "table",
        "caption": "Przychody według regionu",
        "columns": [
            {"header": "Region", "format": "text"},
            {"header": "Przychód", "format": "currency"},
            {"header": "Zmiana r/r", "format": "percent"}
        ],
        "rows": [
            ["Północ", 1250000, 0.082],
            ["Południe", 980500, -0.031],
            ["Wschód", 640200, 0.124],
            ["Zachód", 1105000, 0.047]
        ],
        "totals": true
    });
    let chart = json!({
        "type": "chart",
        "kind": "bar",
        "title": "Przychód kwartalny",
        "categories": ["Q1", "Q2", "Q3", "Q4"],
        "series": [
            {"name": "2025", "values": [820000, 910000, 875000, 990000]},
            {"name": "2026", "values": [880000, 965000, 1010000, 1120000]}
        ],
        "format": "currency"
    });
    let value = match format {
        Format::Pptx => json!({
            "title": purpose_name,
            "subtitle": "Przykładowa prezentacja",
            "slides": [
                {"role": "title", "title": purpose_name, "subtitle": "Przykładowa prezentacja"},
                {"role": "section", "title": "Wyniki"},
                {"role": "content", "title": "Najważniejsze wnioski", "blocks": [
                    {"type": "list", "items": ["Przychód wzrósł o **8,2%**", "Nowy region Wschód", "Koszty stałe bez zmian"]}
                ]},
                {"role": "two_columns", "title": "Plan i ryzyka",
                 "blocks": [{"type": "list", "items": ["Rozbudowa zespołu", "Nowe produkty"]}],
                 "right": [{"type": "list", "items": ["Kurs walut", "Dostępność kadr"]}]},
                {"role": "chart", "title": "Przychód kwartalny", "blocks": [chart]},
                {"role": "table", "title": "Regiony", "blocks": [table]},
                {"role": "closing", "title": "Dziękujemy", "subtitle": "Pytania?"}
            ]
        }),
        Format::Xlsx => json!({
            "title": purpose_name,
            "sheets": [
                {"name": "Regiony", "columns": table["columns"], "rows": table["rows"], "totals": true,
                 "chart": {
                    "kind": "bar", "title": "Przychód według regionu",
                    "categories": ["Północ", "Południe", "Wschód", "Zachód"],
                    "series": [{"name": "Przychód", "values": [1250000, 980500, 640200, 1105000]}],
                    "format": "currency"
                }}
            ]
        }),
        Format::Docx | Format::Pdf => json!({
            "title": purpose_name,
            "subtitle": "Przykładowy dokument",
            "blocks": [
                {"type": "toc"},
                {"type": "heading", "level": 1, "text": "Podsumowanie"},
                {"type": "paragraph", "text": "To jest przykładowy dokument pokazujący **wszystkie elementy** szablonu: nagłówki, akapity, listy, tabele, wykresy i wskaźniki. Treść pochodzi z generatora, *wygląd* z szablonu i identyfikacji wizualnej."},
                {"type": "kpis", "items": [
                    {"label": "Przychód", "value": "3,98 mln zł", "note": "+5,1% r/r"},
                    {"label": "Klienci", "value": "1 248"},
                    {"label": "Marża", "value": "23,4%"}
                ]},
                {"type": "heading", "level": 2, "text": "Wyniki regionów"},
                table,
                {"type": "list", "ordered": true, "items": ["Utrzymać tempo w regionie Wschód", "Zbadać spadek na Południu", "Przygotować plan na 2027"]},
                {"type": "heading", "level": 2, "text": "Trend"},
                chart,
                {"type": "quote", "text": "Najlepszy kwartał w historii firmy.", "source": "Zarząd"}
            ]
        }),
    };
    spec::parse(&value, format).expect("the sample document is valid")
}
