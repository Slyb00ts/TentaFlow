// =============================================================================
// File: tentaflow-view/src/code.rs
// Purpose: Colours of code: which part of a line is a word of the language, a
//          text, a number, a remark. It does not check anything and knows only
//          what most languages have in common.
// =============================================================================

use crate::node::{boxed, text, Node};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Look {
    Plain,
    /// A word that belongs to the language.
    Word,
    Text,
    Number,
    Remark,
    /// A key of JSON, a name of a setting, a tag.
    Name,
}

impl Look {
    pub(crate) fn class(self) -> &'static str {
        match self {
            Look::Plain => "",
            Look::Word => "is-word",
            Look::Text => "is-text",
            Look::Number => "is-number",
            Look::Remark => "is-remark",
            Look::Name => "is-name",
        }
    }
}

/// What a line begins in, when something begun above goes on in it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Inside {
    #[default]
    Nothing,
    Remark,
    /// A text that ends with this.
    Text(&'static str),
}

/// How remarks begin and which words belong to the language.
pub struct Tongue {
    pub remarks: &'static [&'static str],
    /// `/* */` in the languages that have it.
    pub long: Option<(&'static str, &'static str)>,
    /// Texts that go over many lines.
    texts: &'static [&'static str],
    /// Big and small letters are the same.
    loose: bool,
    /// What stands before `:` or `=` is a name.
    names: bool,
    words: &'static str,
    /// Letters of one step in.
    pub step: usize,
    way: Way,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Way {
    Code,
    /// Tags.
    Page,
    /// Markdown.
    Prose,
}

const SQL: &str = "select from where and or not in is null as on join left right inner outer full cross group by order having limit offset insert into values update set delete create table view index drop alter add column primary key foreign references unique distinct union all case when then else end with over partition between like ilike exists asc desc cast interval date timestamp true false returning";
const PYTHON: &str = "def class return if elif else for while in not and or is none true false import from as with try except finally raise lambda yield async await pass break continue global nonlocal assert del match case self";
const CURLY: &str = "fn let mut const pub struct enum impl trait use mod match if else for while loop return break continue self super crate where move ref dyn async await static type in as unsafe true false none some ok err function var class extends new this import export from default try catch finally throw typeof instanceof null undefined void int float double bool string char public private protected interface package switch case do final override func go defer chan map range nil";
const SHELL: &str = "if then else elif fi for while do done case esac function in return exit export local set unset echo cd sudo source true false";
const GHERKIN: &str = "feature background scenario outline examples rule given when then and but funkcja założenia scenariusz szablon przykłady zakładając jeżeli jeśli gdy kiedy wtedy oraz ale";
const CSS: &str = "@media @import @font-face @keyframes @supports @container @layer important from to";

const LONG: Option<(&str, &str)> = Some(("/*", "*/"));

pub fn tongue(language: &str) -> Tongue {
    let code = Tongue { remarks: &["//"], long: LONG, texts: &["`"], loose: false, names: false, words: CURLY, step: 4, way: Way::Code };
    match language.to_lowercase().as_str() {
        "sql" | "psql" | "postgresql" | "trino" => Tongue { remarks: &["--"], texts: &[], loose: true, words: SQL, ..code },
        "python" | "py" => Tongue { remarks: &["#"], long: None, texts: &["\"\"\"", "'''"], words: PYTHON, ..code },
        "bash" | "sh" | "shell" | "zsh" | "console" => Tongue { remarks: &["#"], long: None, texts: &[], words: SHELL, step: 2, ..code },
        "json" | "jsonc" => Tongue { long: None, texts: &[], names: true, words: "true false null", step: 2, ..code },
        "yaml" | "yml" => Tongue { remarks: &["#"], long: None, texts: &[], names: true, words: "true false null yes no on off", step: 2, ..code },
        "toml" | "ini" => Tongue { remarks: &["#"], long: None, texts: &["\"\"\""], names: true, words: "true false null yes no on off", step: 2, ..code },
        "css" | "scss" => Tongue { remarks: &[], texts: &[], names: true, words: CSS, step: 2, ..code },
        "gherkin" | "feature" => Tongue { remarks: &["#"], long: None, texts: &["\"\"\""], loose: true, words: GHERKIN, step: 2, ..code },
        "html" | "xml" | "svg" => Tongue { remarks: &[], long: Some(("<!--", "-->")), texts: &[], words: "", step: 2, way: Way::Page, ..code },
        "markdown" | "md" => Tongue { remarks: &[], long: Some(("<!--", "-->")), texts: &["```"], words: "", step: 2, way: Way::Prose, ..code },
        "javascript" | "js" | "typescript" | "ts" => Tongue { step: 2, ..code },
        "rust" | "rs" => Tongue { texts: &[], ..code },
        "text" | "txt" | "log" | "plain" | "" => Tongue { remarks: &[], long: None, texts: &[], words: "", ..code },
        _ => code,
    }
}

type Parts<'a> = Vec<(Look, &'a str)>;

/// Cuts the code into parts of one look; together they are the whole text.
pub fn parts<'a>(language: &str, code: &'a str) -> Parts<'a> {
    let tongue = tongue(language);
    let mut inside = Inside::Nothing;
    let mut all: Vec<(Look, usize, usize)> = Vec::new();
    let mut at = 0;
    for own in code.split_inclusive('\n') {
        let bare = own.strip_suffix('\n').unwrap_or(own);
        let (parts, next) = line(&tongue, inside, bare);
        inside = next;
        let gap = (own.len() > bare.len()).then_some((if inside == Inside::Nothing { Look::Plain } else { parts.last().map_or(Look::Plain, |last| last.0) }, "\n"));
        for (look, part) in parts.into_iter().chain(gap) {
            match all.last_mut() {
                Some(last) if last.0 == look => last.2 += part.len(),
                _ => all.push((look, at, at + part.len())),
            }
            at += part.len();
        }
    }
    all.into_iter().map(|(look, from, to)| (look, &code[from..to])).collect()
}

/// The same for one line; says what the next one begins in.
pub fn line<'a>(tongue: &Tongue, inside: Inside, code: &'a str) -> (Parts<'a>, Inside) {
    let mut all: Vec<(Look, usize, usize)> = Vec::new();
    let mut add = |look: Look, from: usize, to: usize| match all.last_mut() {
        _ if from == to => {}
        Some(last) if last.0 == look => last.2 = to,
        _ => all.push((look, from, to)),
    };
    let mut inside = inside;
    let mut at = 0;
    while at < code.len() || inside != Inside::Nothing {
        let rest = &code[at..];
        let (look, close) = match inside {
            Inside::Nothing => {
                let (look, long, next) = piece(tongue, code, at);
                add(look, at, at + long);
                at += long;
                inside = next;
                continue;
            }
            Inside::Remark => (Look::Remark, tongue.long.map_or("", |(_, close)| close)),
            Inside::Text(close) => (Look::Text, close),
        };
        let end = if tongue.way == Way::Prose && close == "```" { (at == 0 && rest.trim() == close).then_some(rest.len()) } else { closing(rest, close) };
        let Some(end) = end else {
            add(look, at, code.len());
            break;
        };
        add(look, at, at + end);
        at += end;
        inside = Inside::Nothing;
    }
    (all.into_iter().map(|(look, from, to)| (look, &code[from..to])).collect(), inside)
}

/// Where a text or a remark ends, that is already begun.
fn closing(rest: &str, close: &str) -> Option<usize> {
    let mut at = 0;
    while let Some(letter) = rest[at..].chars().next() {
        if rest[at..].starts_with(close) {
            return Some(at + close.len());
        }
        at += letter.len_utf8();
        if letter == '\\' && close.len() == 1 {
            at += rest[at..].chars().next().map_or(0, char::len_utf8);
        }
    }
    None
}

/// The next part of one look: how it looks, how long it is, and what it leaves open.
fn piece(tongue: &Tongue, code: &str, at: usize) -> (Look, usize, Inside) {
    let rest = &code[at..];
    let letter = rest.chars().next().unwrap_or(' ');
    let done = |look: Look, long: usize| (look, long, Inside::Nothing);
    if let Some((open, _)) = tongue.long.filter(|(open, _)| rest.starts_with(open)) {
        return (Look::Remark, open.len(), Inside::Remark);
    }
    match tongue.way {
        Way::Prose => return prose(code, at),
        Way::Page => return page(code, at),
        Way::Code => {}
    }
    if tongue.words.is_empty() {
        return done(Look::Plain, rest.len());
    }
    let begins = at == 0 || code[..at].ends_with(|before: char| before.is_whitespace() || "([{,;=".contains(before));
    if tongue.remarks.iter().any(|mark| rest.starts_with(mark)) && (begins || letter != '#') {
        return done(Look::Remark, rest.len());
    }
    if let Some(open) = tongue.texts.iter().find(|open| rest.starts_with(**open)) {
        return (Look::Text, open.len(), Inside::Text(open));
    }
    if letter == '"' || letter == '`' || (letter == '\'' && begins) {
        // One that is not closed ends with the line, so a mistake does not colour
        // everything after it.
        let end = closing(&rest[1..], &rest[..1]).map_or(rest.len(), |end| end + 1);
        return done(if tongue.names && rest[end..].trim_start().starts_with(':') { Look::Name } else { Look::Text }, end);
    }
    if letter.is_ascii_digit() {
        return done(Look::Number, rest.find(|next: char| !(next.is_ascii_alphanumeric() || next == '.' || next == '_')).unwrap_or(rest.len()));
    }
    if tongue.names && letter == '[' && code[..at].trim().is_empty() && !tongue.texts.is_empty() {
        return done(Look::Word, rest.find('#').unwrap_or(rest.len()));
    }
    if letter.is_alphabetic() || matches!(letter, '_' | '@') {
        let end = rest[1..].find(|next: char| !(next.is_alphanumeric() || next == '_' || (tongue.names && next == '-'))).map_or(rest.len(), |end| end + 1);
        // The first letter may be longer than one byte.
        let end = (letter.len_utf8()..=rest.len()).find(|own| *own >= end && rest.is_char_boundary(*own)).unwrap_or(rest.len());
        let word = &rest[..end];
        let known = if tongue.loose { tongue.words.split(' ').any(|own| own.to_lowercase() == word.to_lowercase()) } else { tongue.words.split(' ').any(|own| own == word) || matches!(word, "None" | "True" | "False" | "Some" | "Ok" | "Err" | "Self") };
        let is_name = tongue.names && rest[end..].trim_start_matches(' ').starts_with([':', '=']);
        return done(if is_name { Look::Name } else if known { Look::Word } else { Look::Plain }, end);
    }
    done(Look::Plain, letter.len_utf8())
}

fn prose(code: &str, at: usize) -> (Look, usize, Inside) {
    let rest = &code[at..];
    if at == 0 {
        let begins = rest.trim_start();
        if begins.starts_with("```") {
            return (Look::Text, rest.len(), Inside::Text("```"));
        }
        if begins.starts_with('#') {
            return (Look::Word, rest.len(), Inside::Nothing);
        }
        if begins.starts_with('>') {
            return (Look::Remark, rest.len(), Inside::Nothing);
        }
        let gap = rest.len() - begins.len();
        if begins.starts_with(['-', '*', '+']) && begins[1..].starts_with(' ') {
            return (Look::Name, gap + 1, Inside::Nothing);
        }
    }
    let end = rest.char_indices().skip(1).find(|(_, next)| matches!(next, '`' | '[' | '<')).map_or(rest.len(), |(end, _)| end);
    match rest.chars().next() {
        Some('`') => rest[1..].find('`').map_or((Look::Plain, end, Inside::Nothing), |close| (Look::Text, close + 2, Inside::Nothing)),
        Some('[') => match rest.find("](").and_then(|close| Some(close + rest[close..].find(')')? + 1)) {
            Some(close) => (Look::Name, close, Inside::Nothing),
            None => (Look::Plain, end, Inside::Nothing),
        },
        _ => (Look::Plain, end, Inside::Nothing),
    }
}

fn page(code: &str, at: usize) -> (Look, usize, Inside) {
    let rest = &code[at..];
    let in_tag = code[..at].rfind('<').is_some_and(|open| code[open..at].rfind('>').is_none());
    let letter = rest.chars().next().unwrap_or(' ');
    let done = |look: Look, long: usize| (look, long, Inside::Nothing);
    if letter == '<' {
        let long = rest[1..].find(|next: char| !(next.is_alphanumeric() || "/!?-:_".contains(next))).map_or(rest.len(), |end| end + 1);
        return done(Look::Word, long);
    }
    if !in_tag {
        return done(Look::Plain, rest.find('<').unwrap_or(rest.len()));
    }
    if letter == '"' || letter == '\'' {
        return done(Look::Text, closing(&rest[1..], &rest[..1]).map_or(rest.len(), |end| end + 1));
    }
    if letter == '>' || rest.starts_with("/>") {
        return done(Look::Word, if letter == '>' { 1 } else { 2 });
    }
    if letter.is_alphabetic() {
        return done(Look::Name, rest.find(|next: char| !(next.is_alphanumeric() || "-:_@.".contains(next))).unwrap_or(rest.len()));
    }
    done(Look::Plain, letter.len_utf8())
}

/// Bytes of so many letters.
pub(crate) fn bytes(line: &str, letters: usize) -> usize {
    if line.is_ascii() { letters.min(line.len()) } else { line.char_indices().nth(letters).map_or(line.len(), |(at, _)| at) }
}

pub(crate) fn letters(line: &str) -> usize {
    if line.is_ascii() { line.len() } else { line.chars().count() }
}

/// A line in its colours, with what lies over them: from which letter to which, and
/// how it looks.
pub(crate) fn lit<M: 'static>(parts: Parts, over: &[(usize, usize, &'static str)]) -> Vec<Node<M>> {
    let mut nodes = Vec::new();
    let mut at = 0;
    for (look, part) in parts {
        let long = letters(part);
        let mut cuts: Vec<usize> = over.iter().flat_map(|(a, b, _)| [*a, *b]).filter(|cut| (at + 1..at + long).contains(cut)).collect();
        cuts.extend([at, at + long]);
        cuts.sort_unstable();
        cuts.dedup();
        for pair in cuts.windows(2) {
            let (from, to) = (pair[0], pair[1]);
            let mut class = look.class().to_owned();
            for (_, _, own) in over.iter().filter(|(a, b, _)| *a <= from && to <= *b) {
                class.push_str(if class.is_empty() { "" } else { " " });
                class.push_str(own);
            }
            nodes.push(text(class, &part[bytes(part, from - at)..bytes(part, to - at)]));
        }
        at += long;
    }
    nodes
}

/// The code in its colours, in a box that scrolls sideways.
pub fn block<M: 'static>(language: &str, code: &str) -> Node<M> {
    boxed("tv-code").attr("tabindex", "0").all(parts(language, code).into_iter().map(|(look, piece)| text(look.class(), piece)))
}
