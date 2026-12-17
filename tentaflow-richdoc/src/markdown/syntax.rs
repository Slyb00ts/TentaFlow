// =============================================================================
// File: markdown/syntax.rs - rules of the dialect's own inline syntax shared by
//       the parser and the serializer: tags, mentions, wiki-link targets and
//       span attributes. Tag and wiki-link rules match the N3 indexer
//       (`addons/notes/src/markup.rs`).
// Example: assert!(tag_body("work, x").is_some());
// =============================================================================

use crate::model::{Color, Size, WikiTarget};

/// Longest tag kept, in characters (same as `markup.rs`).
pub(crate) const MAX_TAG_CHARS: usize = 64;
/// Longest wiki-link target, in characters (same as `markup.rs`).
pub(crate) const MAX_TARGET_CHARS: usize = 256;
/// Longest mention, in characters.
pub(crate) const MAX_MENTION_CHARS: usize = 64;

pub(crate) fn is_tag_char(c: char) -> bool {
    c.is_alphanumeric() || matches!(c, '-' | '_' | '/')
}

/// A character before `#` / `@` that lets a tag or mention start there.
pub(crate) fn is_boundary(prev: Option<char>) -> bool {
    match prev {
        None => true,
        Some(c) => c.is_whitespace() || c == '(',
    }
}

/// Tag body (without `#`) at the start of `rest`: the run of tag characters
/// without trailing `/`, when it is a valid tag. Length in bytes of the
/// whole run (consumed even when the tag is invalid) is returned too.
pub(crate) fn tag_body(rest: &str) -> (usize, Option<&str>) {
    let run: usize = rest
        .chars()
        .take_while(|&c| is_tag_char(c))
        .map(char::len_utf8)
        .sum();
    let kept = rest[..run].trim_end_matches('/');
    let valid = !kept.is_empty()
        && kept.chars().count() <= MAX_TAG_CHARS
        && kept.chars().any(char::is_alphabetic);
    (run, valid.then_some(kept))
}

fn is_mention_char(c: char) -> bool {
    c.is_alphanumeric() || matches!(c, '-' | '_' | '.')
}

/// Mention name (without `@`) at the start of `rest`: starts with a letter,
/// may hold `-`, `_`, `.` inside but never ends with them.
pub(crate) fn mention_body(rest: &str) -> Option<&str> {
    if !rest.chars().next().is_some_and(char::is_alphabetic) {
        return None;
    }
    let run: usize = rest
        .chars()
        .take_while(|&c| is_mention_char(c))
        .map(char::len_utf8)
        .sum();
    let kept = rest[..run].trim_end_matches(['-', '_', '.']);
    (kept.chars().count() <= MAX_MENTION_CHARS).then_some(kept)
}

/// Inner text of `[[...]]`: `Title`, `Title#Heading`, `Title|label`,
/// `Title#Heading|label` (same split as `markup.rs::wiki_link`).
pub(crate) fn wiki_target(inner: &str) -> Option<WikiTarget> {
    let (target_part, label) = match inner.split_once('|') {
        Some((t, l)) => (t, Some(l.trim()).filter(|l| !l.is_empty())),
        None => (inner, None),
    };
    let (target, anchor) = match target_part.split_once('#') {
        Some((t, a)) => (t.trim(), Some(a.trim()).filter(|a| !a.is_empty())),
        None => (target_part.trim(), None),
    };
    if target.is_empty() || target.chars().count() > MAX_TARGET_CHARS {
        return None;
    }
    Some(WikiTarget {
        target: target.to_string(),
        anchor: anchor.map(str::to_string),
        label: label.map(str::to_string),
    })
}

/// Text written for a wiki target inside `[[` `]]`.
pub(crate) fn wiki_inner(w: &WikiTarget) -> String {
    let mut out = w.target.clone();
    if let Some(anchor) = &w.anchor {
        out.push('#');
        out.push_str(anchor);
    }
    if let Some(label) = &w.label {
        out.push('|');
        out.push_str(label);
    }
    out
}

/// A wiki target the serializer can write so that it reads back the same:
/// no bracket pairs, no line break, separators only where they belong.
pub(crate) fn wiki_target_writable(w: &WikiTarget) -> bool {
    let inner = wiki_inner(w);
    let chars: Vec<char> = inner.chars().collect();
    // Characters the CommonMark pass could pair with delimiters outside.
    let inert = chars.iter().enumerate().all(|(i, &c)| match c {
        '*' | '`' | '\\' | '<' | '&' | '[' | ']' | '~' => false,
        '_' => {
            let alnum = |j: Option<usize>| {
                j.and_then(|j| chars.get(j))
                    .is_some_and(|c| c.is_alphanumeric())
            };
            alnum(i.checked_sub(1)) && alnum(Some(i + 1))
        }
        _ => true,
    });
    inert
        && !inner.contains("==")
        && !inner.contains("]]")
        && !inner.contains("[[")
        && !inner.contains('\n')
        && !inner.ends_with(']')
        && wiki_target(&inner).as_ref() == Some(w)
}

/// Attributes of a `[text]{...}` span. `size=m` is accepted and means no
/// size mark. `None` when the text is not a valid attribute list.
pub(crate) fn span_attrs(text: &str) -> Option<(Option<Size>, Option<Color>)> {
    let mut size: Option<Option<Size>> = None;
    let mut color: Option<Color> = None;
    if text.is_empty() {
        return None;
    }
    for part in text.split(' ') {
        let (key, value) = part.split_once('=')?;
        match key {
            "size" if size.is_none() => {
                size = Some(if value == "m" {
                    None
                } else {
                    Some(Size::from_name(value)?)
                });
            }
            "color" if color.is_none() => color = Some(Color::from_name(value)?),
            _ => return None,
        }
    }
    Some((size.flatten(), color))
}

/// Attribute text of a span in canonical order.
pub(crate) fn span_text(size: Option<Size>, color: Option<Color>) -> String {
    let mut parts = Vec::with_capacity(2);
    if let Some(s) = size {
        parts.push(format!("size={}", s.as_str()));
    }
    if let Some(c) = color {
        parts.push(format!("color={}", c.as_str()));
    }
    parts.join(" ")
}

/// `width=N` of an image attribute block.
pub(crate) fn width_attr(text: &str) -> Option<u32> {
    let digits = text.strip_prefix("width=")?;
    if digits.is_empty() || digits.len() > 6 || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    if digits.starts_with('0') {
        return None;
    }
    digits.parse().ok()
}
