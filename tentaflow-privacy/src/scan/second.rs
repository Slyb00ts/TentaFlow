// ============ File: scan/second.rs - Read doubtful words once more outside their sentence. ============

use super::{
    expression,
    fields::{announced_people, Label, PRODUCT},
    layout::{Layout, CITIES},
    names::{
        base_form, certain, isolated_label, list_item, lists, mean_person, name_after, name_shaped,
        opens_sentence, surname_shaped, Candidates, Isolated, Support, ARTIFACT, OPENING_EVIDENCE,
        ORGANIZATION, PREFIX, WORD_EVIDENCE,
    },
    text::{particle, person, previous_line, Coverage},
    things::contextual,
    Reader, Scan, Span, Word,
};
use anyhow::Result;
use regex::Regex;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::LazyLock;
use zeroize::Zeroizing;

// "Pau Serra i Bosch": what may be the rest of a full name.
static SECOND_SURNAME: LazyLock<Regex> =
    LazyLock::new(|| expression(r"^ i (\p{Lu}[\pL\pM'’ʼ‐‑-]+)(?: \P{Lu}|[^\pL ]|$)"));
// A noun that opens a sentence before a name gets much less support than the name itself.
const OPENING_NOUN: f32 = 0.8;
// How far another meaning must lead before the words are taken for a thing, not a person.
const THING_LEAD: f32 = 1.25;
const NOUN_LEAD: f32 = 6.0;
const THING_LABELS: [&str; 2] = ["Firma: ", "Producent: "];
// The model knows few names with a Polish ending, but it does know them without it.
pub(super) const FEMININE: [(&str, &str); 7] = [
    ("iej", "a"),
    ("ej", "a"),
    ("ą", "a"),
    ("ę", "a"),
    ("ie", "a"),
    ("y", "a"),
    ("i", "a"),
];
pub(super) const MASCULINE: [(&str, &str); 16] = [
    ("owie", ""),
    ("ów", ""),
    ("om", ""),
    ("ami", ""),
    ("ach", ""),
    ("iego", "i"),
    ("iemu", "i"),
    ("owi", ""),
    ("iem", ""),
    ("em", ""),
    ("im", "i"),
    ("ie", ""),
    ("ego", ""),
    ("emu", ""),
    ("a", ""),
    ("u", ""),
];
// The romanised East Asian given name: a second syllable in lower case, beside a surname.
static SYLLABIC_NAME: LazyLock<Regex> = LazyLock::new(|| {
    let given = r"\p{Lu}\p{Ll}{1,4}-\p{Ll}{2,5}";
    let surname = r"\p{Lu}\p{Ll}+";
    expression(&format!("^(?:{given} {surname}|{surname} {given})$"))
});
// Endings that a product, a company or a name in its basic form hardly ever has.
const DECLINED: [&str; 9] = ["iego", "iemu", "owi", "iem", "em", "iej", "ej", "ą", "ę"];
// A whole family: "sprawa Okaforów", "Okaforowie oddali klucze".
const FAMILY_ENDINGS: [(&str, &str); 2] = [("owie", ""), ("ów", "")];

/// Reads short fragments again, away from their sentence, within a limit set by the document size.
pub(super) struct SecondReading<'a, 'd> {
    pub(super) reader: &'a mut Reader<'d>,
    pub(super) left: usize,
}

impl SecondReading<'_, '_> {
    // A capital says nothing at the start of a sentence, so a role or a verb there may look like
    // the first part of the name after it. Written small it no longer does; a real name still does.
    // Next to such a noun the name itself is clearer as well, so its better reading stays.
    pub(super) fn opening_nouns(
        &mut self,
        text: &str,
        words: &mut [Word],
    ) -> Result<BTreeSet<usize>> {
        let mut nouns = BTreeSet::new();
        for i in 0..words.len() {
            let word = &words[i];
            if word.person < WORD_EVIDENCE
                || !text[word.start..word.end].starts_with(char::is_uppercase)
                || !opens_sentence(text, word.start)
            {
                continue;
            }
            let name = name_after(text, words, i);
            if name == 0 || word.person >= OPENING_NOUN * mean_person(&words[i + 1..=i + name]) {
                continue;
            }
            let rest = &text[word.start..text.floor_char_boundary(word.start + 160)];
            let line = rest.lines().next().unwrap_or_default();
            let mut small = Zeroizing::new(String::with_capacity(line.len()));
            let mut letters = line.chars();
            small.extend(letters.next().into_iter().flat_map(char::to_lowercase));
            small.push_str(letters.as_str());
            let Some(small) = self.classify(&small)? else {
                break;
            };
            let noun = small.first().is_some_and(|first| {
                first.start == 0 && first.role + first.other >= 2.0 * first.person
            });
            if noun {
                nouns.insert(word.start);
                // "pROTOKÓŁ" is no word, so nothing beside it reads any better.
                let written = !line.chars().nth(1).is_some_and(char::is_uppercase);
                let same = |(word, clear): &(&mut Word, &Word)| {
                    written && word.end - word.start == clear.end - clear.start
                };
                let following = words[i + 1..=i + name].iter_mut().zip(&small[1..]);
                following
                    .take_while(same)
                    .for_each(|(word, clear)| word.improve(clear));
            }
        }
        Ok(nouns)
    }

    // None when the limit is used up; callers then keep the words protected.
    pub(super) fn classify(&mut self, line: &str) -> Result<Option<Vec<Word>>> {
        if self.left == 0 {
            return Ok(None);
        }
        self.left -= 1;
        self.reader.classify(line).map(Some)
    }

    fn alone(&mut self, label: &str, value: &str) -> Result<Option<Isolated>> {
        let line = Zeroizing::new(format!("{label}{value}"));
        let Some(words) = self.classify(&line)? else {
            return Ok(None);
        };
        let words: Vec<_> = words
            .iter()
            .filter(|w| w.start >= label.len() && !particle(&line[w.start..w.end]))
            .collect();
        let size = words.len().max(1) as f32;
        Ok(Some(Isolated {
            person: words.iter().map(|w| w.person).sum::<f32>() / size,
            weakest: words.iter().map(|w| w.person).fold(1., f32::min),
            rival: words.iter().map(|w| w.rival).sum::<f32>() / size,
            other: words.iter().map(|w| w.other).sum::<f32>() / size,
        }))
    }

    fn base_names_person(&mut self, value: &str) -> Result<bool> {
        for endings in [&MASCULINE[..], &FEMININE[..]] {
            let Some(base) = base_form(value, endings) else {
                continue;
            };
            if CITIES.contains(base.as_str()) {
                continue;
            }
            let alone = self.alone(isolated_label(value), &base)?;
            if alone.is_none_or(|alone| certain(&alone)) {
                return Ok(true);
            }
        }
        Ok(false)
    }

    // "Josep Pla i Casadevall" is one person, "Jan Kot i Ewa" are two. Away from its sentence the
    // conjunction itself tells which: inside a surname it reads like a name. The second surname may
    // sound like a brand, so it needs no evidence of its own.
    pub(super) fn join_surnames(&mut self, text: &str, spans: Vec<Span>) -> Result<Vec<Span>> {
        const COURTESY: &str = "Pan ";
        let mut joined: Vec<Span> = Vec::with_capacity(spans.len());
        for (i, mut span) in spans.iter().cloned().enumerate() {
            if let Some(last) = joined.last_mut().filter(|last| span.start < last.end) {
                last.end = last.end.max(span.end);
                continue;
            }
            let second = SECOND_SURNAME
                .captures(&text[span.end..])
                .and_then(|c| c.get(1))
                .filter(|_| person(&span.category) && text[span.start..span.end].contains(' '))
                .map(|m| (span.end + m.start(), span.end + m.end()))
                .filter(|&(start, end)| {
                    // Whatever is known there already must be this one word.
                    let known = spans.get(i + 1).filter(|next| next.start < end);
                    known.is_none_or(|next| {
                        person(&next.category) && (next.start, next.end) == (start, end)
                    }) && end - span.start <= 96
                });
            if let Some((_, end)) = second {
                let line = Zeroizing::new(format!("{COURTESY}{}", &text[span.start..end]));
                let at = COURTESY.len() + span.end - span.start + 1;
                let words = self.classify(&line)?.unwrap_or_default();
                if words.iter().any(|w| w.start == at && w.person >= w.other) {
                    span.end = end;
                }
            }
            joined.push(span);
        }
        Ok(joined)
    }

    // Next to a company label a product or a company takes the lead over a person; a name does not.
    pub(super) fn names_thing(&mut self, value: &str) -> Result<bool> {
        let family = base_form(value, &FAMILY_ENDINGS).filter(|_| !value.contains(' '));
        let value = family.as_ref().map_or(value, |base| base.as_str());
        let capital = value.starts_with(char::is_uppercase);
        // Words in capitals only give too little evidence either way. A declined name reads like a
        // thing next to a company label, and so does "Seo-yeon Park" because of its surname.
        if value.len() > 96
            || SYLLABIC_NAME.is_match(value)
            || (capital
                && value
                    .split_whitespace()
                    .any(|w| DECLINED.iter().any(|ending| w.ends_with(ending))))
            || !value
                .split_whitespace()
                .any(|w| w.chars().skip(1).any(char::is_lowercase))
        {
            return Ok(false);
        }
        for label in THING_LABELS {
            let Some(alone) = self.alone(label, value)? else {
                return Ok(false);
            };
            let thing = if capital {
                alone.rival >= THING_LEAD * alone.person
            } else {
                alone.other >= NOUN_LEAD * alone.person
            };
            if !thing {
                return Ok(false);
            }
        }
        Ok(true)
    }

    fn names_person(&mut self, value: &str, support: Support) -> Result<bool> {
        let Some(alone) = self.alone(isolated_label(value), value)? else {
            return Ok(true);
        };
        let accepted = match support {
            Support::Likely => alone.person >= alone.rival,
            _ => certain(&alone),
        };
        Ok(accepted || self.base_names_person(value)?)
    }

    // Returns single words that a label announces as a person, though nothing else confirms it.
    pub(super) fn reconsider(
        &mut self,
        text: &str,
        layout: &Layout,
        candidates: Candidates,
        scan: &mut Scan,
    ) -> Result<Vec<(usize, usize)>> {
        let mut ordered: Vec<_> = candidates
            .0
            .into_iter()
            .map(|((start, end), support)| {
                let value = &text[start..end];
                // "Wersja Haliny Brzozy": the noun is not a part of the name.
                let name = ARTIFACT
                    .find(value)
                    .map(|noun| value[noun.end()..].trim_start())
                    .filter(|name| name.contains(' ') && name_shaped(name));
                match name {
                    Some(name) => (support.max(Support::Likely), (end - name.len(), end)),
                    None => (support, (start, end)),
                }
            })
            .collect();
        ordered.sort_unstable();
        let lists = lists(text);
        let mut things = layout.things.clone();
        // A surname may sound like a town, but not every name in the list.
        for towns in lists.iter().filter(|items| {
            items
                .iter()
                .all(|&(start, end)| CITIES.contains(&text[start..end]))
        }) {
            things.extend(towns);
        }
        let things = Coverage::of(things);
        let mut verdicts = BTreeMap::new();
        let mut rejected = vec![];
        for group in ordered.chunk_by(|a, b| a.0 == b.0) {
            let covered = Coverage::new(scan.spans.iter().filter(|s| person(&s.category)));
            for &(support, (start, end)) in group {
                let value = &text[start..end];
                let name = PREFIX.replace(value, "");
                // Next to such words the sentence itself cannot tell a person from a thing.
                let support = if ORGANIZATION.is_match(&name)
                    || PRODUCT.is_match(previous_line(text, start))
                {
                    support.max(Support::Likely)
                } else {
                    support
                };
                let accepted = if things.contains(start, end) {
                    continue;
                } else if support == Support::Certain {
                    true
                } else if covered.contains(start, end) {
                    continue;
                } else if let Some(&verdict) = verdicts.get(&(support, value)) {
                    verdict
                } else {
                    let verdict = (support == Support::Faint
                        || self.names_person(value, support)?)
                        && !self.names_thing(&name)?;
                    verdicts.insert((support, value), verdict);
                    verdict
                };
                if accepted {
                    contextual(text, &Span::person(start, end), scan);
                } else if support == Support::Faint {
                    rejected.push((start, end));
                }
            }
        }
        // "Tehrani 3 dni, Haddad 5 dni": what looks like a thing on its own is a person among people.
        let people: BTreeSet<_> = scan
            .spans
            .iter()
            .filter(|s| person(&s.category))
            .filter_map(|s| list_item(text, s.start, s.end))
            .collect();
        for (start, end) in rejected {
            if list_item(text, start, end).is_some_and(|item| people.contains(&item)) {
                contextual(text, &Span::person(start, end), scan);
            }
        }
        let covered = Coverage::new(scan.spans.iter().filter(|s| person(&s.category)));
        let mut verdicts = BTreeMap::new();
        let mut unresolved = BTreeSet::new();
        for (start, end, label) in announced_people(text, &layout.cells) {
            if covered.contains(start, end) {
                continue;
            }
            let value = &text[start..end];
            let known = match verdicts.get(value) {
                _ if label == Label::Name => true,
                Some(&known) => known,
                None if label == Label::Side => self
                    .alone(isolated_label(value), value)?
                    .is_none_or(|alone| certain(&alone) && alone.weakest >= OPENING_EVIDENCE),
                None => self.names_person(value, Support::Doubtful)?,
            };
            if label != Label::Name {
                verdicts.insert(value, known);
            }
            // A label that promises a person outweighs likeness to a company.
            let doubtful = matches!(label, Label::Mention | Label::Side);
            if known && (!doubtful || !self.names_thing(value)?) {
                contextual(text, &Span::person(start, end), scan);
            } else if !value.contains(' ')
                && (label == Label::Human || (label == Label::Party && !self.names_thing(value)?))
            {
                unresolved.insert((start, end));
            }
        }
        let people = Coverage::new(scan.spans.iter().filter(|s| person(&s.category)));
        for items in lists {
            let (known, others): (Vec<_>, Vec<_>) = items
                .into_iter()
                .partition(|&(start, end)| people.contains(start, end));
            for (start, end) in others.into_iter().filter(|_| !known.is_empty()) {
                let value = &text[start..end];
                if surname_shaped(value)
                    && !CITIES.contains(value)
                    && !things.contains(start, end)
                    // The label promised people, and the list does name some.
                    && (unresolved.remove(&(start, end))
                        || (self.names_person(value, Support::Doubtful)?
                            && !self.names_thing(value)?))
                {
                    contextual(text, &Span::person(start, end), scan);
                }
            }
        }
        Ok(unresolved.into_iter().collect())
    }
}
