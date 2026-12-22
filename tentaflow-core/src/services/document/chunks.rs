// ===== File: chunks.rs - cuts a text into fragments that keep it as it stands =====
//
// Core and the `embeddings-chunker` addon compile this one file, the addon through `#[path]`,
// so both cut a text in the same places. It therefore needs nothing but the standard library,
// and build.rs watches it to rebuild the addon.

/// A position in a text, in bytes to cut at and in characters to measure by.
#[derive(Clone, Copy)]
struct Place {
    byte: usize,
    chars: usize,
}

#[derive(Clone, Copy)]
struct Span {
    start: Place,
    end: Place,
}

/// Cuts `text` by sentences and paragraphs into fragments of at most `chunk_size` characters.
/// A fragment is a part of `text` exactly as it stands there, only without the whitespace around
/// it, and begins with the last whole words of the one before, up to `overlap` characters. A
/// sentence that leaves no room for them is cut, so no fragment outgrows the embedding context.
pub fn split_into_chunks(text: &str, chunk_size: usize, overlap: usize) -> Vec<String> {
    let longest = chunk_size.saturating_sub(overlap + 1).max(1);
    let mut chunks = Vec::new();
    let mut open: Option<Span> = None;
    for next in split_into_sentences(text, longest) {
        let start = match open {
            None => next.start,
            Some(chunk) if next.end.chars - chunk.start.chars <= chunk_size => chunk.start,
            Some(chunk) => {
                chunks.push(text[chunk.start.byte..chunk.end.byte].to_string());
                // The whitespace between the two sentences takes its room from the overlap.
                let earliest = next.end.chars - chunk_size;
                let limit = overlap.min(chunk.end.chars.saturating_sub(earliest));
                overlap_start(text, chunk, limit).unwrap_or(next.start)
            }
        };
        open = Some(Span {
            start,
            end: next.end,
        });
    }
    chunks.extend(open.map(|chunk| text[chunk.start.byte..chunk.end.byte].to_string()));
    chunks
}

/// Where the last `limit` characters of `chunk` begin, moved on to the next word. A word longer
/// than that is repeated from its middle.
fn overlap_start(text: &str, chunk: Span, limit: usize) -> Option<Place> {
    let body = &text[chunk.start.byte..chunk.end.byte];
    let (at, _) = body.char_indices().rev().nth(limit.checked_sub(1)?)?;
    let gap = body[at..].find(char::is_whitespace).unwrap_or(0);
    let words = body[at + gap..].trim_start();
    Some(Place {
        byte: chunk.end.byte - words.len(),
        chars: chunk.end.chars - words.chars().count(),
    })
}

/// The sentences of `text` without the whitespace around them, cut at `longest` characters. One
/// ends at (. ! ?) before a space or a line break, and at an empty line.
fn split_into_sentences(text: &str, longest: usize) -> Vec<Span> {
    let mut sentences = Vec::new();
    let mut open: Option<Span> = None;
    for (chars, (byte, ch)) in text.char_indices().enumerate() {
        let end = Place {
            byte: byte + ch.len_utf8(),
            chars: chars + 1,
        };
        if !ch.is_whitespace() {
            if open.is_some_and(|sentence| chars - sentence.start.chars >= longest) {
                sentences.extend(open.take());
            }
            let start = open.map_or(Place { byte, chars }, |sentence| sentence.start);
            open = Some(Span { start, end });
        }
        let rest = &text[end.byte..];
        let ends = match ch {
            '.' | '!' | '?' => rest.is_empty() || rest.starts_with([' ', '\n', '\r']),
            '\n' => rest.starts_with('\n') || rest.starts_with("\r\n"),
            _ => false,
        };
        if ends {
            sentences.extend(open.take());
        }
    }
    sentences.extend(open);
    sentences
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn split_into_chunks_never_exceeds_size_for_oversized_sentence() {
        let long = "a".repeat(5000);
        let chunks = split_into_chunks(&long, 1000, 100);
        assert!(!chunks.is_empty());
        for c in &chunks {
            assert!(c.chars().count() <= 1000, "chunk len {}", c.chars().count());
        }
    }

    /// The line breaks after sentences used to turn into spaces, so the models got another text
    /// than the document holds.
    #[test]
    fn a_fragment_is_an_exact_part_of_the_text() {
        let text = "Umowa nr 7/2026.\r\nStrona 1:\tŻaneta  Próbna.\r\n\r\nul.Długa 5 👩‍💻.\n\nPodpis?\nTak!   Koniec";
        assert_eq!(split_into_chunks(&format!("\n{text}\n"), 200, 20), [text]);

        let (mut from, mut to) = (0, 0);
        for chunk in split_into_chunks(text, 30, 10) {
            let start = from + text[from..].find(&chunk).expect("an exact part");
            let skipped = text.get(to..start).unwrap_or_default();
            let repeated = text.get(start..to).unwrap_or_default();
            assert!(chunk.chars().count() <= 30 && repeated.chars().count() <= 10);
            assert!(skipped.trim().is_empty(), "lost {skipped:?}");
            assert!(start == 0 || text[..start].ends_with(char::is_whitespace));
            (from, to) = (start, start + chunk.len());
        }
        assert_eq!(to, text.len());
    }
}
