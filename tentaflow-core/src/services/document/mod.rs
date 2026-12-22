// =============================================================================
// Plik: services/document/mod.rs
// Opis: Warstwa dokumentów dla doc_parse (RAG E1.4) - rasteryzacja PDF → obrazy
//       stron + scalanie wyników parse per-strona. Rasteryzer (pdfium) jest
//       BEZWARUNKOWY - PDF musi działać na każdym urządzeniu.
// =============================================================================

pub mod chunks;
pub mod extract;
pub mod outline;
pub mod rasterize;

use std::future::Future;

use futures::stream::{FuturesUnordered, StreamExt};
use tokio::sync::mpsc::Receiver;

use crate::api::openai::types::ChatCompletionResponse;
use crate::services::runtime::executor::{DocBlock, DocumentParseResponse, ExecutorError};

/// MIME PDF rozpoznawany przez pipeline doc_parse. Trzymane w jednym miejscu,
/// żeby executor i host-fn nie rozjeżdżały się w stringu.
pub const PDF_MIME: &str = "application/pdf";

/// The operation that the evidence gives to a model reading a document or a page of one.
pub(crate) const READING: &str = "document.parse";

/// The operation that the evidence gives to a model writing a summary.
pub(crate) const SUMMARY: &str = "document.summary";

/// Tokens one page may take when nobody set another limit. A page cut at the limit is an error, so
/// it leaves room for a dense page of small print.
pub(crate) const PAGE_TOKENS: u32 = 8192;

/// Domyślne DPI renderu (PDF: 72 pt = 1 cal). 150 DPI to kompromis czytelność
/// vs rozmiar (A4 ≈ 1240×1754 px) - wystarcza modelom vision-parse.
pub const DEFAULT_RENDER_DPI: f32 = 150.0;

/// Punktów typograficznych na cal (stała PDF). Render: piksele = punkty × DPI/72.
pub const PDF_POINTS_PER_INCH: f32 = 72.0;

/// Anti-DoS: maksymalna liczba renderowanych stron. PDF deklarujący tysiące
/// stron nie może zmusić serwera do tysięcy wywołań vision-parse.
pub const MAX_PDF_PAGES: u32 = 200;

/// Anti-DoS: maksymalny rozmiar wejściowego PDF (50 MiB). Większy plik jest
/// odrzucany zanim pdfium go w ogóle dotknie.
pub const MAX_PDF_INPUT_BYTES: usize = 50 * 1024 * 1024;

/// Anti-DoS: górny limit pikseli na stronę po rasteryzacji. Wielka strona ×
/// wysokie DPI = OOM; gdy `width*height` przekroczy ten próg, DPI jest
/// skalowane w dół tak, by zmieścić się w limicie (≈ format A0 @ 150 DPI).
pub const MAX_PAGE_PIXELS: u64 = 40_000_000;

/// Próg warstwy tekstowej: minimalna ŚREDNIA liczba znaków na stronę, przy
/// której PDF traktujemy jako PDF z gotową warstwą tekstową (ekstrakcja przez
/// FPDFText) zamiast skanu/obrazu (rasteryzacja + vision-parse). Skany dają ~0
/// znaków na stronę (cała treść to obraz), publikacje z warstwą tekstową -
/// setki/tysiące. 100 znaków/stronę bezpiecznie oddziela te dwa przypadki:
/// poniżej progu render+vision (jakość), powyżej - ekstrakcja tekstu (sekundy
/// zamiast minut, bo pomijamy model strona-po-stronie).
pub const MIN_TEXT_LAYER_CHARS_PER_PAGE: usize = 100;

/// Czy `mime` oznacza PDF (case-insensitive, ignoruje parametry typu `; q=…`).
pub fn is_pdf_mime(mime: &str) -> bool {
    mime.split(';')
        .next()
        .map(|m| m.trim().eq_ignore_ascii_case(PDF_MIME))
        .unwrap_or(false)
}

/// A page that a model was given and did not read to its end. The next candidate of the alias may
/// still read it. The error carries no text of the page.
pub(crate) fn unread_page(reason: &str) -> ExecutorError {
    ExecutorError::Internal(format!("the model did not read the whole page: {reason}"))
}

/// Lets a model's answer pass as a page only when the model itself ended it. Cut at the token
/// limit or by a filter, it still looks like a page, and nothing in it tells what is missing.
/// A blank page is an empty answer, which is not the same as no answer.
pub(crate) fn whole_page(
    response: ChatCompletionResponse,
) -> Result<ChatCompletionResponse, ExecutorError> {
    let choice = response.choices.first();
    let answered = choice.is_some_and(|choice| choice.message.content.is_some());
    let reason = match choice.and_then(|choice| choice.finish_reason.as_deref()) {
        Some("stop") if answered => return Ok(response),
        Some("length") => "it reached the token limit",
        Some("content_filter") => "a content filter stopped it",
        _ if !answered => "it gave no answer",
        _ => "it did not report that it finished",
    };
    Err(unread_page(reason))
}

/// Reads the pages of a document side by side, at most `width` at once, and gives either all of
/// them or the failure of one: an answer made of some pages has no place to say which are missing.
///
/// After a failure no further page is started, but the calls already made are waited for, because
/// the evidence follows each of them to its end. A data protection refusal comes out before any
/// other failure, whichever page ended first.
pub(crate) async fn read_pages<P, F>(
    mut pages: Receiver<P>,
    width: usize,
    read: impl Fn(P) -> F,
) -> Result<Vec<(u32, DocumentParseResponse)>, ExecutorError>
where
    F: Future<Output = (u32, Result<DocumentParseResponse, ExecutorError>)>,
{
    let refused = |error: &ExecutorError| matches!(error, ExecutorError::Protection(_));
    let mut reading = FuturesUnordered::new();
    let mut done = Vec::new();
    let mut failure: Option<(u32, ExecutorError)> = None;
    let mut open = true;
    loop {
        tokio::select! {
            // A failure that is already known keeps the next page from starting.
            biased;
            Some((index, outcome)) = reading.next() => match outcome {
                Ok(page) => done.push((index, page)),
                Err(error) => {
                    // Lets go of the renderer, which may be waiting for room in the channel.
                    pages.close();
                    open = false;
                    tracing::warn!(page = index + 1, %error, "document parse: a page failed, so the document does");
                    if failure.as_ref().is_none_or(|(page, known)| {
                        (!refused(&error), index) < (!refused(known), *page)
                    }) {
                        failure = Some((index, error));
                    }
                }
            },
            page = pages.recv(), if open && reading.len() < width => match page {
                Some(page) => reading.push(read(page)),
                None => open = false,
            },
            else => break,
        }
    }
    match failure {
        Some((_, error)) => Err(error),
        None => Ok(done),
    }
}

/// Merges read pages into one document. Each page comes with its zero-based index in the
/// document, which orders the text and numbers the blocks: a backend sees a single picture and
/// always reports page 0. `usage` is the sum of what the backends reported.
pub fn merge_page_responses(mut pages: Vec<(u32, DocumentParseResponse)>) -> DocumentParseResponse {
    pages.sort_by_key(|(index, _)| *index);
    let page_count = pages.len() as u32;
    let mut markdown_parts: Vec<String> = Vec::with_capacity(pages.len());
    let mut blocks: Vec<DocBlock> = Vec::new();
    let mut usage_acc: Option<crate::api::openai::types::Usage> = None;

    for (page_no, page) in pages {
        if !page.markdown.is_empty() {
            markdown_parts.push(page.markdown);
        }
        for mut block in page.blocks {
            block.page = page_no;
            blocks.push(block);
        }
        if let Some(u) = page.usage {
            usage_acc = Some(match usage_acc.take() {
                Some(acc) => crate::api::openai::types::Usage {
                    prompt_tokens: acc.prompt_tokens.saturating_add(u.prompt_tokens),
                    completion_tokens: acc.completion_tokens.saturating_add(u.completion_tokens),
                    total_tokens: acc.total_tokens.saturating_add(u.total_tokens),
                },
                None => u,
            });
        }
    }

    DocumentParseResponse {
        markdown: markdown_parts.join("\n\n"),
        blocks,
        page_count,
        usage: usage_acc,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn page(text: &str) -> DocumentParseResponse {
        DocumentParseResponse {
            markdown: text.into(),
            blocks: vec![DocBlock {
                page: 0,
                class: "Text".into(),
                bbox: [0.0, 0.0, 1.0, 1.0],
                text: text.into(),
                confidence: None,
            }],
            page_count: 1,
            usage: None,
        }
    }

    #[test]
    fn a_merged_page_keeps_its_number_in_the_document() {
        let merged = merge_page_responses(vec![(6, page("seventh")), (2, page("third"))]);
        assert_eq!(merged.markdown, "third\n\nseventh");
        assert_eq!(merged.page_count, 2);
        let blocks: Vec<_> = merged.blocks.iter().map(|b| (b.page, &*b.text)).collect();
        assert_eq!(blocks, [(2, "third"), (6, "seventh")]);
    }

    /// Pages a model refused or failed used to be left out of an answer that looked complete.
    #[tokio::test]
    async fn one_failed_page_fails_the_document_and_a_refusal_comes_first() {
        use std::sync::atomic::{AtomicU32, Ordering};
        use std::time::Duration;

        const PAGES: u32 = 30;
        const WIDTH: usize = 3;
        let refused = || ExecutorError::Protection("malformed_marker");
        let broken = || ExecutorError::Internal("backend down".into());
        // After how many ticks the first three pages end, and with what failure.
        type Ends = [(u64, Option<ExecutorError>); WIDTH];
        let cases: [(&str, Ends, Option<&str>); 5] = [
            ("whole", [(3, None), (2, None), (1, None)], None),
            (
                "refused",
                [(1, None), (2, Some(refused())), (3, None)],
                Some("malformed_marker"),
            ),
            (
                "refused last",
                [(3, Some(refused())), (1, Some(broken())), (2, None)],
                Some("malformed_marker"),
            ),
            (
                "refused first",
                [(1, Some(refused())), (3, Some(broken())), (2, None)],
                Some("malformed_marker"),
            ),
            (
                "broken",
                [(1, None), (2, None), (3, Some(broken()))],
                Some("backend down"),
            ),
        ];
        for (case, ends, expected) in cases {
            let ends = ends.map(|(after, error)| (after, std::sync::Mutex::new(error)));
            let (tx, rx) = tokio::sync::mpsc::channel(1);
            let renderer = tokio::spawn(async move {
                for index in 0..PAGES {
                    if tx.send(index).await.is_err() {
                        return index;
                    }
                }
                PAGES
            });
            let started = AtomicU32::new(0);
            let result = read_pages(rx, WIDTH, |index| {
                started.fetch_add(1, Ordering::Relaxed);
                let (after, error) = match ends.get(index as usize) {
                    Some((after, error)) => (*after, error.lock().unwrap().take()),
                    None => (2, None),
                };
                async move {
                    tokio::time::sleep(Duration::from_millis(after * 10)).await;
                    (
                        index,
                        error.map_or_else(|| Ok(page(&index.to_string())), Err),
                    )
                }
            })
            .await;
            let rendered = renderer.await.unwrap();
            match expected {
                None => {
                    let merged = merge_page_responses(result.expect(case));
                    let text: Vec<_> = (0..PAGES).map(|index| index.to_string()).collect();
                    assert_eq!(merged.markdown, text.join("\n\n"), "{case}");
                    assert_eq!(merged.page_count, PAGES, "{case}");
                }
                Some(reason) => {
                    let error = result.map(|_| ()).expect_err(case);
                    let refusal = reason == "malformed_marker";
                    assert_eq!(
                        matches!(error, ExecutorError::Protection(_)),
                        refusal,
                        "{case}"
                    );
                    assert!(error.to_string().contains(reason), "{case}: {error}");
                    assert!(started.into_inner() < PAGES && rendered < PAGES, "{case}");
                }
            }
        }
    }
}
