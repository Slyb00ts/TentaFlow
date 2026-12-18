// =============================================================================
// File: documents/mod.rs - document generation (DOCX, PPTX, XLSX, PDF)
// Purpose: a model writes a format-neutral spec (`spec`), the organization's
//          templates and brand kit decide the look, and the writers here turn
//          one into a file. Every writer is pure Rust and in-process (Typst for
//          PDF and chart images, rust_xlsxwriter, an own OOXML writer over the
//          client's .dotx/.potx), so the same document comes out of a server
//          and of a phone without a network.
// =============================================================================

pub mod brand;
pub mod charts;
pub mod docx;
pub mod fonts;
pub mod markdown;
pub mod ooxml;
pub mod pdf;
pub mod pptx;
pub mod service;
pub mod spec;
pub mod store;
pub mod typst_engine;
pub mod xlsx;

use std::fmt;

use brand::BrandKit;

/// Why a document could not be written.
#[derive(Debug, Clone, PartialEq)]
pub enum RenderError {
    /// The client's template file is unreadable or not an Office file of the
    /// expected kind.
    Template(String),
    /// A file the document needs (template, font, logo) has not reached this
    /// node yet.
    MissingFile(String),
    /// A bug or limit of the engine itself.
    Engine(String),
}

impl fmt::Display for RenderError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Template(m) => write!(f, "template: {m}"),
            Self::MissingFile(m) => write!(f, "missing file: {m}"),
            Self::Engine(m) => write!(f, "{m}"),
        }
    }
}

impl std::error::Error for RenderError {}

/// A logo ready for every writer: PNG for Office files, the original SVG
/// (when it was one) for the PDF, which keeps it vector.
#[derive(Debug, Clone)]
pub struct Logo {
    pub png: Vec<u8>,
    pub svg: Option<Vec<u8>>,
    pub width_px: u32,
    pub height_px: u32,
}

/// An uploaded brand font, with what the font file says about itself.
#[derive(Debug, Clone)]
pub struct FontBytes {
    pub family: String,
    pub bold: bool,
    pub italic: bool,
    pub bytes: Vec<u8>,
}

/// Binary assets of the brand kit, loaded from the document file store.
#[derive(Debug, Clone, Default)]
pub struct Assets {
    /// Parsed uploaded fonts (for Typst).
    pub fonts: Vec<typst::text::Font>,
    /// The same fonts as files (for writers that embed them).
    pub font_files: Vec<FontBytes>,
    pub logo_light: Option<Logo>,
    pub logo_dark: Option<Logo>,
}

/// Everything a writer needs besides the spec and the template.
pub struct RenderContext<'a> {
    pub brand: &'a BrandKit,
    pub assets: &'a Assets,
    /// Date a document without its own date is dated with.
    pub today: chrono::NaiveDate,
}

impl RenderContext<'_> {
    pub fn document_date(&self, spec: &spec::DocumentSpec) -> String {
        self.brand.format_date(spec.date.unwrap_or(self.today))
    }
}

/// One finding of a template inspection: something the writer looks for in
/// the client's file, whether it is there, and what is used instead.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct TemplateCheck {
    /// Stable id of the check (`heading_styles`, `table_style`, ...); the
    /// dashboard translates it.
    pub key: String,
    pub ok: bool,
    /// What was found (style ids, layout names) or what replaces a missing
    /// piece.
    pub detail: String,
}
