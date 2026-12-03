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
    // A reference by file name, with or without the fragment's index.
    let named: Vec<usize> = given
        .iter()
        .enumerate()
        .filter(|(_, c)| {
            c.get("path")
                .and_then(|v| v.as_str())
                .is_some_and(|path| !path.is_empty() && trimmed.contains(path))
        })
        .map(|(position, _)| position)
        .collect();
    if named.is_empty() {
        return None;
    }
    // Two projects of one answer may each hold a file of that name. The
    // reference counts only when it names the project too, or when the name
    // leads to one project alone; a guess would put one project's fact under
    // another's document, so an undecidable reference points at nothing.
    let project_of = |position: &usize| {
        given[*position]
            .get(crate::services::knowledge::PROJECT_ID_KEY)
            .and_then(|v| v.as_str())
    };
    let first_project = project_of(&named[0]);
    let named: Vec<usize> = if named.iter().any(|p| project_of(p) != first_project) {
        let narrowed: Vec<usize> = named
            .iter()
            .copied()
            .filter(|position| {
                given[*position]
                    .get(crate::services::knowledge::PROJECT_NAME_KEY)
                    .and_then(|v| v.as_str())
                    .is_some_and(|project| !project.is_empty() && trimmed.contains(project))
            })
            .collect();
        let first = narrowed.first().map(project_of);
        if narrowed.is_empty() || narrowed.iter().any(|p| Some(project_of(p)) != first) {
            return Some(Vec::new());
        }
        narrowed
    } else {
        named
    };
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

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn given() -> Value {
        json!([
            {"doc_id": "source-overview", "chunk_index": 0, "path": "source overview", "text": "skrót"},
            {"doc_id": "d1", "chunk_index": 3, "path": "opis.docx", "text": "a"},
            {"doc_id": "d1", "chunk_index": 7, "path": "opis.docx", "text": "b"},
        ])
    }

    #[test]
    fn a_footnote_survives_only_if_it_points_at_a_given_fragment() {
        let out = settle(
            "Blok [robot] opisuje robota [F2]. Dla przemysłu [12]. Razem [F3, F9] i [2]. Termin [F1, Art. 30 ust. 1], trwa [2 lata].",
            Some(&given()),
        );
        assert_eq!(
            out.text,
            "Blok [robot] opisuje robota [2]. Dla przemysłu. Razem [3] i [2]. Termin [1], trwa [2 lata]."
        );
        let kept = out.citations.unwrap();
        let numbers: Vec<u64> = kept
            .as_array()
            .unwrap()
            .iter()
            .map(|c| c["n"].as_u64().unwrap())
            .collect();
        assert_eq!(numbers, vec![1, 2, 3], "sources are the cited fragments, numbered as cited");
    }

    #[test]
    fn a_reference_by_file_name_becomes_its_number() {
        let out = settle(
            "Koperta bezpieczeństwa [opis.docx chunk=7]. Link [opis](http://x) zostaje.",
            Some(&given()),
        );
        assert_eq!(
            out.text,
            "Koperta bezpieczeństwa [3]. Link [opis](http://x) zostaje."
        );
    }

    /// A file name two projects share resolves only with its project named;
    /// otherwise the reference points at nothing rather than at the wrong one.
    #[test]
    fn a_file_name_two_projects_share_needs_its_project() {
        let given = json!([
            {"doc_id": "d1", "chunk_index": 0, "path": "umowa.pdf", "project_id": "pa", "project": "Alfa", "text": "a"},
            {"doc_id": "d1", "chunk_index": 0, "path": "umowa.pdf", "project_id": "pb", "project": "Beta", "text": "b"},
            {"doc_id": "d2", "chunk_index": 0, "path": "aneks.pdf", "project_id": "pb", "project": "Beta", "text": "c"},
        ]);
        let out = settle(
            "Termin [umowa.pdf]. Kara [Beta: umowa.pdf]. Aneks [aneks.pdf].",
            Some(&given),
        );
        assert_eq!(out.text, "Termin. Kara [2]. Aneks [3].");
        let kept = out.citations.unwrap();
        assert_eq!(kept[0]["project"], "Beta");
        assert_eq!(kept.as_array().map(Vec::len), Some(2));
    }

    #[test]
    fn an_answer_that_cites_nothing_has_no_sources() {
        let out = settle("Kontekst nie zawiera tej informacji.", Some(&given()));
        assert_eq!(out.citations, None);
        assert_eq!(settle("Tak [1].", None).text, "Tak.");
    }

    /// The answer the search flow streamed is the one kept, with its cited
    /// fragments, whatever keys an older flow's verifier blocks left in meta.
    #[test]
    fn the_streamed_answer_and_its_sources_are_kept() {
        use crate::flow_engine::node_adapters::rag_multihop::META_ORIGINAL_QUESTION;
        let mut meta = std::collections::BTreeMap::new();
        meta.insert("rag_citations".to_string(), given());
        meta.insert(META_ORIGINAL_QUESTION.to_string(), json!("Co opisuje dokument?"));
        let plain = finish_answer("Opisuje robota [F2].", &meta);
        assert_eq!(plain.text, "Opisuje robota [2].");
        let cited = plain.citations.clone().expect("cited fragment");
        assert_eq!(cited.as_array().map(Vec::len), Some(1));
        assert_eq!(cited[0]["n"], json!(2));

        meta.insert("rag_answer_rejected".to_string(), json!("Odrzucono: {answer}"));
        meta.insert("rag_answer_repaired".to_string(), json!("Inna odpowiedź."));
        assert_eq!(finish_answer("Opisuje robota [F2].", &meta), plain);
    }
}
