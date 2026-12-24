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

/// How remarks begin and which words belong to the language.
struct Tongue {
    remarks: &'static [&'static str],
    /// `/* */` in the languages that have it.
    long: bool,
    /// Big and small letters are the same.
    loose: bool,
    words: &'static str,
}

const SQL: &str = "select from where and or not in is null as on join left right inner outer full cross group by order having limit offset insert into values update set delete create table view index drop alter add column primary key foreign references unique distinct union all case when then else end with over partition between like ilike exists asc desc cast interval date timestamp true false returning";
const PYTHON: &str = "def class return if elif else for while in not and or is none true false import from as with try except finally raise lambda yield async await pass break continue global nonlocal assert del match case self";
const CURLY: &str = "fn let mut const pub struct enum impl trait use mod match if else for while loop return break continue self super crate where move ref dyn async await static type in as unsafe true false none some ok err function var class extends new this import export from default try catch finally throw typeof instanceof null undefined void int float double bool string char public private protected interface package switch case do final override func go defer chan map range nil";
const SHELL: &str = "if then else elif fi for while do done case esac function in return exit export local set unset echo cd sudo source true false";

fn tongue(language: &str) -> Tongue {
    match language.to_lowercase().as_str() {
        "sql" | "psql" | "postgresql" | "trino" => Tongue { remarks: &["--"], long: true, loose: true, words: SQL },
        "python" | "py" => Tongue { remarks: &["#"], long: false, loose: false, words: PYTHON },
        "bash" | "sh" | "shell" | "zsh" | "console" => Tongue { remarks: &["#"], long: false, loose: false, words: SHELL },
        "json" | "jsonc" => Tongue { remarks: &["//"], long: false, loose: false, words: "true false null" },
        "yaml" | "yml" | "toml" | "ini" => Tongue { remarks: &["#"], long: false, loose: false, words: "true false null yes no on off" },
        "text" | "txt" | "log" | "" => Tongue { remarks: &[], long: false, loose: false, words: "" },
        _ => Tongue { remarks: &["//"], long: true, loose: false, words: CURLY },
    }
}

/// Cuts the code into parts of one look; together they are the whole text.
pub fn parts<'a>(language: &str, code: &'a str) -> Vec<(Look, &'a str)> {
    let tongue = tongue(language);
    if tongue.words.is_empty() && tongue.remarks.is_empty() {
        return if code.is_empty() { Vec::new() } else { vec![(Look::Plain, code)] };
    }
    let mut all: Vec<(Look, usize, usize)> = Vec::new();
    let mut add = |look: Look, from: usize, to: usize| match all.last_mut() {
        Some(last) if last.0 == look => last.2 = to,
        _ => all.push((look, from, to)),
    };
    let names = matches!(language, "json" | "jsonc" | "yaml" | "yml" | "toml" | "ini");
    let mut at = 0;
    while let Some(letter) = code[at..].chars().next() {
        let rest = &code[at..];
        let begins = at == 0 || code[..at].ends_with(|before: char| before.is_whitespace() || "([{,;=".contains(before));
        let look_and_end = if tongue.remarks.iter().any(|mark| rest.starts_with(mark)) && (begins || letter != '#') {
            (Look::Remark, rest.find('\n').unwrap_or(rest.len()))
        } else if tongue.long && rest.starts_with("/*") {
            (Look::Remark, rest.find("*/").map_or(rest.len(), |end| end + 2))
        } else if letter == '"' || letter == '`' || (letter == '\'' && begins) {
            let end = closing(rest, letter);
            let is_name = names && rest[end..].trim_start().starts_with(':');
            (if is_name { Look::Name } else { Look::Text }, end)
        } else if letter.is_ascii_digit() {
            (Look::Number, rest.find(|next: char| !(next.is_ascii_alphanumeric() || next == '.' || next == '_')).unwrap_or(rest.len()))
        } else if letter.is_alphabetic() || letter == '_' {
            let end = rest.find(|next: char| !(next.is_alphanumeric() || next == '_' || (names && next == '-'))).unwrap_or(rest.len());
            let word = &rest[..end];
            let known = if tongue.loose { tongue.words.split(' ').any(|own| own.eq_ignore_ascii_case(word)) } else { tongue.words.split(' ').any(|own| own == word) || matches!(word, "None" | "True" | "False" | "Some" | "Ok" | "Err" | "Self") };
            let is_name = names && rest[end..].trim_start_matches(' ').starts_with([':', '=']);
            (if is_name { Look::Name } else if known { Look::Word } else { Look::Plain }, end)
        } else {
            (Look::Plain, letter.len_utf8())
        };
        let (look, end) = look_and_end;
        add(look, at, at + end);
        at += end;
    }
    all.into_iter().map(|(look, from, to)| (look, &code[from..to])).collect()
}

/// Where the text that begins with `mark` ends. A text in one line that is not
/// closed ends with the line, so a mistake does not colour everything after it.
fn closing(rest: &str, mark: char) -> usize {
    let mut skips = false;
    for (at, letter) in rest.char_indices().skip(1) {
        match letter {
            _ if skips => skips = false,
            '\\' => skips = true,
            '\n' if mark != '`' => return at,
            letter if letter == mark => return at + mark.len_utf8(),
            _ => {}
        }
    }
    rest.len()
}

/// The code in its colours, in a box that scrolls sideways.
pub fn block<M: 'static>(language: &str, code: &str) -> Node<M> {
    boxed("tv-code").attr("tabindex", "0").all(parts(language, code).into_iter().map(|(look, piece)| text(look.class(), piece)))
}
