// =============================================================================
// File: tentaflow-console/src/chat/tools.rs
// Purpose: Calls of tools a model wrote as plain text at the beginning of its
//          answer. They are told apart from the answer under them, and never
//          taken for something that was done.
// =============================================================================

use serde_json::Value;

const OPENS: &str = "<tool_call>";
const CLOSES: &str = "</tool_call>";

/// An answer and what stands before it: `notation` and `rest` together are always
/// the text as it came.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Split<'a> {
    pub calls: usize,
    pub notation: &'a str,
    pub rest: &'a str,
}

/// The empty lines before a call, and at most three spaces: a line set in farther
/// is an example of code.
fn line_start(text: &str) -> Option<usize> {
    let mut at = 0;
    loop {
        let rest = &text[at..];
        let blank = rest.len() - rest.trim_start_matches([' ', '\t']).len();
        let after = &rest[blank..];
        let end = after.strip_prefix("\r\n").map(|_| 2).or(after.strip_prefix('\n').map(|_| 1));
        match end {
            Some(end) => at += blank + end,
            None => return (after.starts_with(OPENS) && blank <= 3 && !rest[..blank].contains('\t')).then_some(at + blank),
        }
    }
}

/// How long the call at the beginning of the text is, with the spaces after it.
fn call(text: &str) -> Option<usize> {
    let inside = text.strip_prefix(OPENS)?;
    let end = inside.find(CLOSES)?;
    let is_call = matches!(serde_json::from_str::<Value>(&inside[..end]), Ok(Value::Object(call)) if !call.is_empty());
    let after = OPENS.len() + end + CLOSES.len();
    let blank = text[after..].len() - text[after..].trim_start_matches([' ', '\t']).len();
    is_call.then_some(after + blank)
}

/// Splits an answer after its first lines that hold nothing but whole calls. A
/// sentence, a quotation, a call that is cut or cannot be read, one farther down:
/// all of that is the answer. While the text is still `writing`, its last line
/// may go on, so it counts only once it has ended.
pub fn split(text: &str, writing: bool) -> Split<'_> {
    let (mut end, mut calls) = (0, 0);
    while let Some(start) = line_start(&text[end..]) {
        let (mut at, mut found) = (end + start, 0);
        while let Some(long) = call(&text[at..]) {
            (at, found) = (at + long, found + 1);
        }
        let rest = &text[at..];
        let line = rest.strip_prefix("\r\n").map(|_| 2).or(rest.strip_prefix('\n').map(|_| 1)).or(rest.is_empty().then_some(0));
        match line {
            Some(line) if found > 0 && !(writing && line == 0) => (end, calls) = (at + line, calls + found),
            _ => break,
        }
        if end == text.len() {
            break;
        }
    }
    Split { calls, notation: &text[..end], rest: &text[end..] }
}
