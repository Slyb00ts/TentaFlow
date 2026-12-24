// =============================================================================
// File: tentaflow-view/src/outcome/failure.rs
// Purpose: What a program says when it fails: what went wrong, in which line of
//          whose code, and the way there.
// =============================================================================

use super::{lines_of, Line};
use crate::node::Str;

#[derive(Debug, PartialEq)]
pub struct Frame {
    pub file: Str,
    pub line: Str,
    /// The function it is in.
    pub within: Str,
    pub code: Str,
    /// Not a library: somebody here wrote it.
    pub own: bool,
}

pub struct Failure {
    pub name: Str,
    pub says: Str,
    pub frames: Vec<Frame>,
    pub lines: Vec<Line>,
}

/// The end of the way to a file, as it is called in a program.
fn short(file: &str) -> (Str, bool) {
    let file = file.replace('\\', "/");
    if let Some((_, own)) = file.rsplit_once("site-packages/") {
        return (own.into(), false);
    }
    if let Some((_, own)) = file.split_once("/lib/python").filter(|_| !file.contains("/home/")) {
        return (own.split_once('/').map_or(own, |own| own.1).into(), false);
    }
    let parts: Vec<&str> = file.split('/').filter(|own| !own.is_empty()).collect();
    let from = parts.len().saturating_sub(2);
    (parts[from..].join("/").into(), !file.starts_with("<frozen"))
}

/// `NameError: name 'x' is not defined`, `qiskit.exceptions.QiskitError: …`
fn headline(line: &str) -> Option<(&str, &str)> {
    let (name, says) = line.split_once(':').map_or((line.trim_end(), ""), |(name, says)| (name, says.trim()));
    let last = name.rsplit('.').next().unwrap_or(name);
    let is_name = last.starts_with(|own: char| own.is_ascii_uppercase()) && name.chars().all(|own| own.is_alphanumeric() || matches!(own, '_' | '.'));
    is_name.then_some((name, says))
}

impl Failure {
    pub fn read(says: &str) -> Failure {
        let lines = lines_of(says);
        let words: Vec<&str> = lines.iter().map(Line::says).collect();
        let mut frames: Vec<Frame> = Vec::new();
        for (at, line) in words.iter().enumerate() {
            let line = line.trim();
            // File "x.py", line 3, in main        File x.py:3, in main()        Cell In[3], line 2
            let Some(found) = place(line) else { continue };
            let (file, own) = short(found.0);
            let next = words.get(at + 1).map_or("", |own| own.trim());
            // Another kind of notebook writes a few lines around it and points at one.
            let code = match words[at + 1..].iter().take(12).take_while(|own| place(own.trim()).is_none()).find_map(|own| own.trim_start().strip_prefix("---->").or_else(|| own.trim_start().strip_prefix("--->")).or_else(|| own.trim_start().strip_prefix("-->"))) {
                Some(own) => own.trim_start().trim_start_matches(|own: char| own.is_ascii_digit()).trim(),
                None if place(next).is_some() || headline(next).is_some_and(|own| !own.1.is_empty() && !words[at + 1].starts_with(' ')) => "",
                None => next,
            };
            frames.push(Frame { file, line: found.1.into(), within: found.2.trim_end_matches("()").into(), code: code.into(), own });
        }
        let last = words.iter().rposition(|own| !own.starts_with(' ') && headline(own).is_some());
        let (name, message) = match last {
            Some(at) => {
                let (name, says) = headline(words[at]).expect("was found");
                let more = words[at + 1..].iter().take_while(|own| !own.trim().is_empty()).fold(says.to_owned(), |all, own| if all.is_empty() { own.trim().to_owned() } else { all + "\n" + own.trim_end() });
                (name.rsplit('.').next().unwrap_or(name).to_owned(), more)
            }
            None => (String::new(), words.iter().rev().find(|own| !own.trim().is_empty()).map_or(String::new(), |own| own.trim().to_owned())),
        };
        Failure { name: name.into(), says: message.into(), frames, lines }
    }

    /// Where a person can do something about it: the last place in their own code.
    pub fn fault(&self) -> Option<&Frame> {
        self.frames.iter().rev().find(|own| own.own).or(self.frames.last())
    }
}

/// The file, the line and the function.
fn place(line: &str) -> Option<(&str, &str, &str)> {
    let digits = |own: &str| own.find(|own: char| !own.is_ascii_digit()).unwrap_or(own.len());
    if let Some(rest) = line.strip_prefix("Cell ") {
        let (cell, rest) = rest.split_once(", line ")?;
        return Some((cell, &rest[..digits(rest)], rest[digits(rest)..].trim_start_matches(", in ").trim_end_matches(':').trim()));
    }
    let rest = line.strip_prefix("File ")?;
    if let Some(rest) = rest.strip_prefix('"') {
        let (file, rest) = rest.split_once('"')?;
        let rest = rest.strip_prefix(", line ")?;
        let end = digits(rest);
        return (end > 0).then(|| (file, &rest[..end], rest[end..].strip_prefix(", in ").unwrap_or("").trim()));
    }
    let (file, rest) = rest.rsplit_once(':').filter(|own| own.1.starts_with(|own: char| own.is_ascii_digit()))?;
    let end = digits(rest);
    Some((file, &rest[..end], rest[end..].strip_prefix(", in ").map_or("", |own| own.split('(').next().unwrap_or(own)).trim()))
}
