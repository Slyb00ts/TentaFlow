// =============================================================================
// Plik: services/document/rasterize.rs
// Opis: Rasteryzacja PDF → obrazy stron (RAG E1.4) przez pdfium-render +
//       dynamicznie ładowany libpdfium (native-libs). Generation-only: bierze
//       bajty PDF, renderuje STRUMIENIOWO stronę po stronie i emituje gotowy
//       PNG przez callback (szczyt pamięci O(1 strona), nie O(N stron) - patrz
//       `rasterize_pdf_streaming`). Cap-y anti-DoS: liczba stron, rozmiar
//       wejścia, piksele/stronę.
// Przykład:
//     rasterize_pdf_streaming(&pdf_bytes, 150.0, 200, |page| {
//         // `page.png` to gotowy bufor PNG jednej strony
//         tx.blocking_send(page).map_err(|_| SinkClosed)
//     })?;
// =============================================================================

use std::path::PathBuf;
use std::sync::{Mutex, OnceLock};

use pdfium_render::prelude::*;

use super::{MAX_PAGE_PIXELS, MAX_PDF_INPUT_BYTES, PDF_POINTS_PER_INCH};

/// Globalny, leniwie inicjalizowany uchwyt pdfium. `pdfium-render` z feature
/// `thread_safe` serializuje wszystkie wywołania FFI wewnętrznym mutexem, więc
/// jeden współdzielony `Pdfium` jest bezpieczny dla wielu wątków tokio. Wynik
/// `bind_to_library` cache'ujemy: ponowne dlopen tego samego .so przy każdej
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

/// Procesowy mutex serializujący pracę pdfium (patrz `rasterize_pdf_streaming`).
fn render_lock() -> &'static Mutex<()> {
    static LOCK: OnceLock<Mutex<()>> = OnceLock::new();
    LOCK.get_or_init(|| Mutex::new(()))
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
/// pętlę renderu i porzuca pdfium-lock - nie ma sensu renderować dalej, skoro
/// nikt nie odbiera. To NIE jest błąd rasteryzacji, tylko żądanie zatrzymania.
#[derive(Debug)]
pub struct SinkClosed;

/// Strumieniowa rasteryzacja PDF: ładuje dokument RAZ, renderuje strony po
/// kolei i dla każdej od razu emituje gotowy PNG przez `sink`. Surowy RGB
/// strony jest kodowany do PNG i porzucany w tej samej iteracji, więc szczyt
/// pamięci to JEDNA strona (RGB + PNG), niezależnie od liczby stron w PDF -
/// w przeciwieństwie do materializacji wszystkich stron w `Vec` przed parse.
///
/// `dpi` to docelowa rozdzielczość renderu (PDF 72 pt = 1 cal); `max_pages`
/// ogranicza liczbę renderowanych stron (cap nadrzędny to [`super::MAX_PDF_PAGES`]).
/// Anti-DoS: rozmiar wejścia, liczba stron i piksele/stronę są limitowane (przy
/// przekroczeniu strona jest skalowana w dół do [`super::MAX_PAGE_PIXELS`]).
///
/// `sink` zwraca `Err(SinkClosed)`, gdy odbiornik (bounded channel) został
/// zamknięty - wtedy pętla kończy się wcześnie bez błędu. Funkcja jest blokująca
/// (FFI pdfium + kodowanie PNG): wołaj ją z `spawn_blocking`, a `sink` niech
/// robi `tx.blocking_send(...)`, by backpressure kanału ograniczał liczbę stron
/// trzymanych jednocześnie w pamięci.
///
/// Zwraca liczbę wyemitowanych stron (`page_count`). Cały load+render trzymany
/// jest pod procesowym mutexem (serializacja pdfium), ale konsument parsuje
/// strony POZA tym lockiem - backpressure dzieje się na `blocking_send`.
pub fn rasterize_pdf_streaming(
    bytes: &[u8],
    dpi: f32,
    max_pages: u32,
    mut sink: impl FnMut(PageRender) -> Result<(), SinkClosed>,
) -> Result<u32, RasterizeError> {
    if bytes.len() > MAX_PDF_INPUT_BYTES {
        return Err(RasterizeError::InputTooLarge(
            bytes.len(),
            MAX_PDF_INPUT_BYTES,
        ));
    }

    // Bug 2: lock PRZED `pdfium()?`, żeby init biblioteki, load dokumentu,
    // render i drop działy się pod jednym mutexem (inwariant „cała praca pdfium
    // serializowana"). `OnceLock` i tak serializuje init, ale kod ma spełniać
    // claim - nie polegać na implementacji `OnceLock`.
    //
    // Serializujemy CAŁĄ pracę pdfium jednym procesowym mutexem: feature
    // `thread_safe` chroni pojedyncze wywołania FFI, ale równoległy `load`+
    // `render` dwóch dokumentów i tak rozjeżdża globalny stan libpdfium
    // (statycznie zbundlowany libc++ allocator) → „double free".
    let _guard = render_lock()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let pdfium = pdfium()?;
    let document = pdfium.load_pdf_from_byte_slice(bytes, None)?;
    // `PdfPages::len()` i `get()` używają `PdfPageIndex` = `c_int` (i32).
    // Pusty / ujemny → traktujemy jako brak stron.
    let total: i32 = document.pages().len();
    if total <= 0 {
        return Err(RasterizeError::EmptyDocument);
    }

    let dpi = if dpi.is_finite() && dpi > 0.0 {
        dpi
    } else {
        150.0
    };
    // Cap stron: min(żądane, faktyczne). `max_pages` klampujemy do i32.
    let limit: i32 = max_pages.min(i32::MAX as u32) as i32;
    let limit = limit.min(total);

    let mut emitted: u32 = 0;
    for index in 0..limit {
        let page = document.pages().get(index)?;
        let width_pt = page.width().value;
        let height_pt = page.height().value;

        let (target_w, target_h) = target_dimensions(width_pt, height_pt, dpi);

        let config = PdfRenderConfig::new()
            .set_target_width(target_w)
            .set_target_height(target_h);
        let bitmap = page.render_with_config(&config)?;
        let rgb_image = bitmap.as_image()?.to_rgb8();
        let (w, h) = (rgb_image.width(), rgb_image.height());
        // Koduj do PNG i porzuć RGB w tej samej iteracji - surowy bufor strony
        // (potencjalnie dziesiątki MPix×3) nie przeżywa iteracji.
        let png = encode_rgb_png(&rgb_image.into_raw(), w, h)
            .map_err(|e| RasterizeError::Pdfium(format!("PNG encode: {e}")))?;
        // `blocking_send` w sink'u wprowadza backpressure: jeśli kanał pełny,
        // producent czeka aż konsument odbierze - nie renderuje stron na zapas.
        if sink(PageRender {
            index: index as u32,
            png,
        })
        .is_err()
        {
            // Konsument odszedł (Closed) - zatrzymaj render, zwolnij lock.
            break;
        }
        emitted += 1;
    }

    Ok(emitted)
}

/// Wynik szybkiej ekstrakcji warstwy tekstowej PDF (FPDFText). `markdown` to
/// treść wszystkich stron złączona separatorem stron; `total_chars` służy do
/// heurystyki "czy ten PDF ma użyteczną warstwę tekstową" (skan → ~0).
#[derive(Debug, Clone)]
pub struct PdfTextResult {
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
pub fn extract_pdf_text(bytes: &[u8], max_pages: usize) -> Result<PdfTextResult, RasterizeError> {
    if bytes.len() > MAX_PDF_INPUT_BYTES {
        return Err(RasterizeError::InputTooLarge(
            bytes.len(),
            MAX_PDF_INPUT_BYTES,
        ));
    }

    // Ten sam mutex co render: feature `thread_safe` chroni pojedyncze wywołania
    // FFI, ale równoległy load dwóch dokumentów rozjeżdża globalny stan libpdfium.
    let _guard = render_lock()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let pdfium = pdfium()?;
    let document = pdfium.load_pdf_from_byte_slice(bytes, None)?;

    let total: i32 = document.pages().len();
    if total <= 0 {
        return Err(RasterizeError::EmptyDocument);
    }

    let limit: i32 = max_pages.min(i32::MAX as usize) as i32;
    let limit = limit.min(total);

    let mut pages: Vec<String> = Vec::with_capacity(limit as usize);
    for index in 0..limit {
        let page = document.pages().get(index)?;
        // FPDFText: treść warstwy tekstowej tej strony (pusta dla skanu/obrazu).
        // U+0002 is what pdfium leaves where a word was hyphenated across a
        // line; kept, it splits the word in two for every search.
        pages.push(page_text_with_tables(&page.text()?).replace('\u{2}', ""));
    }
    strip_running_lines(&mut pages);
    let page_count = pages.len();
    let total_chars = pages.iter().map(|page| page.chars().count()).sum();
    let markdown = pages.join(PDF_TEXT_PAGE_SEPARATOR);

    Ok(PdfTextResult {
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
/// skalując w dół gdy `w*h` przekroczyłoby [`super::MAX_PAGE_PIXELS`]
/// (anti-DoS: wielka strona × wysokie DPI = OOM). Zwraca co najmniej 1×1.
fn target_dimensions(width_pt: f32, height_pt: f32, dpi: f32) -> (i32, i32) {
    let scale = dpi / PDF_POINTS_PER_INCH;
    let mut w = (width_pt.max(1.0) * scale).round().max(1.0) as f64;
    let mut h = (height_pt.max(1.0) * scale).round().max(1.0) as f64;

    let pixels = w * h;
    if pixels > MAX_PAGE_PIXELS as f64 {
        let shrink = (MAX_PAGE_PIXELS as f64 / pixels).sqrt();
        w = (w * shrink).floor().max(1.0);
        h = (h * shrink).floor().max(1.0);
    }

    (w as i32, h as i32)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn input_too_large_is_rejected_before_pdfium() {
        // Bufor większy od limitu, ale to byle-co - odrzucamy zanim pdfium go
        // dotknie (nie potrzeba biblioteki, by ten cap zadziałał).
        let big = vec![0u8; MAX_PDF_INPUT_BYTES + 1];
        let err = rasterize_pdf_streaming(&big, 150.0, 10, |_| Ok(()))
            .expect_err("za duży PDF odrzucony");
        assert!(matches!(err, RasterizeError::InputTooLarge(_, _)));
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
        let (w, h) = target_dimensions(2000.0, 2000.0, 300.0);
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
