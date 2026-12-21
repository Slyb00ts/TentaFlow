// ===== File: project_studio/citations.rs - settles the footnotes of a chat answer =====
//
// The answering model is told to cite fragments as `[Fn]`, the label a
// fragment carried in its context; the stored answer shows plain `[n]`. A model still writes a number no fragment
// had (a chapter number it read), or names the file in the brackets. Before
// the answer is stored every bracketed reference is checked against the
// fragments the model was actually given: a valid number stays, a reference
// by file name becomes its number, anything pointing nowhere is removed. The
// sources kept with the answer are exactly the fragments it cites, each
// carrying the number the text uses.

mod access;

pub(crate) use access::{DocumentAccess, Documents, Evidence};
use serde_json::Value;

/// An answer whose footnotes all point at a fragment it was given.
#[derive(Debug, PartialEq)]
pub struct Settled {
    pub text: String,
    /// The cited fragments, each with its number under `n`; `None` when the
    /// answer cites nothing.
    pub citations: Option<Value>,
}

/// Longest bracket content looked at; a longer one is prose, not a footnote.
const MAX_MARKER_CHARS: usize = 200;

pub fn settle(answer: &str, citations: Option<&Value>) -> Settled {
    let given: &[Value] = citations
        .and_then(|v| v.as_array())
        .map(Vec::as_slice)
        .unwrap_or(&[]);
    let chars: Vec<char> = answer.chars().collect();
    let mut text = String::with_capacity(answer.len());
    let mut cited: Vec<usize> = Vec::new();
    let mut i = 0;
    while i < chars.len() {
        if chars[i] != '[' {
            text.push(chars[i]);
            i += 1;
            continue;
        }
        let close = chars[i + 1..]
            .iter()
            .take(MAX_MARKER_CHARS)
            .position(|c| matches!(c, ']' | '[' | '\n'))
            .filter(|p| chars[i + 1 + p] == ']')
            .map(|p| i + 1 + p);
        // A markdown link `[label](target)` is not a footnote.
        let Some(close) = close.filter(|c| chars.get(c + 1) != Some(&'(')) else {
            text.push('[');
            i += 1;
            continue;
        };
        let inner: String = chars[i + 1..close].iter().collect();
        match resolve(&inner, given) {
            // Not a reference at all (`[robot]`): the answer's own words.
            None => {
                text.push('[');
                i += 1;
                continue;
            }
            Some(numbers) if numbers.is_empty() => {
                if text.ends_with(' ') {
                    text.pop();
                }
            }
            Some(numbers) => {
                let listed: Vec<String> = numbers.iter().map(|n| n.to_string()).collect();
                text.push_str(&format!("[{}]", listed.join(", ")));
                for n in numbers {
                    if !cited.contains(&n) {
                        cited.push(n);
                    }
                }
            }
        }
        i = close + 1;
    }
    cited.sort_unstable();
    let kept: Vec<Value> = cited
        .iter()
        .filter_map(|n| {
            let mut fragment = given.get(n - 1)?.clone();
            fragment.as_object_mut()?.insert("n".into(), Value::from(*n));
            Some(fragment)
        })
        .collect();
    Settled {
        text,
        citations: (!kept.is_empty()).then(|| Value::Array(kept)),
    }
}

/// The answer of a search flow as its reader keeps it. `streamed` is the text
/// the flow produced and `meta` its final envelope with the fragments the
/// model was given. The project chat and a flow called as an agent tool both
/// end here, so an answer reads the same whichever of them asked.
pub fn finish_answer(streamed: &str, meta: &std::collections::BTreeMap<String, Value>) -> Settled {
    settle(streamed, meta.get("rag_citations"))
}

/// Keep the first maximal mention per candidate, in input order. A shorter
/// name inside another name is not evidence for a second document. Only
/// the actual title span is excluded from a search for source or author.
fn named_spans(
    text: &str,
    given: &[Value],
    key: &str,
    candidates: impl Iterator<Item = (usize, std::ops::Range<usize>)>,
) -> Vec<(usize, std::ops::Range<usize>)> {
    let mut ends = vec![0; text.len() + 1];
    let mut matches = Vec::new();
    for (position, exclude) in candidates {
        let Some(name) = given[position]
            .get(key)
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
        else {
            continue;
        };
        for (start, _) in text.match_indices(name) {
            let end = start + name.len();
            if end <= exclude.start || start >= exclude.end {
                ends[start] = ends[start].max(end);
                matches.push((position, start..end));
            }
        }
    }
    let mut covered = 0;
    for end in &mut ends {
        if *end <= covered {
            *end = 0;
        } else {
            covered = *end;
        }
    }
    matches.retain(|(_, span)| ends[span.start] == span.end);
    matches.dedup_by_key(|(position, _)| *position);
    matches
}

/// The fragment numbers a bracket content refers to: `None` when it is no
/// reference, an empty list when it is one that points at nothing given.
fn resolve(inner: &str, given: &[Value]) -> Option<Vec<usize>> {
    let trimmed = inner.trim();
    if trimmed.is_empty() {
        return None;
    }
    // `F2`, `F2, F5`, and the bare `2` a model writes when it drops the letter.
    let labels: Vec<&str> = trimmed
        .split(|c: char| matches!(c, ',' | ';' | ' '))
        .filter(|part| !part.is_empty())
        .collect();
    let number = |label: &str| {
        let digits = label.strip_prefix(['F', 'f']).unwrap_or(label);
        (!digits.is_empty() && digits.chars().all(|c| c.is_ascii_digit()))
            .then(|| digits.parse::<usize>().ok())
            .flatten()
    };
    if labels.iter().all(|label| number(label).is_some()) {
        let mut numbers: Vec<usize> = Vec::new();
        for n in labels.iter().filter_map(|label| number(label)) {
            if (1..=given.len()).contains(&n) && !numbers.contains(&n) {
                numbers.push(n);
            }
        }
        return Some(numbers);
    }
    // A label followed by a pointer into the fragment ("F3, Art. 30 ust. 1"):
    // the label is the reference, the rest is the model being helpful. Only
    // lettered labels count here - "[2 lata]" is text.
    let lettered: Vec<usize> = trimmed
        .split([',', ';'])
        .map(str::trim)
        .map_while(|part| {
            part.strip_prefix(['F', 'f'])
                .filter(|digits| !digits.is_empty() && digits.chars().all(|c| c.is_ascii_digit()))
                .and_then(|digits| digits.parse::<usize>().ok())
        })
        .collect();
    if !lettered.is_empty() {
        let mut numbers: Vec<usize> = Vec::new();
        for n in lettered {
            if (1..=given.len()).contains(&n) && !numbers.contains(&n) {
                numbers.push(n);
            }
        }
        return Some(numbers);
    }
    let names = named_spans(trimmed, given, "path", (0..given.len()).map(|p| (p, 0..0)));
    if names.is_empty() {
        return None;
    }
    let mut named = names.iter().map(|(p, _)| *p).collect::<Vec<_>>();
    // A project file and an addon document can share both their id and
    // display name. Resolve a named reference only within one document.
    let document = |position: usize| {
        let c = &given[position];
        (
            c.get("handle"),
            c.get(crate::services::knowledge::PROJECT_ID_KEY),
            c.get("doc_id"),
        )
    };
    let ambiguous =
        |indices: &[usize]| indices.iter().any(|&p| document(p) != document(indices[0]));
    if ambiguous(&named) {
        let mut candidates = names;
        for key in [
            "handle",
            crate::services::knowledge::PROJECT_NAME_KEY,
            "source_name",
            "author",
        ] {
            let clues = named_spans(trimmed, given, key, candidates.iter().cloned());
            if !clues.is_empty() {
                named = clues.into_iter().map(|(p, _)| p).collect();
                if !ambiguous(&named) {
                    break;
                }
                candidates.retain(|(p, _)| named.binary_search(p).is_ok());
            }
        }
        if ambiguous(&named) {
            return Some(Vec::new());
        }
    }
    let index = trimmed
        .split_once("chunk=")
        .and_then(|(_, rest)| {
            let digits: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
            digits.parse::<u64>().ok()
        });
    let exact: Vec<usize> = named
        .iter()
        .filter(|position| {
            index.is_some() && given[**position].get("chunk_index").and_then(|v| v.as_u64()) == index
        })
        .map(|position| position + 1)
        .collect();
    Some(if exact.is_empty() { vec![named[0] + 1] } else { exact })
}
