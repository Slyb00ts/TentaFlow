// =============================================================================
// Plik: tts/clean_cache.rs
// Opis: Czyszczenie tekstu przed synteza mowy. Trzyma skompilowane reguly z
//       `tts_cleaning_rules` w pamieci (przeladowanie po kazdej zmianie,
//       lokalnej i z synchronizacji) i stosuje je przez wspolny silnik `text_rules`, ten sam
//       co tester ekranu - tester pokazuje dokladnie to, co przeczyta glos.
//
//       Order: emoji (always, whatever the database says) -> rules by priority
//       -> symbols no voice reads. Those inside a word (`jan@firma.pl`, `123/24`)
//       leave last, in `spoken`: the personal data check comes in between and
//       knows an address or a case number only while it is whole.
// =============================================================================

use std::sync::{Arc, OnceLock};

use parking_lot::RwLock;

use tentaflow_protocol::RewriteSegment;

use crate::db::{models::DbTtsCleaningRule, repository, DbPool};
use crate::text_rules::{self, CompiledRule, MatchMode};

struct ReadingRule {
    rule: CompiledRule,
    language: String,
}

type Cache = RwLock<Option<Arc<Vec<ReadingRule>>>>;

static CACHE: OnceLock<Cache> = OnceLock::new();

fn cache() -> &'static Cache {
    CACHE.get_or_init(|| RwLock::new(None))
}

/// Compiles one stored rule; the error names what is wrong with it.
pub fn compile(row: &DbTtsCleaningRule) -> Result<CompiledRule, String> {
    let mode = MatchMode::parse(&row.match_mode)
        .ok_or_else(|| format!("unknown match mode '{}'", row.match_mode))?;
    CompiledRule::compile(
        row.id.clone(),
        &row.pattern,
        row.replacement.as_deref().unwrap_or_default(),
        mode,
        row.case_insensitive,
    )
}

/// Drops the compiled rules after any write to `tts_cleaning_rules`, local or
/// replicated; the next text to clean reloads them.
pub fn invalidate() {
    *cache().write() = None;
}

fn refresh(db: &DbPool) {
    match repository::list_tts_cleaning_rules(db) {
        Ok(rows) => {
            let compiled = rows
                .iter()
                .filter(|row| row.is_active)
                .filter_map(|row| match compile(row) {
                    Ok(rule) => Some(ReadingRule {
                        rule,
                        language: row.language.clone(),
                    }),
                    Err(error) => {
                        tracing::warn!(rule_id = %row.id, %error, "TTS rule skipped");
                        None
                    }
                })
                .collect();
            *cache().write() = Some(Arc::new(compiled));
        }
        Err(e) => {
            tracing::warn!(error = %e, "TTS clean cache: refresh failed - zostawiam stary stan");
        }
    }
}

/// The active rules that apply to text in `language`.
pub fn rules_for(db: &DbPool, language: Option<&str>) -> Vec<CompiledRule> {
    let loaded = cache().read().clone();
    let rules = match loaded {
        Some(rules) => rules,
        None => {
            refresh(db);
            cache().read().clone().unwrap_or_default()
        }
    };
    rules
        .iter()
        .filter(|r| text_rules::language_matches(&r.language, language))
        .map(|r| r.rule.clone())
        .collect()
}

/// Tekst dla glosu jako segmenty (tester ekranu Reguly). Sklejone segmenty
/// to dokladnie wynik `clean` przed scaleniem bialych znakow.
pub fn clean_segments(text: &str, rules: &[CompiledRule]) -> Vec<RewriteSegment> {
    let mut segments = text_rules::rewrite(rules, &strip_emoji(text));
    for segment in &mut segments {
        segment.text = replace_unspoken(&segment.text);
    }
    segments
}

/// Text for a voice before its personal data is hidden: without emoji, with the
/// rules for `language` applied and without symbols that stand outside a word.
/// The first call loads the rules.
pub fn clean(text: &str, language: Option<&str>, db: &DbPool) -> String {
    let rules = rules_for(db, language);
    let rewritten = text_rules::apply(&rules, &strip_emoji(text));
    single_spaced(&replace_loose_symbols(&rewritten))
}

/// What an embedded voice reads of a cleaned text whose personal data is hidden.
pub fn spoken(text: &str) -> String {
    single_spaced(&replace_unspoken(text))
}

fn single_spaced(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Znaki usuwane przed TTS (Sherpa/Apple/Kokoro nie wymawiaja ich sensownie).
/// NIE zawiera `.`,`,`,`?`,`!`,`-` - te niosa prozodie/intonacje.
const TTS_STRIP_CHARS: &[char] = &[
    ':', '*', '@', '#', '$', '%', '^', '&', '(', ')', '£', '`', '~', '<', '>', '/', '\\', '|', '{',
    '}', '[', ']', ';', '\'', '"', '§', '„', '”', '“', '«', '»',
];

/// Zamienia znaki z `TTS_STRIP_CHARS` na spacje ("a/b" -> "a b", nie "ab").
fn replace_unspoken(s: &str) -> String {
    s.chars()
        .map(|c| if TTS_STRIP_CHARS.contains(&c) { ' ' } else { c })
        .collect()
}

/// `replace_unspoken` for every symbol that does not join two letters or digits.
fn replace_loose_symbols(s: &str) -> String {
    let mut before = None;
    let mut chars = s.chars().peekable();
    let mut out = String::with_capacity(s.len());
    while let Some(c) = chars.next() {
        let inside = before.is_some_and(char::is_alphanumeric)
            && chars.peek().copied().is_some_and(char::is_alphanumeric);
        let loose = TTS_STRIP_CHARS.contains(&c) && !inside;
        out.push(if loose { ' ' } else { c });
        before = Some(c);
    }
    out
}

/// Usuwa znaki Unicode z blokow emoji / symbol / dingbat - niezaleznie od
/// regul z bazy. Wspolczesny TTS (Sherpa, Apple AVSpeech, Kokoro) zwykle
/// nie umie z nimi nic sensownego zrobic; bez stripu wstawia cisze albo
/// rozjeżdża sie prozodyjnie.
///
/// Pokrywa:
///   - U+1F300..U+1FAFF - Misc Pictographs, Emoticons, Transport, Symbols
///   - U+2600..U+27BF   - Misc Symbols + Dingbats
///   - U+1F1E6..U+1F1FF - Regional Indicator Symbols (flagi)
///   - U+FE00..U+FE0F   - Variation Selectors (modyfikatory emoji)
///   - U+E0100..U+E01EF - Variation Selectors Supplement
///   - U+200D            - Zero Width Joiner (klejenie ZWJ-emoji sequences)
fn strip_emoji(s: &str) -> String {
    s.chars()
        .filter(|c| {
            let n = *c as u32;
            !((0x1F300..=0x1FAFF).contains(&n)
                || (0x2600..=0x27BF).contains(&n)
                || (0x1F1E6..=0x1F1FF).contains(&n)
                || (0xFE00..=0xFE0F).contains(&n)
                || (0xE0100..=0xE01EF).contains(&n)
                || n == 0x200D)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Regression: the `@` of an address was removed before the check for personal
    /// data, which then found no address, and the voice read it out.
    #[test]
    fn data_reaches_the_personal_data_check_whole() {
        let conn = rusqlite::Connection::open_in_memory().unwrap();
        crate::db::migrations::run(&conn).unwrap();
        let db: DbPool = Arc::new(crate::db::Db::from_connection(conn));
        let text = "**Umowa** (II K 123/24): <tereza@example.com>";
        let cleaned = clean(text, Some("pl"), &db);
        assert_eq!(cleaned, "Umowa II K 123/24 tereza@example.com");
        assert_eq!(spoken(&cleaned), "Umowa II K 123 24 tereza example.com");
    }
}
