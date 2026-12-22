// ============ File: doris.rs - Polish first-person agreement in Doris replies. ============

// Hold a single word across model tokens. Quoted examples, code and other
// people's actions must keep their original grammatical person.
#[derive(Default)]
pub(super) struct Agreement {
    word: String,
    quote: Option<char>,
    first_person: bool,
}

impl Agreement {
    fn finish_word(&mut self, out: &mut String) {
        if self.word.is_empty() {
            return;
        }
        let word = self.word.as_str();
        let lower = word.to_lowercase();
        let mut stem = word;
        let mut ending = "";
        if self.quote.is_none() {
            for (suffix, feminine) in [("łem", "łam"), ("łbym", "łabym"), ("ł", "ła")] {
                if suffix == "ł" && (!self.first_person || word.starts_with(char::is_uppercase)) {
                    continue;
                }
                let Some(root) = word.strip_suffix(suffix) else {
                    continue;
                };
                // Limit bare participles to productive verb endings. A noun
                // such as "dział" or "materiał" can also follow "żebym".
                let base = root.to_lowercase();
                if matches!(root, "móg" | "Móg") {
                    stem = if root == "Móg" { "Mog" } else { "mog" };
                    ending = feminine;
                } else if base.ends_with(['i', 'y', 'e'])
                    || (base.ends_with('a') && !base.ends_with("ia"))
                    || base.ends_with("wiedzia")
                    || base.ends_with("widzia")
                    || matches!(
                        base.as_str(),
                        "chcia" | "mia" | "znalaz" | "zrozumia" | "mog"
                    )
                {
                    stem = root;
                    ending = feminine;
                }
                break;
            }
        }
        out.push_str(stem);
        out.push_str(ending);
        self.first_person = self.quote.is_none()
            && match lower.as_str() {
                "żebym" | "abym" | "gdybym" | "bym" | "czybym" => true,
                "ci" | "to" | "też" | "jeszcze" | "nie" | "teraz" | "już" | "się" => {
                    self.first_person
                }
                _ => false,
            };
        self.word.clear();
    }

    pub(super) fn push(&mut self, text: &str, end: bool) -> String {
        let mut out = String::with_capacity(text.len());
        for ch in text.chars() {
            if ch.is_alphanumeric() || ch == '_' {
                self.word.push(ch);
                continue;
            }
            self.finish_word(&mut out);
            if !ch.is_whitespace() {
                self.first_person = false;
            }
            self.quote = match (self.quote, ch) {
                (Some(close), c) if close == c => None,
                (None, '„') => Some('”'),
                (None, '“') => Some('”'),
                (None, '«') => Some('»'),
                (None, '"' | '\x60' | '\'') => Some(ch),
                (quote, _) => quote,
            };
            out.push(ch);
        }
        if end {
            self.finish_word(&mut out);
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn agreement_survives_stream_splits_and_preserves_quotes() {
        let input = "Mógłbym. Żebym dział IT odwiedziła. Znalazłam. Czy chcesz, żebym poszukał opinii? Sprawdziłem. Chciałbym. On poszukał. „Zrobiłem”. \x60zrobiłem\x60";
        let expected = "Mogłabym. Żebym dział IT odwiedziła. Znalazłam. Czy chcesz, żebym poszukała opinii? Sprawdziłam. Chciałabym. On poszukał. „Zrobiłem”. \x60zrobiłem\x60";
        for (split, _) in input.char_indices() {
            let mut gate = Agreement::default();
            let prefix = gate.push(&input[..split], false);
            assert!(expected.starts_with(&prefix));
            assert_eq!(prefix + &gate.push(&input[split..], true), expected);
        }
    }
}
