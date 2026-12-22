// =============================================================================
// Plik: services/document/rasterize.rs
// Opis: Rasteryzacja PDF → obrazy stron (RAG E1.4) przez pdfium-render +
//       dynamicznie ładowany libpdfium (native-libs). Generation-only: bierze
//       bajty PDF, renderuje STRUMIENIOWO stronę po stronie i emituje gotowy
//       PNG przez callback (szczyt pamięci O(1 strona), nie O(N stron) - patrz
//       `rasterize_pdf_streaming`). Cap-y anti-DoS: liczba stron, rozmiar
//       wejścia, piksele/stronę.
// Przykład:
//     rasterize_pdf_streaming(&pdf_bytes, 150.0, 0.., |page| {
//         // `page.png` to gotowy bufor PNG jednej strony
//         tx.blocking_send(page).map_err(|_| SinkClosed)
//     })?;
// =============================================================================

use std::path::PathBuf;
use std::sync::OnceLock;
use std::time::Duration;

use parking_lot::{Mutex, MutexGuard};
use pdfium_render::prelude::*;

use super::{MAX_PAGE_PIXELS, MAX_PDF_INPUT_BYTES, MAX_PDF_PAGES, PDF_POINTS_PER_INCH};

/// The pdfium of the process, bound on first use. The `thread_safe` feature of `pdfium-render`
/// makes its types `Send` and `Sync` and serializes nothing: that is up to [`PDFIUM_TURN`].
///
/// Wynik `bind_to_library` cache'ujemy: ponowne dlopen tego samego .so przy każdej
/// stronie byłoby marnotrawstwem. `Result` przechowuje błąd jako `String`, bo
/// `PdfiumError` nie jest `Clone`/`Send`-friendly do trzymania w `OnceLock`.
///
/// Trzymamy `&'static Pdfium` przez `Box::leak`: `Drop` woła
/// `FPDF_DestroyLibrary`, a libpdfium wnosi WŁASNY, statycznie zbundlowany
/// libc++. Wywołanie destroy przy teardownie procesu (atexit) ściga się z
/// niszczeniem innych globali C++ → „double free / corruption". Pdfium ma żyć
/// przez cały czas trwania procesu (długowieczny serwer), więc świadomie
/// rezygnujemy z destroy - to poprawne zachowanie produkcyjne, nie obejście.
static PDFIUM: OnceLock<Result<&'static Pdfium, String>> = OnceLock::new();

/// pdfium allows many open documents but one call at a time in the whole process, whichever of
/// them it is about (`fpdfview.h`). Loading, drawing, reading text and closing are such calls;
/// two at once corrupt the heap. The lock has to hand turns over fairly, as this one does: a
/// person who opens a page would otherwise lose to documents that draw one page after another.
static PDFIUM_TURN: Mutex<()> = Mutex::new(());

/// A document that stays open while other documents have their turns at pdfium. Opening it, each
/// drawing and closing it take a turn of their own, so a thread that holds pdfium must neither
/// call its methods nor drop it.
struct OpenDocument<'a> {
    document: PdfDocument<'a>,
    pages: u32,
    /// Taken in `drop`. Fields are dropped in the order they are declared in, so `document` is
    /// closed before pdfium is let go, also when a panic ends the reading.
    closing: Option<MutexGuard<'static, ()>>,
}

impl<'a> OpenDocument<'a> {
    fn open(bytes: &'a [u8]) -> Result<Self, RasterizeError> {
        let _turn = PDFIUM_TURN.lock();
        let document = pdfium()?.load_pdf_from_byte_slice(bytes, None)?;
        let pages = u32::try_from(document.pages().len()).unwrap_or(0);
        if pages == 0 {
            return Err(RasterizeError::EmptyDocument);
        }
        Ok(Self {
            document,
            pages,
            closing: None,
        })
    }

    fn draw(&self, index: u32, dpi: f32) -> Result<image::RgbImage, RasterizeError> {
        let _turn = PDFIUM_TURN.lock();
        draw_page(&self.document, index, dpi, MAX_PAGE_PIXELS)
    }
}

impl Drop for OpenDocument<'_> {
    fn drop(&mut self) {
        self.closing = Some(PDFIUM_TURN.lock());
    }
}

fn pdfium() -> Result<&'static Pdfium, RasterizeError> {
    let slot = PDFIUM.get_or_init(|| {
        let lib_path = locate_pdfium_library()
            .ok_or_else(|| "nie znaleziono libpdfium (native-libs/lib-dynamic)".to_string())?;
        let bindings = Pdfium::bind_to_library(&lib_path)
            .map_err(|e| format!("bind_to_library({}): {e}", lib_path.display()))?;
        Ok(&*Box::leak(Box::new(Pdfium::new(bindings))))
    });
    match slot {
        Ok(p) => Ok(*p),
        Err(e) => Err(RasterizeError::LibraryUnavailable(e.clone())),
    }
}

/// Czy pdfium da się w ogóle załadować na tej maszynie.
///
/// `native-libs/` nie jest commitowane (patrz CLAUDE.md - każdy buduje lokalnie),
/// więc świeży checkout tej biblioteki nie ma. Test, który z tego powodu PADA,
/// uczy ignorowania czerwonego; test, który się pomija z podanym powodem, nadal
/// biegnie wszędzie tam, gdzie biblioteka jest.
pub fn pdfium_available() -> bool {
    pdfium().is_ok()
}

/// Lokalizuje `libpdfium.{so,dylib,dll}` w runtime. Kolejność:
///   1. `TENTAFLOW_PDFIUM_LIB` (jawny override pliku - używany w testach/CI).
///   2. Katalog binarki (`tentaflow/build.rs` kopiuje lib-dynamic obok exe).
///   3. `<repo_root>/native-libs/<platform>/lib-dynamic/` (drzewo źródeł).
/// Zwraca pierwszą istniejącą ścieżkę albo `None`.
fn locate_pdfium_library() -> Option<PathBuf> {
    let lib_name = Pdfium::pdfium_platform_library_name();

    if let Ok(explicit) = std::env::var("TENTAFLOW_PDFIUM_LIB") {
        let p = PathBuf::from(explicit);
        if p.is_file() {
            return Some(p);
        }
    }

    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            let candidate = dir.join(&lib_name);
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }

    if let Some(platform) = native_platform() {
        for root in repo_root_candidates() {
            let candidate = root
                .join("native-libs")
                .join(&platform)
                .join("lib-dynamic")
                .join(&lib_name);
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }

    None
}

/// Ścieżki-kandydaci na korzeń repozytorium (zawiera `tentaflow-core/Cargo.toml`
/// + `native-libs/`). Probujemy CARGO_MANIFEST_DIR (build-time), cwd i katalog
/// binarki - wspinając się w górę aż znajdziemy `native-libs/`.
fn repo_root_candidates() -> Vec<PathBuf> {
    let mut starts: Vec<PathBuf> = Vec::new();
    if let Some(manifest) = option_env!("CARGO_MANIFEST_DIR") {
        starts.push(PathBuf::from(manifest));
    }
    if let Ok(cwd) = std::env::current_dir() {
        starts.push(cwd);
    }
    if let Ok(exe) = std::env::current_exe() {
        if let Some(parent) = exe.parent() {
            starts.push(parent.to_path_buf());
        }
    }

    let mut roots: Vec<PathBuf> = Vec::new();
    for start in starts {
        let mut cur: Option<&std::path::Path> = Some(start.as_path());
        while let Some(dir) = cur {
            if dir.join("native-libs").is_dir() {
                roots.push(dir.to_path_buf());
                break;
            }
            cur = dir.parent();
        }
    }
    roots
}

/// Platforma w konwencji native-libs (`linux-x86_64`, `macos-arm64`, …).
/// Lustro `tentaflow/build.rs::native_platform`, ale czytane z `cfg!` runtime.
fn native_platform() -> Option<String> {
    let arch = if cfg!(target_arch = "x86_64") {
        "x86_64"
    } else if cfg!(target_arch = "aarch64") {
        if cfg!(target_os = "linux") {
            "aarch64"
        } else {
            "arm64"
        }
    } else {
        return None;
    };
    let os = if cfg!(target_os = "linux") {
        "linux"
    } else if cfg!(target_os = "macos") {
        "macos"
    } else if cfg!(target_os = "windows") {
        "windows"
    } else {
        return None;
    };
    Some(format!("{os}-{arch}"))
}

/// Błędy rasteryzacji. Rozdzielone, żeby executor mapował "brak biblioteki" na
/// czytelny komunikat, a "PDF za duży/uszkodzony" na inny.
#[derive(Debug, thiserror::Error)]
pub enum RasterizeError {
    #[error("libpdfium niedostępny: {0}")]
    LibraryUnavailable(String),
    #[error("PDF za duży: {0} bajtów > limit {1}")]
    InputTooLarge(usize, usize),
    #[error("PDF nie ma stron")]
    EmptyDocument,
    /// The whole document was asked for and does not fit [`MAX_PDF_PAGES`].
    #[error("PDF ma więcej stron niż limit {MAX_PDF_PAGES}")]
    TooManyPages,
    /// Other documents kept pdfium for longer than a person should wait for one page.
    #[error("pdfium jest zajęty innym dokumentem")]
    Busy,
    #[error("błąd pdfium: {0}")]
    Pdfium(String),
}

impl From<PdfiumError> for RasterizeError {
    fn from(e: PdfiumError) -> Self {
        RasterizeError::Pdfium(e.to_string())
    }
}

/// Jedna zrasteryzowana strona PDF zakodowana już do PNG. Streaming-producer
/// emituje ją natychmiast po wyrenderowaniu, więc surowy bufor RGB strony nie
/// żyje dłużej niż czas kodowania jednej strony (szczyt pamięci O(1 strona)).
#[derive(Debug, Clone)]
pub struct PageRender {
    /// Indeks strony 0-bazowy (kolejność = kolejność wejścia/merge).
    pub index: u32,
    /// Gotowy bufor PNG tej strony.
    pub png: Vec<u8>,
}

/// Sygnał, że konsument zamknął odbiornik (kanał `Closed`). Producent przerywa
/// pętlę renderu i zamyka dokument - nie ma sensu renderować dalej, skoro
/// nikt nie odbiera. To NIE jest błąd rasteryzacji, tylko żądanie zatrzymania.
#[derive(Debug)]
pub struct SinkClosed;

/// Strumieniowa rasteryzacja PDF: ładuje dokument RAZ, renderuje strony po
/// kolei i dla każdej od razu emituje gotowy PNG przez `sink`. Surowy RGB
/// strony jest kodowany do PNG i porzucany w tej samej iteracji, więc szczyt
/// pamięci to JEDNA strona (RGB + PNG), niezależnie od liczby stron w PDF -
/// w przeciwieństwie do materializacji wszystkich stron w `Vec` przed parse.
///
/// `dpi` to docelowa rozdzielczość renderu (PDF 72 pt = 1 cal); `pages` to
/// rosnące indeksy stron do renderu - pierwszy spoza dokumentu kończy render, więc
/// `0..` to cały dokument, a krótka lista pozwala wołającemu renderować porcjami.
/// Więcej stron niż [`MAX_PDF_PAGES`] to błąd przed
/// pierwszą stroną: ucięty dokument wyglądałby jak cały.
/// Anti-DoS: rozmiar wejścia, liczba stron i piksele/stronę są limitowane (przy
/// przekroczeniu strona jest skalowana w dół do [`super::MAX_PAGE_PIXELS`]).
///
/// `sink` zwraca `Err(SinkClosed)`, gdy odbiornik (bounded channel) został
/// zamknięty - wtedy pętla kończy się wcześnie bez błędu. Funkcja jest blokująca
/// (FFI pdfium + kodowanie PNG): wołaj ją z `spawn_blocking`, a `sink` niech
/// robi `tx.blocking_send(...)`, by backpressure kanału ograniczał liczbę stron
/// trzymanych jednocześnie w pamięci.
///
/// Returns the number of pages handed over. The document is loaded once and stays open to the
/// end, but pdfium is held only to load it, to draw each page and to close it: `sink` waits for a
/// model that may need minutes for a page, and other documents have to be read and looked at
/// meanwhile.
pub fn rasterize_pdf_streaming(
    bytes: &[u8],
    dpi: f32,
    pages: impl IntoIterator<Item = u32>,
    mut sink: impl FnMut(PageRender) -> Result<(), SinkClosed>,
) -> Result<u32, RasterizeError> {
    if bytes.len() > MAX_PDF_INPUT_BYTES {
        return Err(RasterizeError::InputTooLarge(
            bytes.len(),
            MAX_PDF_INPUT_BYTES,
        ));
    }

    let document = OpenDocument::open(bytes)?;
    let dpi = if dpi.is_finite() && dpi > 0.0 {
        dpi
    } else {
        150.0
    };

    let mut emitted: u32 = 0;
    for index in pages_to_render(pages, document.pages)? {
        let rgb_image = document.draw(index, dpi)?;
        let (w, h) = (rgb_image.width(), rgb_image.height());
        // Koduj do PNG i porzuć RGB w tej samej iteracji - surowy bufor strony
        // (potencjalnie dziesiątki MPix×3) nie przeżywa iteracji.
        let png = encode_rgb_png(&rgb_image.into_raw(), w, h)
            .map_err(|e| RasterizeError::Pdfium(format!("PNG encode: {e}")))?;
        // `blocking_send` w sink'u wprowadza backpressure: jeśli kanał pełny,
        // producent czeka aż konsument odbierze - nie renderuje stron na zapas.
        if sink(PageRender { index, png }).is_err() {
            // Konsument odszedł (Closed) - zatrzymaj render.
            break;
        }
        emitted += 1;
    }

    Ok(emitted)
}

fn draw_page(
    document: &PdfDocument<'_>,
    index: u32,
    dpi: f32,
    max_pixels: u64,
) -> Result<image::RgbImage, RasterizeError> {
    let page = document.pages().get(index as i32)?;
    let (width, height) =
        target_dimensions(page.width().value, page.height().value, dpi, max_pixels);
    let config = PdfRenderConfig::new()
        .set_target_width(width)
        .set_target_height(height);
    let bitmap = page.render_with_config(&config)?;
    let image = bitmap.as_image()?.to_rgb8();
    Ok(image)
}

/// Draws the page numbered `index`, for a person who looks at one page at a time, and says how
/// many pages the document has; there is no picture when it has no such page. Unlike a reading of
/// the whole document, this takes a document of any length and does not wait for as long as the
/// indexing of another one may take.
pub fn rasterize_pdf_page(
    bytes: &[u8],
    dpi: f32,
    max_pixels: u64,
    index: u32,
) -> Result<(Option<image::RgbImage>, u32), RasterizeError> {
    if bytes.len() > MAX_PDF_INPUT_BYTES {
        return Err(RasterizeError::InputTooLarge(
            bytes.len(),
            MAX_PDF_INPUT_BYTES,
        ));
    }
    let _turn = PDFIUM_TURN
        .try_lock_for(Duration::from_secs(15))
        .ok_or(RasterizeError::Busy)?;
    let document = pdfium()?.load_pdf_from_byte_slice(bytes, None)?;
    let total = u32::try_from(document.pages().len()).unwrap_or(0);
    if total == 0 {
        return Err(RasterizeError::EmptyDocument);
    }
    let picture = (index < total)
        .then(|| draw_page(&document, index, dpi, max_pixels))
        .transpose()?;
    Ok((picture, total))
}

/// The asked pages that a document of `total` pages has.
fn pages_to_render(
    pages: impl IntoIterator<Item = u32>,
    total: u32,
) -> Result<Vec<u32>, RasterizeError> {
    let limit = MAX_PDF_PAGES as usize;
    let wanted: Vec<u32> = pages
        .into_iter()
        .take_while(|index| *index < total)
        .take(limit + 1)
        .collect();
    if wanted.len() > limit {
        return Err(RasterizeError::TooManyPages);
    }
    Ok(wanted)
}

/// Wynik szybkiej ekstrakcji warstwy tekstowej PDF (FPDFText). `markdown` to
/// treść wszystkich stron złączona separatorem stron; `total_chars` służy do
/// heurystyki "czy ten PDF ma użyteczną warstwę tekstową" (skan → ~0).
#[derive(Debug, Clone)]
pub struct PdfTextResult {
    pub image_pages: Vec<u32>,
    /// The document has more pages than were read or, with `inspect`, parts that are not in
    /// its text layer.
    pub incomplete: bool,
    /// Tekst wszystkich (do `max_pages`) stron złączony separatorem stron.
    pub markdown: String,
    /// Liczba stron, z których faktycznie wyciągnięto tekst (≤ `max_pages`).
    pub page_count: usize,
    /// Łączna liczba znaków wyekstrahowanego tekstu (bez separatorów). Wejście
    /// heurystyki text-vs-vision: `total_chars / page_count`.
    pub total_chars: usize,
}

/// Separator wstawiany między tekstem kolejnych stron w `PdfTextResult.markdown`.
/// Pusta linia (jak akapit w markdown) - chunker dalej dzieli po treści.
const PDF_TEXT_PAGE_SEPARATOR: &str = "\n\n";

/// Szybka ścieżka ingestu PDF: wyciąga GOTOWĄ warstwę tekstową (FPDFText) bez
/// rasteryzacji i bez modelu vision. Dla PDF z osadzonym tekstem (np. oficjalne
/// publikacje `*_TXT.pdf`) zwraca treść w sekundy, podczas gdy render+vision
/// strona-po-stronie zajmuje minuty. Skany/obrazy nie mają warstwy tekstowej -
/// zwrócą `total_chars` ≈ 0, co woła decyzję o przejściu na ścieżkę vision
/// (patrz `MIN_TEXT_LAYER_CHARS_PER_PAGE`).
///
/// Reużywa współdzielonego uchwytu `pdfium()` i tego samego procesowego mutexu
/// co rasteryzacja (cała praca pdfium serializowana - inwariant z
/// `rasterize_pdf_streaming`). Respektuje te same cap-y co render: rozmiar
/// wejścia (`MAX_PDF_INPUT_BYTES`) i `max_pages`.
pub fn extract_pdf_text(bytes: &[u8], max_pages: usize, inspect: bool) -> Result<PdfTextResult, RasterizeError> {
    if bytes.len() > MAX_PDF_INPUT_BYTES {
        return Err(RasterizeError::InputTooLarge(
            bytes.len(),
            MAX_PDF_INPUT_BYTES,
        ));
    }

    // One turn for the whole text: nothing in here waits for a model.
    let _turn = PDFIUM_TURN.lock();
    let pdfium = pdfium()?;
    let document = pdfium.load_pdf_from_byte_slice(bytes, None)?;

    let total: i32 = document.pages().len();
    if total <= 0 {
        return Err(RasterizeError::EmptyDocument);
    }

    let limit: i32 = max_pages.min(i32::MAX as usize) as i32;
    let limit = limit.min(total);

    let mut pages: Vec<String> = Vec::with_capacity(limit as usize);
    let mut image_pages = Vec::new();
    let mut incomplete = limit < total || (inspect && !document.attachments().is_empty());
    for index in 0..limit {
        let page = document.pages().get(index)?;
        // FPDFText: treść warstwy tekstowej tej strony (pusta dla skanu/obrazu).
        // U+0002 is what pdfium leaves where a word was hyphenated across a
        // line; kept, it splits the word in two for every search.
        pages.push(page_text_with_tables(&page.text()?).replace('\u{2}', ""));
        if inspect {
            incomplete |= !page.annotations().is_empty();
            if pages.last().is_none_or(|text| text.trim().is_empty())
                || page.objects().iter().any(|obj| !matches!(obj.object_type(), PdfPageObjectType::Text | PdfPageObjectType::Path))
            {
                image_pages.push(index as u32);
            }
        }
    }
    // A repeating footer can be the only place that contains a contact address.
    if !inspect {
        strip_running_lines(&mut pages);
    }
    let page_count = pages.len();
    let total_chars = pages.iter().map(|page| page.chars().count()).sum();
    let markdown = pages.join(PDF_TEXT_PAGE_SEPARATOR);

    Ok(PdfTextResult {
        image_pages,
        incomplete,
        markdown,
        page_count,
        total_chars,
    })
}

/// One character of a page with its horizontal extent.
struct Glyph {
    c: char,
    left: f32,
    right: f32,
    size: f32,
}

/// A run of text on one line, apart from its neighbours by a column gap.
struct Cell {
    left: f32,
    right: f32,
    text: String,
}

/// Gap between two characters, in font sizes, that separates table cells.
/// A stretched space of justified text stays well under one font size.
const CELL_GAP_EM: f32 = 1.5;
/// Fewer columns read unambiguously as plain text: only from three on can a
/// row have an empty cell that the flat text silently closes up.
const MIN_TABLE_COLUMNS: usize = 3;

/// The page's text layer, with tables written as `| cell | cell |` rows.
///
/// The plain text layer drops empty cells, so a row "| | 120 000 | 12% … |"
/// and a row "| 120 000 | | 10 800 zł … |" both start with "120 000" and the
/// column each number stood in - the whole meaning of the table - is gone.
/// Character positions give it back. Text outside tables is returned exactly
/// as the text layer has it.
fn page_text_with_tables(text: &PdfPageText) -> String {
    let mut glyphs = Vec::new();
    for char in text.chars().iter() {
        let Some(c) = char.unicode_char() else {
            continue;
        };
        // A generated line break or space has no box of its own.
        let (left, right) = char
            .loose_bounds()
            .map(|bounds| (bounds.left().value, bounds.right().value))
            .unwrap_or((0.0, 0.0));
        glyphs.push(Glyph {
            c,
            left,
            right,
            size: char.scaled_font_size().value,
        });
    }
    lay_out_tables(&glyphs)
}

fn lay_out_tables(glyphs: &[Glyph]) -> String {
    let lines: Vec<&[Glyph]> = glyphs.split(|glyph| glyph.c == '\n').collect();
    let cells: Vec<Vec<Cell>> = lines.iter().map(|line| cells_of(line)).collect();
    let plain = |line: &[Glyph]| -> String { line.iter().map(|glyph| glyph.c).collect() };

    let mut out: Vec<String> = Vec::with_capacity(lines.len());
    let mut at = 0;
    while at < lines.len() {
        let block = cells[at..].iter().take_while(|row| row.len() >= 2).count();
        let rows = (block >= 2).then(|| table_rows(&cells[at..at + block])).flatten();
        match rows {
            Some(rows) => {
                out.extend(rows.into_iter().map(|row| format!("{row}\r")));
                at += block;
            }
            None => {
                out.push(plain(lines[at]));
                at += 1;
            }
        }
    }
    out.join("\n")
}

fn cells_of(line: &[Glyph]) -> Vec<Cell> {
    let mut cells: Vec<Cell> = Vec::new();
    let mut previous: Option<&Glyph> = None;
    for glyph in line.iter().filter(|glyph| !glyph.c.is_whitespace() && glyph.right > glyph.left) {
        let starts_cell = previous.map_or(true, |before| {
            glyph.left - before.right > CELL_GAP_EM * glyph.size.max(before.size)
        });
        match cells.last_mut() {
            Some(cell) if !starts_cell => {
                if previous.is_some_and(|before| glyph.left - before.right > 0.15 * glyph.size) {
                    cell.text.push(' ');
                }
                cell.text.push(glyph.c);
                cell.right = cell.right.max(glyph.right);
            }
            _ => cells.push(Cell {
                left: glyph.left,
                right: glyph.right,
                text: glyph.c.to_string(),
            }),
        }
        previous = Some(glyph);
    }
    cells
}

/// Rows of a block of multi-cell lines, or `None` when the block has too few
/// columns to be a table. Columns grow from the narrowest cells: a cell that
/// lies over one column belongs to it, a cell over several (a header spanning
/// them) is written in the first without merging them.
fn table_rows(block: &[Vec<Cell>]) -> Option<Vec<String>> {
    let mut by_width: Vec<&Cell> = block.iter().flatten().collect();
    by_width.sort_by(|a, b| (a.right - a.left).total_cmp(&(b.right - b.left)));
    let mut columns: Vec<(f32, f32)> = Vec::new();
    for cell in by_width {
        let mut over = columns
            .iter_mut()
            .filter(|(left, right)| cell.left < *right && *left < cell.right);
        match (over.next(), over.next()) {
            (None, _) => columns.push((cell.left, cell.right)),
            (Some(column), None) => *column = (column.0.min(cell.left), column.1.max(cell.right)),
            _ => {}
        }
    }
    if columns.len() < MIN_TABLE_COLUMNS {
        return None;
    }
    columns.sort_by(|a, b| a.0.total_cmp(&b.0));
    Some(
        block
            .iter()
            .map(|row| {
                let mut texts = vec![String::new(); columns.len()];
                for cell in row {
                    let column = columns
                        .iter()
                        .position(|(left, right)| cell.left < *right && *left < cell.right)
                        .unwrap_or(0);
                    if !texts[column].is_empty() {
                        texts[column].push(' ');
                    }
                    texts[column].push_str(&cell.text);
                }
                format!("| {} |", texts.join(" | "))
            })
            .collect(),
    )
}

/// Removes running headers and footers: a first or last line that, digits
/// aside, repeats on most pages ("Dziennik Ustaw – 5 – Poz. 1265"). Left in,
/// such a line lands in the middle of a sentence that crosses the page and is
/// read as part of the text.
fn strip_running_lines(pages: &mut [String]) {
    const MIN_PAGES: usize = 4;
    const MAX_LINE_CHARS: usize = 120;
    if pages.len() < MIN_PAGES {
        return;
    }
    let shape = |line: &str| -> Option<String> {
        let line = line.trim();
        (!line.is_empty() && line.chars().count() <= MAX_LINE_CHARS).then(|| {
            line.chars()
                .map(|c| if c.is_ascii_digit() { '0' } else { c })
                .collect::<String>()
                .replace("00", "0")
                .replace("00", "0")
        })
    };
    for last in [false, true] {
        let edge = |page: &str| -> Option<String> {
            let mut lines = page.lines().filter(|line| !line.trim().is_empty());
            let line = if last { lines.next_back() } else { lines.next() };
            line.and_then(shape)
        };
        let mut seen: std::collections::HashMap<String, usize> = std::collections::HashMap::new();
        for page in pages.iter() {
            if let Some(shape) = edge(page) {
                *seen.entry(shape).or_default() += 1;
            }
        }
        let Some((running, _)) = seen
            .into_iter()
            .filter(|(_, count)| *count * 2 > pages.len())
            .max_by_key(|(_, count)| *count)
        else {
            continue;
        };
        for page in pages.iter_mut() {
            if edge(page).as_deref() != Some(running.as_str()) {
                continue;
            }
            let kept: Vec<&str> = page.lines().collect();
            let at = if last {
                kept.iter().rposition(|line| !line.trim().is_empty())
            } else {
                kept.iter().position(|line| !line.trim().is_empty())
            };
            if let Some(at) = at {
                let mut kept = kept;
                kept.remove(at);
                *page = kept.join("\n");
            }
        }
    }
}

/// Koduje surowy bufor RGB8 (`w*h*3` bajtów) do PNG. Współdzielone przez
/// streaming-producer; trzymane tu, bo to część ścieżki rasteryzacji (RGB nie
/// opuszcza tej warstwy - executor dostaje od razu PNG).
fn encode_rgb_png(rgb: &[u8], width: u32, height: u32) -> Result<Vec<u8>, image::ImageError> {
    use image::ImageEncoder;
    let mut out = Vec::new();
    image::codecs::png::PngEncoder::new(&mut out).write_image(
        rgb,
        width,
        height,
        image::ExtendedColorType::Rgb8,
    )?;
    Ok(out)
}

/// Liczy docelowe wymiary renderu z wymiarów strony (w punktach) i DPI,
/// skalując w dół gdy `w*h` przekroczyłoby `max_pixels`
/// (anti-DoS: wielka strona × wysokie DPI = OOM). Zwraca co najmniej 1×1.
fn target_dimensions(width_pt: f32, height_pt: f32, dpi: f32, max_pixels: u64) -> (i32, i32) {
    let scale = dpi / PDF_POINTS_PER_INCH;
    let mut w = (width_pt.max(1.0) * scale).round().max(1.0) as f64;
    let mut h = (height_pt.max(1.0) * scale).round().max(1.0) as f64;

    let pixels = w * h;
    if pixels > max_pixels as f64 {
        let shrink = (max_pixels as f64 / pixels).sqrt();
        w = (w * shrink).floor().max(1.0);
        h = (h * shrink).floor().max(1.0);
    }

    (w as i32, h as i32)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{mpsc, Arc};

    /// A document whose page `n` is `72 + n` points wide, or nothing on a checkout without pdfium.
    fn pdf(pages: usize) -> Option<Vec<u8>> {
        if !pdfium_available() {
            eprintln!("skipped: no libpdfium (build scripts/native-libs/build-all.sh)");
            return None;
        }
        let kids: String = (0..pages).map(|n| format!("{} 0 R ", n + 3)).collect();
        let mut pdf = format!(
            "%PDF-1.4\n1 0 obj<</Type/Catalog/Pages 2 0 R>>endobj\n\
             2 0 obj<</Type/Pages/Count {pages}/Kids[{kids}]>>endobj\n"
        );
        for n in 0..pages {
            let (object, width) = (n + 3, n + 72);
            pdf += &format!(
                "{object} 0 obj<</Type/Page/Parent 2 0 R/MediaBox[0 0 {width} 72]>>endobj\n"
            );
        }
        pdf += "trailer<</Root 1 0 R>>\n%%EOF";
        Some(pdf.into_bytes())
    }

    /// The receiver of a scan waits for a model. With pdfium held all that time, an original of
    /// another file could not be opened in the project.
    #[test]
    fn another_document_is_drawn_while_the_receiver_of_a_page_is_busy() {
        let (Some(scan), Some(other)) = (pdf(3), pdf(5)) else {
            return;
        };
        let mut received = Vec::new();
        let emitted = rasterize_pdf_streaming(&scan, 72.0, 0.., |page| {
            let (picture, pages) = rasterize_pdf_page(&other, 72.0, MAX_PAGE_PIXELS, 4)
                .expect("a page of another document");
            assert_eq!((picture.unwrap().width(), pages), (76, 5));
            received.push(page.index);
            Ok(())
        })
        .unwrap();
        assert_eq!((emitted, received), (3, vec![0, 1, 2]));
    }

    /// Closing is a call into pdfium too: beside a call about another document it corrupts the
    /// heap, so it has to wait for its turn even when a panic ends the reading.
    #[test]
    fn a_document_left_by_a_panic_is_closed_in_its_turn() {
        let Some(scan) = pdf(2) else {
            return;
        };
        let over = Arc::new(AtomicBool::new(false));
        let (started, other_turn) = mpsc::channel();
        let reading = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            rasterize_pdf_streaming(&scan, 72.0, 0.., |_| {
                let (started, over) = (started.clone(), over.clone());
                std::thread::spawn(move || {
                    let _turn = PDFIUM_TURN.lock();
                    let _ = started.send(());
                    std::thread::sleep(Duration::from_millis(100));
                    over.store(true, Ordering::SeqCst);
                });
                let _ = other_turn.recv_timeout(Duration::from_secs(10));
                panic!("the receiver failed");
            })
        }));
        assert!(reading.is_err());
        assert!(
            over.load(Ordering::SeqCst),
            "closed during another turn at pdfium"
        );
    }

    #[test]
    fn input_too_large_is_rejected_before_pdfium() {
        // Bufor większy od limitu, ale to byle-co - odrzucamy zanim pdfium go
        // dotknie (nie potrzeba biblioteki, by ten cap zadziałał).
        let big = vec![0u8; MAX_PDF_INPUT_BYTES + 1];
        let err = rasterize_pdf_streaming(&big, 150.0, 0..10, |_| Ok(()))
            .expect_err("za duży PDF odrzucony");
        assert!(matches!(err, RasterizeError::InputTooLarge(_, _)));
    }

    #[test]
    fn a_whole_document_over_the_page_limit_is_refused_and_a_chosen_range_is_not() {
        assert_eq!(
            pages_to_render(0.., MAX_PDF_PAGES).unwrap().len(),
            MAX_PDF_PAGES as usize
        );
        assert!(matches!(
            pages_to_render(0.., MAX_PDF_PAGES + 1),
            Err(RasterizeError::TooManyPages)
        ));
        assert_eq!(pages_to_render(0..3, 5000).unwrap(), [0, 1, 2]);
        assert_eq!(pages_to_render([1, 4, 9], 5).unwrap(), [1, 4]);
    }

    #[test]
    fn anti_dos_pixel_cap_scales_down_huge_page() {
        // `native-libs/` is built locally and never committed, so a fresh
        // checkout has no pdfium. Skip with a reason instead of failing on a
        // missing optional prerequisite.
        if !pdfium_available() {
            eprintln!("pomijam: libpdfium niedostepny (zbuduj scripts/native-libs/build-all.sh)");
            return;
        }
        // Sztucznie ogromna strona (2000×2000 pt) przy 300 DPI dałaby
        // ~69 MPix; cap MAX_PAGE_PIXELS musi to przeskalować w dół.
        let (w, h) = target_dimensions(2000.0, 2000.0, 300.0, MAX_PAGE_PIXELS);
        assert!(
            (w as u64) * (h as u64) <= MAX_PAGE_PIXELS,
            "piksele po skalowaniu {}×{} <= {}",
            w,
            h,
            MAX_PAGE_PIXELS
        );
        assert!(w > 0 && h > 0);
    }
}
