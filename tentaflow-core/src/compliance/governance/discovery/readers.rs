// ============ File: readers.rs - Extract local evidence without treating partial or failed decoding as a clean document. ============

use super::{Document, Error, Result, Trace, MAX_TEXT};
use crate::compliance::governance::{
    id,
    jobs::{Attempt, Evidence},
};
use crate::services::document::{
    self,
    extract::{self, SourceKind},
    rasterize,
};
use crate::vision::OcrRunner;
use quick_xml::events::Event;
use rusqlite::params;
use std::collections::BTreeSet;
use std::io::{Cursor, Read};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tentaflow_protocol::compliance::TaskInput;

/// Time one document may keep the OCR lane after its first answer. Before that
/// answer the system may still be preparing its model, which is not the
/// document's fault and happens once.
const OCR_BUDGET: Duration = Duration::from_secs(600);
/// Pages rendered before they are read. The PDF library serves one caller at a
/// time, so ingest would wait for OCR if a page were read while holding it.
const PAGES_AT_ONCE: usize = 4;
/// How a picture is prepared for the OCR engine. A change here changes what the
/// engine sees, so pictures assessed under another revision are read again.
pub(super) const PICTURE: &str = "picture/2";

#[derive(Default)]
pub(super) struct Text {
    pub body: String,
    pub reason: Option<&'static str>,
    /// The document holds pictures, so its assessment depends on the OCR engine too.
    pub images: bool,
}

impl Text {
    fn append(&mut self, part: &str) {
        if part.is_empty() {
            return;
        }
        let room = MAX_TEXT.saturating_sub(self.body.len());
        let end = part.floor_char_boundary(part.len().min(room));
        if end < part.len() {
            self.reason = Some("text_size_limit")
        }
        self.body.push_str(&part[..end]);
        if self.body.len() < MAX_TEXT {
            self.body.push('\n');
        }
    }

    pub(super) fn warn(&mut self, reason: &'static str) {
        self.reason.get_or_insert(reason);
    }

    // Part of the document was not read at all. That outweighs doubts about the part that was.
    fn unread(&mut self, reason: &'static str) {
        self.reason = Some(reason);
    }
}

/// The OCR engine installed on this node and the version it goes by.
pub(super) struct Engine {
    runner: Arc<dyn OcrRunner>,
    pub model: &'static str,
    pub version: String,
    version_source: &'static str,
}

impl Engine {
    pub(super) fn installed() -> std::result::Result<Self, &'static str> {
        let runner = local_ocr().ok_or("ocr_unavailable")?;
        let (model, version, version_source) =
            runner.model_identity().map_err(|_| "ocr_unversioned")?;
        Ok(Self {
            runner,
            model,
            version,
            version_source,
        })
    }

    /// Pictures during whose reading the process ended three times. Whatever
    /// the cause, a fourth try would take the node down or hang it again.
    fn abandoned(&self, document: &Document<'_>) -> Result<BTreeSet<String>> {
        if document.retry {
            return Ok(BTreeSet::new());
        }
        let conn = document.db.read().map_err(|_| Error::Unavailable)?;
        let mut query = conn.prepare(
            "SELECT i.selection FROM ml_job_inputs i JOIN ml_job_attempts a
               ON a.org_id=i.org_id AND a.task_id=i.task_id AND a.attempt_id=i.attempt_id
             WHERE i.org_id=?1 AND i.asset_id=?2 AND i.version_id=?3 AND a.model_role='ocr'
               AND a.status='unknown' AND a.model_id=?4 AND a.model_version=?5
             GROUP BY i.selection HAVING count(*)>=3",
        )?;
        let input = document.input;
        let rows = query.query_map(
            params![
                document.org,
                input.asset_id,
                input.version_id,
                self.model,
                self.version
            ],
            |r| r.get(0),
        )?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }
}

struct Reader<'a, 'b> {
    document: &'a Document<'b>,
    trace: &'a Trace,
    executed: &'a mut bool,
    /// `None` leaves the pictures to the OCR lane and only notes that they exist.
    ocr: Option<std::result::Result<&'a Engine, &'static str>>,
    abandoned: BTreeSet<String>,
    answered: Option<Instant>,
    text: Text,
}

fn local_ocr() -> Option<Arc<dyn OcrRunner>> {
    if let Some(engine) = crate::vision::get_ocr_runner() {
        return Some(engine);
    }
    #[cfg(any(target_os = "macos", target_os = "ios"))]
    {
        use crate::vision::apple_ocr::AppleOcrEngine;
        // Opening the bridge loads a library that is never unloaded, so one engine serves the process.
        static ENGINE: std::sync::OnceLock<Arc<AppleOcrEngine>> = std::sync::OnceLock::new();
        if let Some(engine) = ENGINE.get() {
            return Some(engine.clone());
        }
        let engine = AppleOcrEngine::new();
        engine.ensure_bridge().ok()?;
        Some(ENGINE.get_or_init(|| Arc::new(engine)).clone())
    }
    #[cfg(not(any(target_os = "macos", target_os = "ios")))]
    {
        crate::vision::ensure_camera_ocr_runner();
        crate::vision::get_ocr_runner()
    }
}

/// The layers of a picture that hold print: its colours, and its opacity as dark
/// print on a light ground. Print in the colour of the transparent pixels around it,
/// whether black or white, shows in the opacity alone; print on an opaque ground, and
/// whatever lies under transparent pixels, in the colours. A layer of a single value
/// holds nothing, but a picture always keeps one.
fn layers(picture: &image::DynamicImage) -> Vec<image::RgbImage> {
    let colours = picture.to_rgb8();
    if !picture.color().has_alpha() {
        return vec![colours];
    }
    let pixels = picture.to_rgba8();
    let opacity = image::RgbImage::from_fn(pixels.width(), pixels.height(), |x, y| {
        image::Rgb([255 - pixels.get_pixel(x, y)[3]; 3])
    });
    let holds_print = |layer: &image::RgbImage| {
        let first = layer.pixels().next();
        layer.pixels().any(|pixel| Some(pixel) != first)
    };
    match (holds_print(&colours), holds_print(&opacity)) {
        (_, false) => vec![colours],
        (false, true) => vec![opacity],
        (true, true) => vec![colours, opacity],
    }
}

impl Reader<'_, '_> {
    fn spent(&self) -> bool {
        self.answered.is_some_and(|at| at.elapsed() > OCR_BUDGET)
    }

    fn image(&mut self, bytes: &[u8], selection: &str) -> Result<()> {
        self.text.images = true;
        let engine = match self.ocr {
            None => return Ok(()),
            Some(Err(reason)) => {
                self.text.warn(reason);
                return Ok(());
            }
            Some(Ok(engine)) => engine,
        };
        if self.abandoned.contains(selection) {
            self.text.warn("ocr_unreadable");
            return Ok(());
        }
        let mut reader = image::ImageReader::new(Cursor::new(bytes)).with_guessed_format()?;
        let mut limits = image::Limits::default();
        limits.max_image_width = Some(16_384);
        limits.max_image_height = Some(16_384);
        limits.max_alloc = Some(192 * 1024 * 1024);
        reader.limits(limits);
        let Ok(img) = reader.decode() else {
            self.text.warn("image_unreadable");
            return Ok(());
        };
        if u64::from(img.width()) * u64::from(img.height()) > document::MAX_PAGE_PIXELS {
            self.text.warn("image_too_large");
            return Ok(());
        }
        let mut input = self.document.input.clone();
        input.selection = selection.into();
        let operation = id();
        let mut unanswered = false;
        let mut words: Vec<String> = Vec::new();
        for layer in layers(&img) {
            match self.recognize(engine, &input, &operation, &layer)? {
                // The same print may stand in both layers.
                Some(lines) => {
                    let known = words.len();
                    for line in lines {
                        if !words[..known].contains(&line) {
                            words.push(line);
                        }
                    }
                }
                None => unanswered = true,
            }
        }
        let found = !words.is_empty();
        if found {
            self.text.append(&words.join("\n"));
            // The installed runner provides no confidence for unrecognized regions.
            self.text.warn("ocr_verification");
        }
        // An engine that failed may work later; one that saw no words will see none again.
        if unanswered {
            self.text.unread("ocr_unavailable");
        } else if !found {
            self.text.warn("ocr_unreadable");
        }
        Ok(())
    }

    /// The lines of print the engine sees in one layer, none when it sees no words, or
    /// `None` when it did not answer.
    fn recognize(
        &mut self,
        engine: &Engine,
        input: &TaskInput,
        operation: &str,
        layer: &image::RgbImage,
    ) -> Result<Option<Vec<String>>> {
        let mut failed = false;
        for retry in 0..2 {
            let attempt = Attempt::begin(
                self.document.db,
                self.trace,
                Evidence {
                    operation_id: operation.to_owned(),
                    parent_operation: None,
                    kind: "ocr".into(),
                    model: engine.model.into(),
                    version: engine.version.clone(),
                    version_source: engine.version_source.into(),
                    role: "ocr".into(),
                    node: self.trace.node.clone(),
                    inputs: vec![input.clone()],
                    personal: "unknown".into(),
                },
            )?;
            *self.executed = true;
            let source = if retry == 0 {
                layer
            } else {
                &image::imageops::contrast(layer, 20.0)
            };
            let lines = engine
                .runner
                .read_lines(source.as_raw(), source.width(), source.height());
            self.answered.get_or_insert_with(Instant::now);
            failed = lines.is_err();
            attempt.finish(if failed { "failed" } else { "completed" })?;
            if let Ok(mut lines) = lines {
                lines.retain(|line| !line.trim().is_empty());
                if !lines.is_empty() {
                    return Ok(Some(lines));
                }
            }
        }
        Ok((!failed).then(Vec::new))
    }

    fn pdf(&mut self, bytes: &[u8]) -> Result<()> {
        let pages = rasterize::extract_pdf_text(bytes, document::MAX_PDF_PAGES as usize, true)
            .map_err(|_| Error::Review("pdf_unreadable"))?;
        self.text.append(&pages.markdown);
        if pages.incomplete {
            self.text.warn("pdf_incomplete")
        }
        if pages.image_pages.is_empty() {
            return Ok(());
        }
        self.text.images = true;
        match self.ocr {
            None => return Ok(()),
            Some(Err(reason)) => {
                self.text.warn(reason);
                return Ok(());
            }
            Some(Ok(_)) => {}
        }
        for batch in pages.image_pages.chunks(PAGES_AT_ONCE) {
            if self.spent() {
                self.text.unread("pdf_incomplete");
                break;
            }
            let mut rendered = Vec::with_capacity(batch.len());
            let result = rasterize::rasterize_pdf_streaming(
                bytes,
                document::DEFAULT_RENDER_DPI,
                batch.iter().copied(),
                |page| {
                    rendered.push(page);
                    Ok(())
                },
            );
            if !matches!(result, Ok(count) if count as usize == batch.len()) {
                self.text.unread("pdf_incomplete");
            }
            for page in rendered {
                self.image(&page.png, &format!("page:{}", page.index + 1))?;
            }
        }
        Ok(())
    }

    fn office(&mut self, bytes: &[u8], kind: SourceKind) -> Result<()> {
        let mut package = zip::ZipArchive::new(Cursor::new(bytes))
            .map_err(|_| Error::Review("office_unreadable"))?;
        let mut budget = 64 * 1024 * 1024u64;
        if package.len() > 4096 {
            return Err(Error::Review("office_size_limit"));
        }
        let mut primary = false;
        let mut pictures = Vec::new();
        for i in 0..package.len() {
            let Ok(part) = package.by_index(i) else {
                self.text.warn("office_unreadable");
                continue;
            };
            if part.is_dir() {
                continue;
            }
            let name = part.name().to_owned();
            if part.size() > budget {
                return Err(Error::Review("office_size_limit"));
            }
            let mut raw = Vec::new();
            if part.take(budget + 1).read_to_end(&mut raw).is_err() {
                self.text.warn("office_unreadable");
                continue;
            }
            budget = budget
                .checked_sub(raw.len() as u64)
                .ok_or(Error::Review("office_size_limit"))?;
            if name.contains("/media/") {
                self.text.images = true;
                if self.ocr.is_some() {
                    pictures.push((i + 1, raw));
                }
            } else if name.ends_with(".xml") {
                primary |= match kind {
                    SourceKind::Docx => name == "word/document.xml",
                    SourceKind::Pptx => name.starts_with("ppt/slides/slide"),
                    SourceKind::Xlsx => name.starts_with("xl/worksheets/sheet"),
                    _ => false,
                };
                match xml_content(&raw) {
                    Ok(body) => self.text.append(&body),
                    Err(_) => self.text.warn("office_incomplete"),
                }
            } else if !name.ends_with(".rels") && !name.ends_with(".sigs") {
                self.text.warn("office_embedded_part");
            }
        }
        if !primary {
            self.text.warn("office_incomplete")
        }
        if kind == SourceKind::Xlsx && self.text.reason.is_none() {
            // The shared string table alone loses relationships across adjacent cells.
            match extract::xlsx_to_markdown(bytes) {
                Ok(s) => self.text.append(&s),
                Err(_) => self.text.warn("spreadsheet_incomplete"),
            }
        }
        // Last, so that a doubt about a picture does not stop the reading of the text above.
        for (part, picture) in pictures {
            if self.spent() {
                self.text.unread("office_incomplete");
                break;
            }
            self.image(&picture, &format!("part:{part}"))?;
        }
        Ok(())
    }
}

fn xml_content(bytes: &[u8]) -> Result<String> {
    let mut reader = quick_xml::Reader::from_reader(bytes);
    let mut buffer = String::new();
    let mut depth = 0u32;
    let invalid = || Error::Review("office_xml");
    loop {
        match reader.read_event().map_err(|_| invalid())? {
            Event::Eof => break,
            Event::DocType(_) => return Err(invalid()),
            Event::Text(v) => buffer.push_str(&v.decode().map_err(|_| invalid())?),
            Event::CData(v) => buffer.push_str(&v.decode().map_err(|_| invalid())?),
            Event::GeneralRef(v) => {
                buffer.push_str(&extract::reference_text(&v).ok_or_else(invalid)?)
            }
            Event::End(e) => {
                depth = depth.checked_sub(1).ok_or_else(invalid)?;
                if matches!(
                    extract::local_name(e.name().as_ref()),
                    b"p" | b"row" | b"si" | b"tr"
                ) {
                    buffer.push('\n')
                }
                if matches!(extract::local_name(e.name().as_ref()), b"c" | b"tc") {
                    buffer.push('\t')
                }
            }
            e @ (Event::Start(_) | Event::Empty(_)) => {
                if matches!(e, Event::Start(_)) {
                    depth += 1;
                }
                if depth > 256 {
                    return Err(invalid());
                }
                let part = match e {
                    Event::Start(p) | Event::Empty(p) => p,
                    _ => return Err(invalid()),
                };
                for attr in part.attributes() {
                    let attr = attr.map_err(|_| invalid())?;
                    if matches!(
                        extract::local_name(attr.key.as_ref()),
                        b"author" | b"descr" | b"title" | b"tooltip" | b"name" | b"email"
                    ) {
                        buffer.push('\n');
                        buffer.push_str(
                            &attr
                                .decoded_and_normalized_value(
                                    quick_xml::XmlVersion::Implicit1_0,
                                    reader.decoder(),
                                )
                                .map_err(|_| invalid())?,
                        );
                        buffer.push('\n');
                    }
                }
            }
            _ => {}
        }
        if buffer.len() > MAX_TEXT {
            return Err(invalid());
        }
    }
    if depth != 0 {
        return Err(invalid());
    }
    Ok(buffer)
}

/// What the bytes are. The declared type only decides where the bytes do not.
pub(super) fn kind(mime: &str, bytes: &[u8]) -> SourceKind {
    let magic = extract::classify_source("", bytes);
    if magic != SourceKind::Unknown {
        return magic;
    }
    match extract::classify_source(mime, bytes) {
        SourceKind::Text | SourceKind::Unknown if is_image(bytes) => SourceKind::Image,
        declared => declared,
    }
}

// A letter may begin with "BM" or "P3" like a bitmap does; only a picture has a readable header behind it.
fn is_image(bytes: &[u8]) -> bool {
    let plain = !bytes.contains(&0) && std::str::from_utf8(bytes).is_ok();
    match image::guess_format(bytes) {
        Ok(format) if plain => image::ImageReader::with_format(Cursor::new(bytes), format)
            .into_dimensions()
            .is_ok(),
        found => found.is_ok(),
    }
}

pub(super) fn read(
    document: &Document<'_>,
    trace: &Trace,
    kind: SourceKind,
    bytes: &[u8],
    ocr: Option<std::result::Result<&Engine, &'static str>>,
    executed: &mut bool,
) -> Result<Text> {
    let abandoned = match ocr {
        Some(Ok(engine)) => engine.abandoned(document)?,
        _ => BTreeSet::new(),
    };
    let mut r = Reader {
        document,
        trace,
        executed,
        ocr,
        abandoned,
        answered: None,
        text: Text::default(),
    };
    match kind {
        SourceKind::Pdf => r.pdf(bytes)?,
        SourceKind::Image => r.image(bytes, "image")?,
        SourceKind::Docx | SourceKind::Xlsx | SourceKind::Pptx => r.office(bytes, kind)?,
        SourceKind::Text | SourceKind::Unknown => {
            let s =
                std::str::from_utf8(bytes).map_err(|_| Error::Review("unsupported_encoding"))?;
            if s.contains('\0') || bytes.starts_with(b"PK\x03\x04") {
                return Err(Error::Review("unsupported_format"));
            }
            r.text.append(s);
            if s.contains('\u{fffd}') {
                r.text.warn("lossy_text")
            }
        }
    }
    Ok(r.text)
}

#[cfg(test)]
mod tests {
    use super::layers;
    use image::{DynamicImage, Rgb, RgbImage, Rgba, RgbaImage};

    /// Each mark of print is one pixel, on the ground given first.
    fn drawn(ground: [u8; 4], print: &[[u8; 4]]) -> Vec<RgbImage> {
        let mut picture = RgbaImage::from_pixel(5, 1, Rgba(ground));
        for (x, colour) in print.iter().enumerate() {
            picture.put_pixel(2 * x as u32, 0, Rgba(*colour));
        }
        layers(&DynamicImage::ImageRgba8(picture))
    }

    #[test]
    fn print_on_a_transparent_ground_reaches_the_engine_whatever_its_colour() {
        const BLACK: [u8; 4] = [0, 0, 0, 255];
        const WHITE: [u8; 4] = [255; 4];
        let dark_on_light =
            |marks: [u8; 5]| RgbImage::from_fn(5, 1, |x, _| Rgb([marks[x as usize]; 3]));

        let one_mark = dark_on_light([0, 255, 255, 255, 255]);
        assert_eq!(drawn([0; 4], &[BLACK]), [one_mark.clone()]);
        assert_eq!(drawn([255, 255, 255, 0], &[WHITE]), [one_mark]);
        assert!(drawn([0; 4], &[BLACK, WHITE]).contains(&dark_on_light([0, 255, 0, 255, 255])));

        // An opaque picture, and content somebody only made transparent, keep their colours.
        let colours = dark_on_light([0, 255, 255, 255, 255]);
        assert_eq!(drawn(WHITE, &[BLACK]), [colours.clone()]);
        assert_eq!(drawn([255, 255, 255, 0], &[[0; 4]]), [colours]);
    }
}
