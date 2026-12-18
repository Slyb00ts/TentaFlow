// =============================================================================
// File: documents/typst_engine.rs - Typst as an in-process layout engine
// Purpose: compiles Typst markup the writers generate into a PDF, or renders
//          one page into a PNG (charts embedded into DOCX and PPTX). The world
//          is closed: one main source, the files the job names (logos, chart
//          images) and the fonts handed over - no file system, no packages,
//          no network - so a document renders the same on a server and on a
//          phone, and generated markup can never read a host file.
// =============================================================================

use std::collections::HashMap;

use typst::diag::{FileError, FileResult, SourceDiagnostic};
use typst::foundations::{Bytes, Datetime, Duration};
use typst::syntax::{FileId, RootedPath, Source, VirtualPath, VirtualRoot};
use typst::text::{Font, FontBook};
use typst::utils::LazyHash;
use typst::{Library, LibraryExt, World};
use typst_layout::PagedDocument;

use super::fonts;
use super::RenderError;

/// One compilation: generated markup plus the binary files it references by
/// name (`image("logo.png")`).
pub struct TypstJob {
    pub source: String,
    pub files: HashMap<String, Vec<u8>>,
    /// Uploaded brand fonts, laid out before the bundled ones.
    pub fonts: Vec<Font>,
    pub today: chrono::NaiveDate,
}

struct JobWorld {
    library: LazyHash<Library>,
    book: LazyHash<FontBook>,
    fonts: Vec<Font>,
    main: Source,
    files: HashMap<String, Bytes>,
    today: chrono::NaiveDate,
}

impl World for JobWorld {
    fn library(&self) -> &LazyHash<Library> {
        &self.library
    }

    fn book(&self) -> &LazyHash<FontBook> {
        &self.book
    }

    fn main(&self) -> FileId {
        self.main.id()
    }

    fn source(&self, id: FileId) -> FileResult<Source> {
        if id == self.main.id() {
            Ok(self.main.clone())
        } else {
            Err(FileError::AccessDenied)
        }
    }

    fn file(&self, id: FileId) -> FileResult<Bytes> {
        let path = id.get().vpath().get_without_slash();
        self.files.get(path).cloned().ok_or(FileError::AccessDenied)
    }

    fn font(&self, index: usize) -> Option<Font> {
        self.fonts.get(index).cloned()
    }

    fn today(&self, _offset: Option<Duration>) -> Option<Datetime> {
        use chrono::Datelike;
        Datetime::from_ymd(
            self.today.year(),
            self.today.month() as u8,
            self.today.day() as u8,
        )
    }
}

fn world(job: TypstJob) -> Result<JobWorld, RenderError> {
    let mut all_fonts = job.fonts;
    all_fonts.extend(fonts::bundled().iter().cloned());
    let book = FontBook::from_fonts(&all_fonts);
    let path = VirtualPath::new("main.typ")
        .map_err(|e| RenderError::Engine(format!("typst path: {e:?}")))?;
    let main_id = FileId::new(RootedPath::new(VirtualRoot::Project, path));
    Ok(JobWorld {
        library: LazyHash::new(Library::default()),
        book: LazyHash::new(book),
        fonts: all_fonts,
        main: Source::new(main_id, job.source),
        files: job
            .files
            .into_iter()
            .map(|(name, bytes)| (name, Bytes::new(bytes)))
            .collect(),
        today: job.today,
    })
}

fn diagnostics(errors: &[SourceDiagnostic]) -> String {
    errors
        .iter()
        .take(5)
        .map(|e| e.message.to_string())
        .collect::<Vec<_>>()
        .join("; ")
}

fn compile(job: TypstJob) -> Result<PagedDocument, RenderError> {
    let world = world(job)?;
    let result = typst::compile::<PagedDocument>(&world).output;
    // Typst memoizes across compilations; bound the cache so a long-running
    // node does not keep every document it ever laid out.
    typst::comemo::evict(10);
    result.map_err(|errors| {
        // Generated markup failing to compile is an engine bug, not a model
        // mistake: the spec was validated before it was turned into markup.
        RenderError::Engine(format!("layout failed: {}", diagnostics(&errors)))
    })
}

pub fn pdf(job: TypstJob) -> Result<Vec<u8>, RenderError> {
    let document = compile(job)?;
    let options = typst_pdf::PdfOptions {
        creator: typst::foundations::Smart::Custom(Some("TentaFlow".into())),
        ..Default::default()
    };
    typst_pdf::pdf(&document, &options)
        .map_err(|errors| RenderError::Engine(format!("pdf export: {}", diagnostics(&errors))))
}

/// Renders the first page into a PNG at `pixels_per_pt` (2.0 = 144 dpi).
pub fn png_first_page(job: TypstJob, pixels_per_pt: f32) -> Result<Vec<u8>, RenderError> {
    let document = compile(job)?;
    let page = document
        .pages()
        .first()
        .ok_or_else(|| RenderError::Engine("layout produced no page".into()))?;
    let options = typst_render::RenderOptions {
        pixel_per_pt: typst::utils::Scalar::new(pixels_per_pt as f64),
        ..Default::default()
    };
    let pixmap = typst_render::render(page, &options);
    pixmap
        .encode_png()
        .map_err(|e| RenderError::Engine(format!("png encode: {e}")))
}

/// A Typst string literal holding `text` verbatim. Every piece of user or
/// model text enters the markup through this, never as markup, so `#`, `*`,
/// `$` or `]` in a document can neither format nor execute anything.
pub fn str_lit(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 2);
    out.push('"');
    for c in text.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => {}
            '\t' => out.push_str("\\t"),
            c if c.is_control() => {}
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// `rgb("#RRGGBB")` for a brand color.
pub fn color(hex: &str) -> String {
    format!("rgb(\"#{}\")", super::brand::ooxml_hex(hex))
}

/// A font list: the wanted family, then the bundled default and the
/// glyph-coverage fallback.
pub fn font_list(family: &str) -> String {
    let mut families = vec![family.to_string()];
    for f in [fonts::DEFAULT_FAMILY, fonts::FALLBACK_FAMILY] {
        if !families.iter().any(|x| x.eq_ignore_ascii_case(f)) {
            families.push(f.to_string());
        }
    }
    format!(
        "({},)",
        families
            .iter()
            .map(|f| str_lit(f))
            .collect::<Vec<_>>()
            .join(", ")
    )
}

/// A float as Typst reads it (always a dot, no exponent).
pub fn num(value: f64) -> String {
    let v = if value.is_finite() { value } else { 0.0 };
    format!("{v:.2}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn model_text_never_becomes_markup() {
        let hostile = "x\" + read(\"/etc/passwd\") + \"#import \\\"y\\\"";
        let source = format!(
            "#set page(width: 200pt, height: auto)\n#{}\n",
            str_lit(hostile)
        );
        let job = TypstJob {
            source,
            files: HashMap::new(),
            fonts: Vec::new(),
            today: chrono::NaiveDate::from_ymd_opt(2026, 12, 17).unwrap(),
        };
        let bytes = pdf(job).expect("escaped text compiles as plain text");
        assert!(bytes.starts_with(b"%PDF"));
    }
}
