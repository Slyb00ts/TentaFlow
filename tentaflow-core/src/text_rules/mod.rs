// =============================================================================
// File: text_rules/mod.rs - one rewrite engine for STT, TTS and PII rules
// Purpose: compiles a rule (words / fragment / after_number / regex) and
//          rewrites text into segments that remember which rule produced each
//          piece. The live paths (transcription, speech synthesis, the PII
//          filter block) and the testers of the Rules screen run this same code,
//          so a tester shows exactly what production does.
// =============================================================================

pub mod stt;

use regex::{Regex, RegexBuilder};

use tentaflow_protocol::RewriteSegment;

/// Memory cap of one compiled pattern: a rule comes from the database or the
/// dashboard and must not be able to exhaust memory.
const REGEX_SIZE_LIMIT: usize = 1_000_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MatchMode {
    /// Whole words: the pattern never matches inside a word, a domain or an
    /// address ("pl." does not touch "mamom.pl.").
    Words,
    /// Anywhere, also inside a word.
    Fragment,
    /// Whole words right after a number ("2024 r." but not "wieczór.").
    AfterNumber,
    /// A regular expression; the replacement may use `$1`, `${name}`.
    Regex,
}

impl MatchMode {
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "words" => Some(Self::Words),
            "fragment" => Some(Self::Fragment),
            "after_number" => Some(Self::AfterNumber),
            "regex" => Some(Self::Regex),
            _ => None,
        }
    }
}

#[derive(Debug, Clone)]
pub struct CompiledRule {
    pub id: String,
    re: Regex,
    replacement: String,
    mode: MatchMode,
}

impl CompiledRule {
    pub fn compile(
        id: impl Into<String>,
        pattern: &str,
        replacement: &str,
        mode: MatchMode,
        case_insensitive: bool,
    ) -> Result<Self, String> {
        let source = match mode {
            MatchMode::Regex => pattern.to_string(),
            // Any run of whitespace in the pattern matches any run in the
            // text: STT and LLM output differ in spacing, not in intent.
            MatchMode::Words | MatchMode::Fragment | MatchMode::AfterNumber => {
                let words: Vec<String> = pattern.split_whitespace().map(regex::escape).collect();
                if words.is_empty() {
                    return Err("pattern is empty".into());
                }
                words.join(r"\s+")
            }
        };
        if source.is_empty() {
            return Err("pattern is empty".into());
        }
        let re = RegexBuilder::new(&source)
            .case_insensitive(case_insensitive)
            .size_limit(REGEX_SIZE_LIMIT)
            .build()
            .map_err(|e| e.to_string())?;
        Ok(Self {
            id: id.into(),
            re,
            replacement: replacement.to_string(),
            mode,
        })
    }

    fn accepts(&self, text: &str, start: usize, end: usize) -> bool {
        match self.mode {
            MatchMode::Fragment | MatchMode::Regex => true,
            MatchMode::Words => left_boundary(text, start) && right_boundary(text, end),
            MatchMode::AfterNumber => follows_number(text, start) && right_boundary(text, end),
        }
    }
}

fn is_word_char(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

/// Characters that glue two words into one token: a domain, an address, a
/// path, a hyphenated word. A boundary next to one of them is no boundary when
/// a word character stands on its other side.
fn is_joiner(c: char) -> bool {
    matches!(c, '.' | '@' | '/' | '\\' | '-' | ':')
}

fn left_boundary(text: &str, start: usize) -> bool {
    let mut before = text[..start].chars().rev();
    match before.next() {
        None => true,
        Some(c) if is_word_char(c) => false,
        Some(c) if is_joiner(c) => !before.next().is_some_and(is_word_char),
        Some(_) => true,
    }
}

fn right_boundary(text: &str, end: usize) -> bool {
    let mut after = text[end..].chars();
    match after.next() {
        None => true,
        Some(c) if is_word_char(c) => false,
        Some(c) if is_joiner(c) => !after.next().is_some_and(is_word_char),
        Some(_) => true,
    }
}

fn follows_number(text: &str, start: usize) -> bool {
    text[..start]
        .trim_end()
        .chars()
        .next_back()
        .is_some_and(|c| c.is_ascii_digit())
}

fn plain(text: String) -> RewriteSegment {
    RewriteSegment {
        text,
        original: None,
        rule_id: None,
    }
}

/// Rewrites `text` with `rules` in order. A rule only rewrites text no earlier
/// rule produced: a replacement is final, so rules never chain into each other
/// ("np." → "na przykład" is not rewritten again by a later rule).
pub fn rewrite(rules: &[CompiledRule], text: &str) -> Vec<RewriteSegment> {
    let mut segments = vec![plain(text.to_string())];
    for rule in rules {
        let joined = join(&segments);
        // Byte ranges of the still untouched segments in `joined`.
        let mut free = Vec::new();
        let mut offset = 0;
        for segment in &segments {
            let end = offset + segment.text.len();
            if segment.rule_id.is_none() {
                free.push((offset, end));
            }
            offset = end;
        }
        let mut hits: Vec<(usize, usize, String)> = Vec::new();
        let mut at = 0;
        while at <= joined.len() {
            let Some(caps) = rule.re.captures_at(&joined, at) else {
                break;
            };
            let found = caps.get(0).expect("group 0 always matches");
            let (start, end) = (found.start(), found.end());
            let inside = free.iter().any(|&(s, e)| start >= s && end <= e);
            if start < end && inside && rule.accepts(&joined, start, end) {
                let replacement = if rule.mode == MatchMode::Regex {
                    let mut out = String::new();
                    caps.expand(&rule.replacement, &mut out);
                    out
                } else {
                    rule.replacement.clone()
                };
                hits.push((start, end, replacement));
                at = end;
            } else {
                // A rejected or empty match: search again one character later,
                // a valid occurrence may start inside it.
                at = joined[start..]
                    .chars()
                    .next()
                    .map_or(joined.len() + 1, |c| start + c.len_utf8());
            }
        }
        if hits.is_empty() {
            continue;
        }
        let mut next = Vec::with_capacity(segments.len() + hits.len() * 2);
        let mut hit = hits.into_iter().peekable();
        let mut offset = 0;
        for segment in segments {
            let end = offset + segment.text.len();
            if segment.rule_id.is_some() {
                next.push(segment);
                offset = end;
                continue;
            }
            let mut cursor = offset;
            while let Some((s, _, _)) = hit.peek() {
                if *s >= end {
                    break;
                }
                let (s, e, replacement) = hit.next().expect("peeked");
                if s > cursor {
                    next.push(plain(joined[cursor..s].to_string()));
                }
                next.push(RewriteSegment {
                    text: replacement,
                    original: Some(joined[s..e].to_string()),
                    rule_id: Some(rule.id.clone()),
                });
                cursor = e;
            }
            if cursor < end {
                next.push(plain(joined[cursor..end].to_string()));
            }
            offset = end;
        }
        segments = next;
    }
    segments
}

pub fn join(segments: &[RewriteSegment]) -> String {
    segments.iter().map(|s| s.text.as_str()).collect()
}

pub fn apply(rules: &[CompiledRule], text: &str) -> String {
    join(&rewrite(rules, text))
}

/// How many times each rule fired, in first-hit order.
pub fn hit_counts(segments: &[RewriteSegment]) -> Vec<(String, u64)> {
    let mut counts: Vec<(String, u64)> = Vec::new();
    for id in segments.iter().filter_map(|s| s.rule_id.as_deref()) {
        match counts.iter_mut().find(|(known, _)| known == id) {
            Some((_, n)) => *n += 1,
            None => counts.push((id.to_string(), 1)),
        }
    }
    counts
}

/// A rule's language matches the text's when either side is unknown or `*`,
/// or both name the same language ("pl" == "polish").
pub fn language_matches(rule_language: &str, text_language: Option<&str>) -> bool {
    let rule = rule_language.trim();
    let Some(text) = text_language.map(str::trim).filter(|t| !t.is_empty()) else {
        return true;
    };
    if rule.is_empty() || rule == "*" {
        return true;
    }
    iso_code(rule) == iso_code(text)
}

fn iso_code(language: &str) -> String {
    let lower = language.to_ascii_lowercase();
    let code = match lower.as_str() {
        "polish" => "pl",
        "english" => "en",
        "german" => "de",
        "spanish" => "es",
        "french" => "fr",
        "italian" => "it",
        "ukrainian" => "uk",
        other => other.split(['-', '_']).next().unwrap_or(other),
    };
    code.to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rule(pattern: &str, replacement: &str, mode: MatchMode) -> CompiledRule {
        CompiledRule::compile(pattern, pattern, replacement, mode, false).unwrap()
    }

    // Regression: plain substring replacement turned "wieczór." into
    // "wieczóroku" and "mamom.pl." into "mamom.plac".
    #[test]
    fn whole_word_rules_leave_words_domains_and_endings_alone() {
        let rules = [
            rule("r.", "roku", MatchMode::AfterNumber),
            rule("pl.", "plac", MatchMode::Words),
            rule("ok.", "około", MatchMode::Words),
            rule("np.", "na przykład", MatchMode::Words),
        ];
        let text = "Wieczór. Szczegóły na mamom.pl. Ok. wok. Spotkanie ok. 15, np. w 2024 r. przy pl. Wolności.";
        assert_eq!(
            apply(&rules, text),
            "Wieczór. Szczegóły na mamom.pl. Ok. wok. Spotkanie około 15, na przykład w 2024 roku przy plac Wolności."
        );
    }

    #[test]
    fn a_replacement_is_final_and_regex_groups_expand() {
        let rules = [
            CompiledRule::compile("a", "tenta flow", "TentaFlow", MatchMode::Words, true).unwrap(),
            rule("TentaFlow", "tenta flow", MatchMode::Words),
            rule(r"(\d+) procent", "$1%", MatchMode::Regex),
        ];
        let segments = rewrite(&rules, "Otwórz Tenta  Flow, 30 procent");
        assert_eq!(join(&segments), "Otwórz TentaFlow, 30%");
        assert_eq!(hit_counts(&segments), vec![("a".to_string(), 1), (r"(\d+) procent".to_string(), 1)]);
    }
}
