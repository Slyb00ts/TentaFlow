// ============ File: transform.rs - Replace only verified ranges and constrain restoration to visible answer text. ============

use super::{scan::fingerprint, Scan};
use anyhow::{ensure, Result};
use hmac::{Hmac, KeyInit, Mac};
use regex::Regex;
use sha2::Sha256;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::ops::Range;
use std::sync::LazyLock;
use zeroize::Zeroizing;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    Pseudonymize,
    Anonymize,
}

pub struct Replacement {
    pub start: usize,
    pub end: usize,
    pub marker: String,
}

pub struct ProtectedText {
    pub text: String,
    pub replacements: Vec<Replacement>,
}

pub const MASK: &str = "[ukryto]";
static MARKER: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\[\[TF_[A-Z_]{1,40}_[0-9a-f]{24}\]\]").unwrap());

// Only exact repetitions within the same disclosure scope get the same marker.
pub struct MarkerScope(Zeroizing<[u8; 32]>);

impl MarkerScope {
    pub fn new() -> Result<Self> {
        let mut secret = Zeroizing::new([0; 32]);
        getrandom::fill(secret.as_mut()).map_err(|_| anyhow::anyhow!("no marker randomness"))?;
        Ok(Self(secret))
    }

    fn token(&self, kind: &str, value: &str) -> Result<String> {
        let tag = match kind {
            "PERSON_NAME" | "PERSON_ALIAS" => "OSOBA",
            "POSTAL_ADDRESS" | "GEO_LOCATION" => "ADRES",
            "PHONE_NUMBER" => "TELEFON",
            "EMAIL_ADDRESS" => "EMAIL",
            "BANK_ACCOUNT_IDENTIFIER" => "RACHUNEK",
            "DATE_OF_BIRTH" => "DATA",
            "ORGANIZATION_NAME" => "FIRMA",
            _ => "ID",
        };
        let mut mac = Hmac::<Sha256>::new_from_slice(self.0.as_ref())
            .map_err(|_| anyhow::anyhow!("invalid scope"))?;
        mac.update(tag.as_bytes());
        mac.update(&[0]);
        mac.update(value.as_bytes());
        let id = mac.finalize().into_bytes();
        Ok(format!("[[TF_{tag}_{}]]", hex::encode(&id[..12])))
    }
}

impl Scan {
    pub fn transform(&self, text: &str, mode: Mode, scope: &MarkerScope) -> Result<ProtectedText> {
        ensure!(self.review.is_none(), "local review required");
        ensure!(self.fingerprint == fingerprint(text), "source changed");
        let mut output = String::with_capacity(text.len());
        let mut replacements = Vec::with_capacity(self.spans.len());
        let mut consumed = 0;
        for span in &self.spans {
            ensure!(
                span.start >= consumed
                    && span.start < span.end
                    && span.end <= text.len()
                    && text.is_char_boundary(span.start)
                    && text.is_char_boundary(span.end),
                "invalid protection boundary"
            );
            let marker = match mode {
                Mode::Pseudonymize => scope.token(&span.category, &text[span.start..span.end])?,
                Mode::Anonymize => MASK.to_owned(),
            };
            output.push_str(&text[consumed..span.start]);
            output.push_str(&marker);
            replacements.push(Replacement {
                start: span.start,
                end: span.end,
                marker,
            });
            consumed = span.end;
        }
        output.push_str(&text[consumed..]);
        Ok(ProtectedText {
            text: output,
            replacements,
        })
    }
}

pub fn markers(text: &str) -> impl Iterator<Item = &str> {
    MARKER.find_iter(text).map(|m| m.as_str())
}

// A marker as a model returns it: in its brackets or with both pairs left out.
static RETURNED: LazyLock<Regex> = LazyLock::new(|| {
    let core = "TF_[A-Z_]{1,40}_[0-9a-f]{24}";
    Regex::new(&format!(r"\[\[{core}\]\]|{core}")).unwrap()
});
// What damage leaves of a marker of any call: a tag with most of the digits.
static REMNANT: LazyLock<Regex> =
    LazyLock::new(|| Regex::new("TF_[A-Z_]{1,40}[0-9a-f]{16}").unwrap());
// So many digits in a row are left even when a model changed two of the 24.
const TRACE: usize = 8;
static DIGITS: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(&format!("[0-9A-Fa-f]{{{TRACE},}}")).unwrap());
static TAGGED: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\bTF_\w+").unwrap());

/// Gives every marker in the complete answer of a model its exact form, or `None` when one of
/// them is damaged.
///
/// Small models copy a marker and leave out its brackets. With the tag and all the digits standing
/// there as a word of their own, it still names one marker and nothing is guessed; whether it may
/// be restored is for [`restore_visible`] to say. Any other change could name other data, so it is
/// neither put right nor shown. `issued` are the markers the model was given: only they tell a
/// short remnant, such as `TF_ID_3f`, from an ordinary name.
///
/// `visible` says that `answer` is the complete text a person will read. Only there may a marker
/// of `issued` also stand in one pair of brackets in place of two, and only in prose. Elsewhere
/// such brackets can be a link, a list or an index, and in what a tool is given nobody can tell.
pub fn exact_markers(answer: &str, issued: &[String], visible: bool) -> Option<String> {
    let mut tags = BTreeSet::new();
    let mut traces = HashSet::new();
    for marker in issued {
        if let Some((tag, digits)) = marker.trim_matches(['[', ']']).rsplit_once('_') {
            tags.insert(tag);
            traces.extend(digits.as_bytes().windows(TRACE));
        }
    }
    let damaged = |between: &str, last: bool| {
        // Markdown escapes the underscores of a name.
        let between = between.replace(r"\_", "_");
        REMNANT.is_match(&between)
            || DIGITS.find_iter(&between).any(|run| {
                let run = run.as_str().to_ascii_lowercase();
                run.as_bytes().windows(TRACE).any(|at| traces.contains(at))
            })
            || TAGGED.find_iter(&between).any(|word| {
                let cut = last && word.end() == between.trim_end().len();
                let word = word.as_str();
                tags.iter().any(|tag| {
                    (cut && tag.starts_with(word))
                        || word.strip_prefix(tag).is_some_and(|rest| {
                            rest.bytes()
                                .all(|c| matches!(c, b'_' | b'0'..=b'9' | b'a'..=b'f'))
                        })
                })
            })
    };
    let mut exact = String::with_capacity(answer.len());
    // Where in `exact` the markers begin that had one pair of brackets.
    let mut paired = Vec::new();
    let mut cursor = 0;
    for m in RETURNED.find_iter(answer) {
        let between = &answer[cursor..m.start()];
        if damaged(between, false) {
            return None;
        }
        cursor = m.end();
        if m.as_str().starts_with('[') {
            exact.extend([between, m.as_str()]);
            continue;
        }
        let marker = format!("[[{}]]", m.as_str());
        let rest = &answer[m.end()..];
        match between.strip_suffix('[').filter(|_| rest.starts_with(']')) {
            Some(before) if visible && issued.contains(&marker) => {
                exact.push_str(before);
                paired.push(exact.len());
                cursor += 1;
            }
            _ => {
                let left = answer[..m.start()].chars().next_back();
                let right = rest.chars().next();
                // One bracket left behind is damage too.
                if left.is_some_and(|c| c.is_alphanumeric() || "_\\[".contains(c))
                    || right.is_some_and(|c| c.is_alphanumeric() || "_\\]".contains(c))
                {
                    return None;
                }
                exact.push_str(between);
            }
        }
        exact.push_str(&marker);
    }
    let rest = &answer[cursor..];
    if damaged(rest, true) {
        return None;
    }
    exact.push_str(rest);
    if !paired.is_empty() {
        let in_prose =
            |place: Place| place.prose || paired.binary_search(&place.marker.start).is_err();
        if !places(&exact).into_iter().all(in_prose) {
            return None;
        }
    }
    Some(exact)
}

// A case number, contract number or date: whole segments joined by slashes, never a path.
static REFERENCE: LazyLock<Regex> = LazyLock::new(|| {
    let segment = r"(?:[0-9]{1,10}|\p{Lu}{1,5}(?:\.[0-9]{1,6})*)";
    Regex::new(&format!("^{segment}(?:[/-]{segment}){{1,6}}$")).unwrap()
});
// Parts of an answer that carry brackets of their own: markers, masks and footnotes.
static OPAQUE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"\[\[TF_[A-Z_]{1,40}_[0-9a-f]{24}\]\]|\[ukryto\]|\[F?[0-9]{1,3}\]").unwrap()
});
// Letters, digits, spaces and prose punctuation. Tabs, control and zero-width characters, table
// bars and every other sign of a syntax are absent, so they refuse the paragraph.
static PROSE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"^[\p{L}\p{M}\p{N}\p{Zs}€£/.,;:!?()„”“«»"'’*#%§+°…•–\x{2014}-]*$"#).unwrap()
});
// Syntax that prose characters alone can spell: schemes, quoted cells and keys, link definitions,
// lowercase keys (but not a bullet such as "- kontakt:"), calls (but not an inflection such as
// "złożył(a)") and command options.
static SYNTAX: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(concat!(
        r"(?i:\b(?:https?|wss?|s?ftp|file|mailto|javascript):|\bwww\.)",
        r#"|\]["':(\[]|["']\[\[|["']\s*:"#,
        r"|^\s*\p{Ll}[\p{L}\p{N}-]*:",
        r"|[\p{L}\p{N}]\((?:[^\p{Ll}-]|\p{Ll}+[^\p{Ll})]|$)",
        r"|(?:^|\s)--?\p{L}",
    ))
    .unwrap()
});
// Blocks that reach over blank lines and are unknown to [`structures`]: strings, comments,
// formulas, a leading metadata block and an argument list left open.
const BLOCKS: &str = r#""""|'''|\$\$|/\*|\A---\s*$|[(\[]\s*$"#;
// All blocks that reach over blank lines, with markup, code and objects.
static ENCLOSING: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(&format!(r"(?mR)[<\x60{{]|~~~|{BLOCKS}")).unwrap());
// What makes brackets or inline code in another paragraph more than they look like.
static UNSETTLED: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(&format!(r"(?mR){BLOCKS}|^[\s>]*\[[^\[\]]+\]:")).unwrap());
// A line whose only code is a marker: alone in it or in its list item, behind a label, or in a
// sentence with a capital letter and a full stop. A command such as "echo `...`" is none of these.
static QUOTED: LazyLock<Regex> = LazyLock::new(|| {
    let code = r"\*{0,2}\x60\[\[TF_[A-Z_]{1,40}_[0-9a-f]{24}\]\]\x60\*{0,2}";
    let item = r"(?:[-*•]|[0-9]{1,3}[.)])\p{Zs}{1,3}";
    let words = format!(r"(?:{item}\*{{0,2}}\p{{L}}|\*{{0,2}}\p{{Lu}})[^\x60]*");
    let alone = format!(
        r"(?:(?:{item})?|{words}:\*{{0,2}}\p{{Zs}}){code}(?:\p{{Zs}}\[F?[0-9]{{1,3}}\])*[.,;]?"
    );
    let sentence = format!(r#"(?:(?:{item})?|{words}){code}[^\x60]*[.!?][”"»)*]{{0,3}}"#);
    Regex::new(&format!(r"^\p{{Zs}}{{0,3}}(?:{alone}|{sentence})\s*$")).unwrap()
});

/// A slash belongs to references in this line and the line is prose, not a syntax.
fn plain(line: &str) -> bool {
    let line = line.trim_end_matches(['\r', '\n']);
    let words = OPAQUE.replace_all(line, " ");
    PROSE.is_match(&words)
        && !SYNTAX.is_match(line)
        && words
            .split_whitespace()
            .filter(|word| word.contains('/'))
            .all(|word| {
                let word = word
                    .trim_start_matches(['(', '„', '“', '«', '*'])
                    .trim_end_matches([')', '.', ',', ';', ':', '!', '?', '”', '“', '»', '*']);
                REFERENCE.is_match(word) && word.contains(|c: char| c.is_ascii_digit())
            })
}

/// The lines of the paragraphs in which `fits` holds for every line. A paragraph is judged as a
/// whole, because an address, a definition or a table may continue on the next line.
fn paragraphs(text: &str, fits: impl Fn(&str) -> bool) -> Vec<bool> {
    let lines: Vec<&str> = text.split_inclusive('\n').collect();
    lines
        .chunk_by(|a, b| !a.trim().is_empty() && !b.trim().is_empty())
        .flat_map(|paragraph| {
            let all = paragraph.iter().all(|line| fits(line));
            std::iter::repeat_n(all, paragraph.len())
        })
        .collect()
}

/// Lines whose slashes cannot be part of an address, a path or code.
fn reference_lines(text: &str) -> Vec<bool> {
    let enclosed = ENCLOSING.is_match(text);
    paragraphs(text, |line| !enclosed && plain(line))
}

/// Lines of prose. Inline code that ends in its own line is one more word there.
fn prose_lines(text: &str) -> Vec<bool> {
    let unsettled = UNSETTLED.is_match(text);
    paragraphs(text, |line| {
        !unsettled && plain(&INLINE_CODE.replace_all(line, "0"))
    })
}

// Markdown also ends a line at a lone CR.
static LINE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"[^\r\n]*(?:\r\n|\n|\r)|[^\r\n]+").unwrap());
// A code fence, also one inside list items and quotations: what precedes it, the run, the rest.
static FENCE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^((?:[\s>]|(?:[-+*]|[0-9]{1,9}[.)])[ \t])*)(\x60{3,}|~{3,})(.*)$").unwrap()
});
static FENCE_RUN: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\x60{3,}|~{3,}").unwrap());
static INDENTED: LazyLock<Regex> = LazyLock::new(|| {
    let item = r"(?:[-+*]|[0-9]{1,9}[.)])(?:[ \t]{5}|\t[ \t]|[ \t]+\t)";
    Regex::new(&format!(r"^(?: {{4}}| {{0,3}}\t| {{0,3}}{item})")).unwrap()
});
static INLINE_CODE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\x60[^\x60]+\x60").unwrap());
// The target of a link that ends in the line it started in.
static LINK_TARGET: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"\]\([^()\s]*(?:\([^()\s]*\)[^()\s]*)*(?:\s+(?:"[^"]*"|'[^']*'))?\s*\)"#).unwrap()
});
static LINK_DEFINITION: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[\s>]*(\[[^\[\]]+\]):").unwrap());
static AUTOLINK: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"<(?:(?i:https?|ftp|mailto|tel):[^\s<>]*|[^\s<>@]+@[^\s<>@]+)>").unwrap()
});
static TAG: LazyLock<Regex> = LazyLock::new(|| {
    let value = r#"(?:"[^"<]*"|'[^'<]*'|[^\s"'=<>\x60]+)"#;
    let attribute = format!(r"\s+[\p{{L}}_:][\w:.-]*(?:\s*=\s*{value})?");
    Regex::new(&format!(
        r"<(/?)([A-Za-z][\w:.-]*)(?:{attribute})*\s*/?>|<!--(?:[^-]|-[^-])*-->"
    ))
    .unwrap()
});
static CLOSING_TAG: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"</([A-Za-z][\w:.-]*)").unwrap());
static TORN_TAG: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"<[A-Za-z/!?]").unwrap());
static STRING: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#""(?:[^"\\]|\\.)*""#).unwrap());
static STRING_KEY: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"^\s*["'][^"']*["']\s*:"#).unwrap());
// Brackets that close in their own line, among them a numeric interval such as [0, 5).
static BRACKETS: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(concat!(
        r#"\{[^{}\[\]"'\x60]*\}|\[[^{}\[\]"'\x60]*\]"#,
        r"|[\[(][0-9\s,.;%+∞–-]*[\])]",
    ))
    .unwrap()
});

/// The start of every line and whether a structure that reaches over line ends covers it: a code
/// block, a JSON object or array, markup, inline code or a link. A structure left open, or one
/// that two readers of Markdown would end in different places, covers the rest of the text.
fn structures(text: &str) -> Vec<(usize, bool)> {
    let lines: Vec<(usize, &str)> = LINE
        .find_iter(text)
        .map(|m| (m.start(), m.as_str().trim_end_matches(['\r', '\n'])))
        .collect();
    // A reader that knows only LF and one that also knows CR see different fences in such a text.
    let mixed_ends = text.contains('\n') && text.replace("\r\n", "").contains('\r');
    let mut last_closing = HashMap::new();
    for (at, (_, line)) in lines.iter().enumerate() {
        for tag in CLOSING_TAG.captures_iter(line) {
            last_closing.insert(tag[1].to_lowercase(), at);
        }
    }
    let mut covered = Vec::with_capacity(lines.len());
    let mut fence: Option<(String, String, usize)> = None;
    let mut elements = HashMap::<String, usize>::new();
    // The bracket lines of objects and arrays: line, openers, closers, whether it ends open.
    let mut edges = Vec::new();
    // An inline structure can go on only to the end of its paragraph.
    let mut dangling = false;
    let mut sealed = false;
    for (at, (_, line)) in lines.iter().enumerate() {
        if sealed {
            covered.push(true);
            continue;
        }
        let mark = FENCE.captures(line);
        if let Some((indent, run, inner)) = &mut fence {
            covered.push(true);
            if let Some(mark) = mark {
                if mark[1] == **indent
                    && mark[2].starts_with(run.as_str())
                    && mark[3].trim().is_empty()
                {
                    // An unpaired fence inside the block is its end for a simpler reader.
                    sealed = *inner % 2 == 1;
                    fence = None;
                } else {
                    *inner += 1;
                }
            }
            continue;
        }
        let marked_up = !elements.is_empty();
        if let Some(mark) = mark {
            sealed = marked_up || mixed_ends || mark[3].contains('\u{60}');
            let indent = mark[1].replace(|c: char| !c.is_whitespace() && c != '>', " ");
            fence = Some((indent, mark[2].to_owned(), 0));
            dangling = false;
            covered.push(true);
            continue;
        }
        if line.trim().is_empty() {
            dangling = false;
            covered.push(marked_up);
            continue;
        }
        sealed = FENCE_RUN.find_iter(line).count() % 2 == 1;

        let mut rest = OPAQUE.replace_all(line, "x").into_owned();
        if !dangling {
            rest = INLINE_CODE.replace_all(&rest, "x").into_owned();
        }
        dangling |= rest.contains('\u{60}')
            || rest.matches("](").count() > LINK_TARGET.find_iter(&rest).count()
            || LINK_DEFINITION
                .captures(line)
                .is_some_and(|definition| definition[1] != *MASK);

        let markup = AUTOLINK.replace_all(&rest, "x").into_owned();
        rest = TAG.replace_all(&markup, "").into_owned();
        for tag in TAG.captures_iter(&markup) {
            let Some(name) = tag.get(2).map(|name| name.as_str().to_lowercase()) else {
                continue;
            };
            if !tag[1].is_empty() {
                if let Some(open) = elements.get_mut(&name) {
                    *open -= 1;
                    if *open == 0 {
                        elements.remove(&name);
                    }
                }
            } else if opens_element(&name, rest.trim().is_empty())
                || (!is_void(&name) && last_closing.get(&name).is_some_and(|last| *last >= at))
            {
                *elements.entry(name).or_default() += 1;
            }
        }
        sealed |= TORN_TAG.is_match(&rest);

        let without_strings = STRING.replace_all(&rest, "\u{1}").into_owned();
        // Unpaired quotes leave it open what is inside a string, so every bracket counts.
        if !without_strings.contains('"') {
            rest = without_strings;
        }
        let mut list_of_strings = false;
        // The bound keeps deep nesting linear; brackets it leaves count as open.
        for _ in 0..16 {
            list_of_strings |= BRACKETS
                .find_iter(&rest)
                .any(|group| group.as_str().contains('\u{1}'));
            let outer = BRACKETS.replace_all(&rest, " ").into_owned();
            if outer == rest {
                break;
            }
            rest = outer;
        }
        let openers = rest.matches(['{', '[']).count();
        let closers = rest.matches(['}', ']']).count();
        if openers + closers > 0 {
            edges.push((
                at,
                openers,
                closers,
                rest.rfind(['{', '[']) > rest.rfind(['}', ']']),
            ));
        }
        covered.push(
            sealed
                || dangling
                || list_of_strings
                || !elements.is_empty()
                || INDENTED.is_match(line)
                || STRING_KEY.is_match(line),
        );
    }
    if let Some(start) = edges.iter().position(|(_, openers, ..)| *openers > 0) {
        let edges = &edges[start..];
        let balance = |edge: &(usize, usize, usize, bool)| edge.1 as i64 - edge.2 as i64;
        let (last, .., ends_open) = edges[edges.len() - 1];
        let end = if ends_open || edges.iter().map(balance).sum::<i64>() > 0 {
            covered.len()
        } else {
            last + 1
        };
        covered[edges[0].0..end].fill(true);
    }
    lines
        .into_iter()
        .zip(covered)
        .map(|((start, _), covered)| (start, covered))
        .collect()
}

fn is_void(name: &str) -> bool {
    matches!(
        name,
        "area"
            | "base"
            | "br"
            | "col"
            | "embed"
            | "hr"
            | "img"
            | "input"
            | "link"
            | "meta"
            | "source"
            | "track"
            | "wbr"
    )
}

/// An element that covers what follows although nothing closes it. A tag among words that is
/// never closed is a blank to fill in, such as "dnia <data>".
fn opens_element(name: &str, alone_in_line: bool) -> bool {
    !is_void(name)
        && (alone_in_line
            || matches!(
                name,
                "code" | "iframe" | "pre" | "script" | "style" | "svg" | "template" | "textarea"
            ))
}

/// A marker of an answer and what the recipient sees in its place.
struct Place {
    marker: Range<usize>,
    /// The text is read there and not run, followed or parsed, see [`restore_visible`].
    readable: bool,
    /// Readable, and every line of the paragraph is prose, this one also without any code.
    prose: bool,
}

/// Every marker of the complete answer `text`, in order.
fn places(text: &str) -> Vec<Place> {
    let mut places = Vec::new();
    let mut hidden = false;
    let mut link = false;
    let structures = structures(text);
    let mut start = 0;
    let lines = text.split_inclusive('\n');
    for ((line, references), prose) in lines.zip(reference_lines(text)).zip(prose_lines(text)) {
        if line.contains('<') {
            hidden = true;
        }
        if line.contains("](") {
            link = true;
        }
        let block = line.starts_with("    ")
            || line.starts_with('\t')
            || line.trim_start().starts_with("~~~");
        let quoted = prose && QUOTED.is_match(line) && MARKER.find_iter(line).count() == 1;
        let safe = !hidden
            && !link
            && !block
            && (references || !line.contains('/'))
            && (quoted
                || !line.contains([
                    '\u{60}', '<', '>', '\\', '{', '}', '=', '@', '\u{200b}', '\u{202e}',
                ]))
            && !line.contains("]:")
            && !line.contains("](")
            && !line.contains("][");
        for m in MARKER.find_iter(line) {
            let (mut before, mut after) = (&line[..m.start()], &line[m.end()..]);
            if quoted {
                before = before.trim_end_matches('\u{60}');
                after = after.trim_start_matches('\u{60}');
            }
            let left = before.chars().next_back();
            let right = after.chars().next();
            let bounded = left.is_none_or(|c| c.is_whitespace() || "(:„“'\"«*-–".contains(c))
                && right.is_none_or(|c| c.is_whitespace() || ").,;:?!»”'\"*".contains(c));
            let at = start + m.start();
            let within = structures.partition_point(|(line, _)| *line <= at);
            let structured = within == 0 || structures[within - 1].1;
            let readable = safe && bounded && !structured;
            places.push(Place {
                marker: at..start + m.end(),
                readable,
                prose: readable && prose && !quoted,
            });
        }
        start += line.len();
        if line.contains(')') {
            link = false;
        }
        if line.contains('>') {
            hidden = false;
        }
    }
    places
}

/// Puts the data back where the recipient reads it as ordinary text and masks every other marker.
///
/// Hidden in the whole line: a line with a backtick, `<`, `>`, `\`, `{`, `}`, `=`, `@`, a
/// zero-width space, a right-to-left override, `](`, `][` or `]:`, and one with a slash outside
/// case numbers and dates written in prose. Hidden also: a marker glued to anything but a space,
/// quotation mark or sentence punctuation, one whose brackets or digits are broken up, and one
/// inside a structure listed at [`structures`], whichever of LF, CRLF and CR ends its lines.
///
/// Backticks do not hide the only marker of a line of prose when they enclose that marker and
/// nothing else, see [`QUOTED`]. Small models set a copied address that way, and it is still only
/// read. They stay around the data.
///
/// `text` must be the complete answer. A fragment of it, such as one frame of a stream, does not
/// show the structure it belongs to.
pub fn restore_visible(
    text: &str,
    lookup: impl FnMut(&str) -> Result<Option<Zeroizing<String>>>,
) -> Result<String> {
    restore_visible_from(text, 0, lookup)
}

/// The same for an answer that is still being written: `text` is all of it so far, and only what
/// stands behind `from`, the begin of a paragraph, is given back. `text` must end with a whole
/// paragraph, because nothing in a paragraph is known to be prose before its end.
pub fn restore_visible_from(
    text: &str,
    from: usize,
    mut lookup: impl FnMut(&str) -> Result<Option<Zeroizing<String>>>,
) -> Result<String> {
    const LIMIT: usize = 16 * 1024 * 1024;
    let mut out = String::with_capacity(text.len() - from);
    let mut cursor = from;
    for Place {
        marker: at,
        readable,
        ..
    } in places(text)
    {
        if at.start < from {
            continue;
        }
        out.push_str(&text[cursor..at.start]);
        cursor = at.end;
        let marker = &text[at];
        let original = if readable { lookup(marker)? } else { None };
        // An intermediate node holds the marker itself in place of the data, so its own text is
        // the one value that may keep the brackets.
        let shown = original.filter(|value| {
            value.as_str() == marker
                || !value.contains(['\n', '\r', '<', '>', '\u{60}', '[', ']', '\\'])
        });
        out.push_str(shown.as_deref().map_or(MASK, String::as_str));
        ensure!(out.len() <= LIMIT, "answer expansion limit");
    }
    out.push_str(&text[cursor..]);
    ensure!(out.len() <= LIMIT, "answer expansion limit");
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Span;

    #[test]
    fn exact_bytes_round_trip_only_for_issued_visible_markers() {
        let scope = MarkerScope::new().unwrap();
        let text = "Imię:\tSøren\u{a0}Hồ\r\nOdpowiedź: 001.0";
        let a = text.find('S').unwrap();
        let b = text.find('\r').unwrap();
        let scan = Scan {
            spans: vec![Span {
                start: a,
                end: b,
                category: "PERSON_NAME".to_owned(),
            }],
            review: None,
            fingerprint: fingerprint(text),
        };
        assert!(scan
            .transform(&text.replace("001", "002"), Mode::Pseudonymize, &scope)
            .is_err());
        let clean = scan.transform(text, Mode::Anonymize, &scope).unwrap();
        assert_eq!(clean.text, "Imię:\t[ukryto]\r\nOdpowiedź: 001.0");
        let protected = scan.transform(text, Mode::Pseudonymize, &scope).unwrap();
        let key = &protected.replacements[0].marker;
        let foreign = MarkerScope::new()
            .unwrap()
            .token("PERSON_NAME", &text[a..b])
            .unwrap();
        assert_ne!(*key, foreign);
        assert_eq!(*key, scope.token("PERSON_NAME", &text[a..b]).unwrap());
        let model = format!(
            "{key}, dziękuję. {foreign}\n[klik](https://test.invalid/{key})\n~~~\n{key}\n~~~"
        );
        let answer = restore_visible(&model, |k| {
            Ok((k == key).then(|| Zeroizing::new(text[a..b].to_owned())))
        })
        .unwrap();
        assert_eq!(answer,"Søren\u{a0}Hồ, dziękuję. [ukryto]\n[klik](https://test.invalid/[ukryto])\n~~~\n[ukryto]\n~~~");
    }

    const PERSON: &str = "[[TF_OSOBA_00000000000000000000000a]]";
    const EMAIL: &str = "[[TF_EMAIL_00000000000000000000000b]]";
    const FOREIGN: &str = "[[TF_OSOBA_00000000000000000000000c]]";

    fn shown(text: &str) -> String {
        restore_visible(text, |key| {
            Ok(match key {
                PERSON => Some(Zeroizing::new("Søren Åström".to_owned())),
                EMAIL => Some(Zeroizing::new("soren@example.invalid".to_owned())),
                _ => None,
            })
        })
        .unwrap()
    }

    fn bare(marker: &str) -> &str {
        marker.trim_matches(['[', ']'])
    }

    /// What the user reads when the model was given `PERSON` and `EMAIL`.
    fn answered(text: &str) -> Option<String> {
        exact_markers(text, &[PERSON.to_owned(), EMAIL.to_owned()], true).map(|text| shown(&text))
    }

    /// Bielik 1.5B copied the tag and every digit of a marker without its brackets, and the user
    /// read the marker in place of the address.
    #[test]
    fn a_marker_without_its_brackets_is_the_same_marker() {
        for text in [
            "Adres e-mail z załącznika to {E}.",
            "{E}",
            "**{P}** („{P}”, {E})\n\n- {P}, sprawa C/483/2026;\r\n- kontakt: {E}",
            "\u{60}{P}\u{60}",
            // Places where no marker is restored.
            "https://example.invalid/{P}",
            "[adres](https://example.invalid/{P})",
            "~~~\n{P}\n~~~",
            "{\"osoba\": \"{P}\"}",
            "| {P} | <b>{E}</b> |",
            "{P}-a, x.{E}, {P}\u{200b}",
        ] {
            let whole = text.replace("{P}", PERSON).replace("{E}", EMAIL);
            let stripped = text
                .replace("{P}", bare(PERSON))
                .replace("{E}", bare(EMAIL));
            assert_eq!(answered(&whole), Some(shown(&whole)), "{text:?}");
            assert_eq!(answered(&stripped), Some(shown(&whole)), "{text:?}");
        }
        assert_eq!(
            answered(&format!("Adres to {}.", bare(EMAIL))).unwrap(),
            "Adres to soren@example.invalid."
        );
        // Whole, but not issued to this model.
        let foreign = format!("{} i {}.", bare(FOREIGN), bare(PERSON));
        assert_eq!(answered(&foreign).unwrap(), "[ukryto] i Søren Åström.");
        assert_eq!(
            exact_markers(&foreign, &[], true).map(|t| shown(&t)),
            answered(&foreign)
        );
    }

    #[test]
    fn a_damaged_marker_stops_the_answer_and_an_ordinary_name_does_not() {
        let core = bare(EMAIL);
        let digits = &core[core.len() - 24..];
        for text in [
            // Brackets of one side, uneven, escaped or set apart.
            format!("[{core}"),
            format!("[{core}]]"),
            format!("[[{core}"),
            format!("{core}]]"),
            format!("[[{core}]"),
            format!("\\[\\[{core}\\]\\]"),
            // Something glued to the marker, or a digit too many or too few.
            format!("x{core}"),
            format!("_{core}_"),
            format!("{core}em"),
            format!("{core}0"),
            format!("{core}{core}"),
            core[..core.len() - 1].to_owned() + ".",
            // Another tag, spelling or break, also of a marker this model was not given.
            core.to_lowercase(),
            core.replace('_', "\\_"),
            core.replace("TF_EMAIL_", "E-mail "),
            core.replace("TF_", "TF-"),
            core.replace("_0000", "_\n0000"),
            core.replace("0000b", "0000 b"),
            format!("TF_EMAIL_{}x{}", &digits[..12], &digits[13..]),
            format!("{}a", bare(FOREIGN)),
            // Too little is left to say whose data it was.
            "Adres to TF_EMAIL.".to_owned(),
            "Adres to TF_EMAIL_... i tyle".to_owned(),
            "Adres to TF_EMAIL_00, dziękuję.".to_owned(),
        ] {
            assert_eq!(answered(&text), None, "{text:?}");
            assert_eq!(
                answered(&format!("{PERSON}: {text} {PERSON}")),
                None,
                "{text:?}"
            );
        }
        for text in [
            "TF_TICKET, TF_DATA_DIR, TF_DATA, TF_ID_1, TF_VAR_region i TF_TOKEN_app",
            "TF_EMAIL_ADDRESS, MY_TF_EMAIL, tf_email i zmienne od TF_",
            "commit 4fc30a6584fc30a6584fc30a6584fc30a6584fc3, tf_job_507f1f77bcf86cd799439011",
            "Zwykły tekst [1], [x] i [[a]].",
        ] {
            assert_eq!(answered(text).as_deref(), Some(text));
        }
        // An answer may break off after any character of a marker.
        for marker in [EMAIL, core] {
            for end in 1..marker.len() {
                let text = format!("Adres: {}", &marker[..end]);
                let harmless = bare(&marker[..end]).len() <= "TF_".len();
                assert_eq!(
                    answered(&text),
                    harmless.then_some(text.clone()),
                    "{text:?}"
                );
            }
        }
    }

    /// Bielik 4.5B set both markers of its sentence in one pair of brackets, and the whole answer
    /// was refused.
    #[test]
    fn one_pair_of_brackets_is_a_marker_only_in_prose_for_a_person() {
        let said = |text: &str| {
            text.replace("{P}", &format!("[{}]", bare(PERSON)))
                .replace("{E}", &format!("[{}]", bare(EMAIL)))
        };
        for text in [
            "Wnioskodawczyni: {P}, adres e-mail do powiadomienia: {E}.",
            "{E}",
            "**{P}** („{P}”)\r\n- kontakt: {E};\n\n~~~\nkod\n~~~\n",
            "W sprawie C/483/2026 pisze {P} [F1].",
        ] {
            let whole = text.replace("{P}", PERSON).replace("{E}", EMAIL);
            let data = text
                .replace("{P}", "Søren Åström")
                .replace("{E}", "soren@example.invalid");
            assert_eq!(answered(&said(text)), Some(data), "{text:?}");
            assert_eq!(shown(&whole), answered(&said(text)).unwrap());
            // What goes to a tool, and a marker of another call.
            let issued = [PERSON.to_owned(), EMAIL.to_owned()];
            assert_eq!(exact_markers(&said(text), &issued, false), None);
            assert_eq!(
                exact_markers(&said(text), &[FOREIGN.to_owned()], true),
                None
            );
        }
        for text in [
            // Links, pictures and definitions, also elsewhere in the answer.
            "{P}(https://example.invalid)",
            "{P}[1]",
            "[1]{P}",
            "{P}[]",
            "[akta {P}](https://example.invalid)",
            "!{P}",
            "{P}: https://example.invalid",
            "Pisze {P} [1].\n\n[1]: https://example.invalid",
            // Lists, indexes, calls, tables and code.
            "[{P}, {E}]",
            "[\n{P}\n]",
            "{\"osoba\": {P}}",
            "osoba: {P}",
            "akta{P}",
            "akta[0]{P}",
            "wyslij({P}, 1)",
            "osoba = {P}",
            "| Osoba | {P} |",
            "a | b\n{P}",
            "    {P}",
            "\u{60}{P}\u{60}",
            "~~~\n{P}\n~~~",
            "<b>{P}</b>",
            "<osoby>\n{P}\n</osoby>",
            "<tool_call>{\"name\": \"x\", \"arguments\": {P}}</tool_call>",
            // A good place does not excuse another one.
            "Pisze {P}.\n\n| Osoba | {P} |",
            // Not one whole pair around one whole marker.
            "[{P}",
            "{P}]",
            "\\{P}",
            "{P} i TF_EMAIL_00",
        ] {
            assert_eq!(answered(&said(text)), None, "{text:?}");
        }
    }

    /// Bielik 4.5B copied an address in backticks, below a call of a tool that it made up, and the
    /// user read the mask.
    #[test]
    fn a_marker_alone_in_backticks_is_shown_in_prose() {
        for text in [
            "<tool_call> {\"agent_name\": \"general\", \"task\": {\"description\": \"Znajdź i \
             zapisz adres e-mail do powiadomienia\", \"sources\": [\"biuro-wniosek.txt\"]}}\
             </tool_call> \n\nOdpowiedź:\n\nAdres e-mail do powiadomienia: `{E}`",
            "`{E}`",
            "Z pliku `wniosek.txt`:\n- E-mail: `{E}`;\r\n- **Osoba:** `{P}` [F1]\n\n```\nkod\n```\n",
            "Proszę pisać na adres `{E}`, najlepiej rano.",
        ] {
            let model = text.replace("{P}", PERSON).replace("{E}", EMAIL);
            let expected = text
                .replace("{P}", "Søren Åström")
                .replace("{E}", "soren@example.invalid");
            assert_eq!(shown(&model), expected);
        }
        assert_eq!(shown(&format!("Osoba: `{FOREIGN}`")), "Osoba: `[ukryto]`");
        for text in [
            // More than the marker in the backticks, or not one plain pair of them.
            "`mail {P}`",
            "Osoba: `{P} `",
            "Osoba: ``{P}``",
            "Osoba: ```{P}```",
            "Osoba: `{P}",
            "Osoba: \\`{P}\\`",
            "Osoby: `{P}` i `{P}`.",
            // Commands, assignments, addresses and links.
            "echo `{P}`",
            "Get-Content `{P}`",
            "SELECT `{P}` FROM osoby",
            "Mail -s `{P}`.",
            "$ `{P}`",
            "OSOBA=`{P}`",
            "Adres: https://example.invalid/`{P}`",
            "[`{P}`](https://example.invalid)",
            "Wyslij(`{P}`, 1).",
            // Structures around the line, before it and in the same paragraph.
            "osoba: `{P}`",
            "| Osoba | `{P}` |",
            "a | b\nOsoba: `{P}`",
            "    Osoba: `{P}`",
            "a ` b\nOsoba: `{P}`",
            "~~~\nOsoba: `{P}`\n~~~",
            "{\nOsoba: `{P}`\n}",
            "\"\"\"\n\nOsoba: `{P}`\n\n\"\"\"",
            "<tool_call>\nOsoba: `{P}`\n</tool_call>",
            "<tool_call>{\"name\": \"x\", \"arguments\": {\"do\": \"`{P}`\"}}</tool_call>",
            "Osoba:\u{200b} `{P}`",
        ] {
            assert_eq!(
                shown(&text.replace("{P}", PERSON)),
                text.replace("{P}", MASK),
                "{text:?}"
            );
        }
    }

    #[test]
    fn references_with_slashes_do_not_hide_data_in_a_letter() {
        for letter in [
            "Opiekun: {P}. Wniosek nr C/483/2026, kwota 73,90 zł. E-mail: {E}.",
            "Szanowna Pani {P},\r\n\r\numowa nr UM-12/2026 (aneks KP.5521.12/2026) z dnia 20/11/2026\r\nopiewa na 1 250,00 zł [F2]. Pan(i) {P} odpowie na {E}.\r\n",
            "## Sprawa „DP/12/XI/2026”\n\n- **{P}**, termin 20/11/2026;\n- kontakt: {E}",
            // Syntax in one paragraph says nothing about the letter in another.
            "Strona: https://example.invalid/a\n\n{P} prowadzi sprawę 12/2026.",
        ] {
            let model = letter.replace("{P}", PERSON).replace("{E}", EMAIL);
            let expected = letter
                .replace("{P}", "Søren Åström")
                .replace("{E}", "soren@example.invalid");
            assert_eq!(shown(&model), expected);
        }
        assert_eq!(
            shown(&format!("{FOREIGN} i {PERSON}, sprawa C/483/2026.")),
            "[ukryto] i Søren Åström, sprawa C/483/2026."
        );
    }

    #[test]
    fn a_slash_outside_a_reference_keeps_data_hidden() {
        for text in [
            // Addresses and paths, also continued on the next line.
            "https://example.invalid/C/483/2026 {P}",
            "https:C/483/2026 {P}",
            "Adres: https:\nC/483/2026 {P}",
            "https://example.invalid\n{P} C/483/2026",
            "www.example.invalid C/483/2026 {P}",
            "example.invalid/2026 {P}",
            "10.0.0.1/24 {P}",
            "/12/2026 {P}",
            "12/2026/ {P}",
            "C:/2026 {P}",
            "akta/2026 {P}",
            "i/lub {P}",
            "C/483/2026/{P}",
            "{P}/483/2026",
            "C/483/2026?osoba={P}",
            // Links and definitions.
            "[akta C/483/2026](x) {P}",
            "[1]: C/483/2026 {P}",
            "[akta]:\nC/483/2026 {P}",
            // Code, calls and commands.
            "`12/2026` {P}",
            "```\n\n12/2026 {P}\n\n```",
            "~~~\n12/2026 {P}\n~~~",
            "    12/2026 {P}",
            "wyslij({P}, 12/2026)",
            "wyslij(osoba, 12/2026) {P}",
            "wyslij(\n\n{P}, 12/2026\n\n)",
            "\"\"\"\n{P} 12/2026\n\"\"\"",
            "/*\n\n{P} 12/2026\n\n*/",
            "mail -s {P} 12/2026",
            "mail 12/2026 \\\n{P} 12/2026",
            "A/12 & {P}",
            "x = 12/2026 {P}",
            // Markup and structured data.
            "<p>\n\n12/2026 {P}\n\n</p>",
            "&lt;C/483/2026 {P}",
            "{\n\n12/2026 {P}\n\n}",
            "\"osoba\": \"{P}\", 12/2026",
            "\"{P}\",12/2026",
            "[\n{P}, 12/2026\n]",
            "{P};C/483/2026;73",
            "{P}\tC/483/2026",
            "| {P} | C/483/2026 |",
            "a | b\n{P} C/483/2026",
            "sprawa: 12/2026 {P}",
            "- osoba: 12/2026 {P}\n  sprawa: 1",
            "---\nOsoba: {P} 12/2026\n---",
            "$$\n\n{P} 12/2026\n\n$$",
            // Characters that hide or reorder what is seen.
            "12/2026\u{200b} {P}",
            "\u{202e}12/2026 {P}",
            "12/2026\u{2028}{P}",
            "12/2026\u{7} {P}",
            "12/2026\r{P}",
        ] {
            assert_eq!(
                shown(&text.replace("{P}", PERSON)),
                text.replace("{P}", MASK),
                "{text:?}"
            );
        }
    }

    /// `{H}` stays hidden, `{S}` is shown: a structure must not hide the letter around it.
    #[test]
    fn structures_over_several_lines_keep_data_hidden() {
        for text in [
            // Objects and arrays, closed, cut off, and with brackets inside their strings.
            "{S}\n{\n  \"osoby\": [\n    \"{H}\",\n {H}\n  ],\n {H}\n}\n\n{S}, dziękuję.",
            "[\n{H}\n]\n{S}",
            "Dane: {\n\"a\": \"}\",\n{H},\n'b': ']'\n{H}\n}\n{S}",
            "{\n{H}\n\n{H}",
            "[[1,\n2],\n{H}",
            "] [\n{H}",
            "[\"{H}\", \"x\"]\n{S}",
            "\"osoba\": \"{H}\",\n{S}",
            // Code blocks, also in lists, nested, badly closed and indented.
            "```json\n{H}\n```\n{S}",
            "~~~\n{H}\n\n{H}\n~~~\n\n{S}",
            "- ```\n  {H}\n  ```\n- {S}",
            "1. ~~~\n   {H}\n~~~\n{H}",
            "````\n```\n{H}\n```\n````\n{S}",
            "```\n{H}\n~~~\n{H}\n```\n{H}",
            "~~~~\n{H}\n~~~\n{H}",
            "Kod: ```\n{H}\n```",
            "a `b\n{H}\nc` d\n\n{S}",
            " \t{H}\n{S}",
            "-     {H}\n- {S}",
            // Links and their definitions.
            "[tekst\n{H}\ndalej](https://example.invalid)\n{S}",
            "[a](https://example.invalid/(b)\n\"{H}\")\n\n{S}",
            "[a](\nadres\n{H})\n\n{S}",
            "[1]:\nadres\n\"{H}\"\n\n{S}",
            // Markup.
            "<pre>\n\n{H}\n\n</pre>\n{S}",
            "<osoba>\n{H}\n</osoba>\n{S}",
            "<b>{H}\n{H}\n</b> tekst\n{S}",
            "<osoby>\n\n{H}",
            "Kod <code> i\n{H}",
            "<div\ntitle='a'>\n{H}",
            "<!--\n{H}\n-->\n{H}",
            // What only looks like a structure.
            "Pani {S}\nTermin <data>,\npodpis {S}",
            "Lista [x], [ ], [[a]], przedział [0, 5) i {nazwa}\n{S}\nart. 5 ust. 2] {S}",
            "Użyj `kod` oraz `<div>` i `{`\n{S}",
            "[a](https://example.invalid) i <https://example.invalid><br>\n{S}",
        ] {
            for end in ["\n", "\r\n"] {
                let text = text.replace('\n', end);
                let model = text.replace("{H}", PERSON).replace("{S}", PERSON);
                let expected = text.replace("{H}", MASK).replace("{S}", "Søren Åström");
                assert_eq!(shown(&model), expected, "{text:?}");
            }
            let text = text.replace('\n', "\r").replace("{S}", "x");
            let model = text.replace("{H}", PERSON);
            assert_eq!(shown(&model), text.replace("{H}", MASK), "{text:?}");
        }
        let broken = PERSON.replace("_0000", "_\n0000");
        for end in ["\n", "\r\n", "\r"] {
            let model = broken.replace('\n', end);
            assert_eq!(shown(&model), model);
            let letter = "Szanowna Pani {P},\n\n- termin 20 maja;\n1. {P}.\n".replace('\n', end);
            assert_eq!(
                shown(&letter.replace("{P}", PERSON)),
                letter.replace("{P}", "Søren Åström")
            );
        }
    }

    #[test]
    fn an_intermediate_node_passes_on_only_the_marker_it_was_issued() {
        let relay = |text: &str, value: &str| {
            restore_visible(text, |key| {
                Ok((key == PERSON).then(|| Zeroizing::new(value.to_owned())))
            })
            .unwrap()
        };
        assert_eq!(relay(PERSON, PERSON), PERSON);
        assert_eq!(
            relay(&format!("{PERSON}, {FOREIGN}, x/{PERSON}"), PERSON),
            "[ukryto], [ukryto], x/[ukryto]"
        );
        for value in [FOREIGN, "[x]", &format!("{PERSON} {PERSON}")] {
            assert_eq!(relay(PERSON, value), MASK);
        }
    }
}
