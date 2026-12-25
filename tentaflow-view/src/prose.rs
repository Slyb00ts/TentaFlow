// =============================================================================
// File: tentaflow-view/src/prose.rs
// Purpose: Text with structure, the way a model writes it (Markdown):
//          paragraphs, headings, lists, tables, code, links. `read` understands
//          it once, `Prose` shows it. Nothing in it is ever taken for HTML.
// =============================================================================

use std::collections::HashMap;
use std::rc::Rc;

use crate::code;
use crate::locale::Locale;
use crate::node::{boxed, icon, text, Kind, Look, Node, On, Str};
use crate::parts::{Button, Weight};

/// A piece of a line in one look.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Run {
    pub text: Str,
    pub strong: bool,
    pub soft: bool,
    pub gone: bool,
    /// Marked with a pen.
    pub lit: bool,
    pub under: bool,
    pub code: bool,
    pub link: Option<Str>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Block {
    Words(Vec<Run>),
    Head(u8, Vec<Run>),
    Code { language: Str, text: Str },
    /// `first` is the number a counted list begins with.
    List { first: Option<u32>, items: Vec<Item> },
    Table { head: Vec<Vec<Run>>, ends: Vec<bool>, rows: Vec<Vec<Vec<Run>>> },
    Quote(Vec<Block>),
    Rule,
    /// What a model thinks before it says something.
    Thought(Str),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Item {
    /// A task, done or not.
    pub done: Option<bool>,
    pub blocks: Vec<Block>,
}

/// `writes`: more is coming, so what is not closed yet is shown as if it were,
/// and marks of a table that has only begun are not shown at all.
pub fn read(source: &str, writes: bool) -> Vec<Block> {
    let mut own = Reading::<()>::default();
    own.on(source, writes);
    own.blocks
}

/// A text that is read while it is written: what cannot change any more is
/// neither read nor drawn again.
#[derive(Clone, Debug)]
pub struct Reading<M> {
    pub blocks: Vec<Block>,
    looks: Vec<Look<M>>,
    /// So many blocks are over, and the next one begins here.
    over: usize,
    from: usize,
}

impl<M> Default for Reading<M> {
    fn default() -> Self {
        Reading { blocks: Vec::new(), looks: Vec::new(), over: 0, from: 0 }
    }
}

impl<M> Reading<M> {
    /// Whether what is over stands in the other text too, so that `on` may go on
    /// with that one.
    pub fn fits(&self, source: &str, other: &str) -> bool {
        other.as_bytes().starts_with(&source.as_bytes()[..self.from])
    }

    /// Reads on. The text is the one from before, with more at its end.
    pub fn on(&mut self, source: &str, writes: bool) {
        // A thought may turn out to begin or to end long before the end.
        if [false, true].into_iter().any(|ends| think_mark(source, self.from, ends).is_some()) {
            (self.over, self.from) = (0, 0);
        }
        self.blocks.truncate(self.over);
        let parts = told_apart(&source[self.from..], writes);
        let last = parts.len().wrapping_sub(1);
        for (nth, (thought, part)) in parts.into_iter().enumerate() {
            if thought {
                self.blocks.push(Block::Thought(part.trim().into()));
                continue;
            }
            let lines: Vec<&str> = part.lines().collect();
            let mut at = 0;
            while let Some((begins, block, next)) = next_block(&lines, at, writes && nth == last) {
                // More letters may still make another line of the last one. What
                // stands before a whole line is over.
                if begins + 1 < lines.len() {
                    self.over = self.blocks.len();
                    self.from = lines[begins].as_ptr() as usize - source.as_ptr() as usize;
                }
                self.blocks.push(block);
                at = next;
            }
        }
        let begun = |block: &Block| matches!(block, Block::Words(runs) if runs.first().is_some_and(|run| run.text.starts_with('|')));
        if writes {
            self.blocks.pop_if(|block| begun(block));
        }
        self.looks.truncate(self.over);
        self.looks.resize_with(self.blocks.len(), Look::default);
    }
}

/// The first `<think>` or `<thinking>`, or its end, from `from` on.
fn think_mark(source: &str, from: usize, ends: bool) -> Option<(usize, usize)> {
    let marks = if ends { ["</think>", "</thinking>"] } else { ["<think>", "<thinking>"] };
    source[from..].match_indices('<').find_map(|(at, _)| {
        let rest = source[from + at..].as_bytes();
        marks.iter().find(|mark| rest.len() >= mark.len() && rest[..mark.len()].eq_ignore_ascii_case(mark.as_bytes())).map(|mark| (from + at, from + at + mark.len()))
    })
}

/// What a model thinks, told apart from what it says. Some models leave out the
/// beginning of a thought; one that is not over yet goes on to the end.
fn told_apart(source: &str, writes: bool) -> Vec<(bool, &str)> {
    // A mark that has only begun to come is not a word.
    let source = match source.rfind('<') {
        Some(at) if writes && ["<thinking>", "</thinking>", "<think>", "</think>"].iter().any(|mark| mark.starts_with(&source[at..])) => &source[..at],
        _ => source,
    };
    let mut parts = Vec::new();
    let mut from = 0;
    if let Some((end, next)) = think_mark(source, 0, true) {
        if think_mark(&source[..end], 0, false).is_none() {
            parts.push((true, &source[..end]));
            from = next;
        }
    }
    while let Some((begin, inside)) = think_mark(source, from, false) {
        let (end, next) = match think_mark(source, inside, true) {
            Some(over) => over,
            None if writes => (source.len(), source.len()),
            None => break,
        };
        parts.push((false, &source[from..begin]));
        parts.push((true, &source[inside..end]));
        from = next;
    }
    parts.push((false, &source[from..]));
    parts.retain(|(_, part)| !part.trim().is_empty());
    parts
}

/// The text as it was written, without what was only thought.
pub fn spoken(source: &str) -> String {
    let parts: Vec<&str> = told_apart(source, false).into_iter().filter(|(thought, _)| !thought).map(|(_, part)| part.trim()).collect();
    parts.join("\n\n")
}

/// Only the words of it, on one line, to be looked through.
pub fn words(source: &str) -> String {
    spoken(source).replace(['*', '`'], "").split_whitespace().collect::<Vec<_>>().join(" ")
}

fn indent(line: &str) -> usize {
    line.len() - line.trim_start_matches(' ').len()
}

fn fence(line: &str) -> Option<&str> {
    let line = line.trim_start();
    ["```", "~~~"].into_iter().find(|mark| line.starts_with(mark))
}

fn heading(line: &str) -> Option<(u8, &str)> {
    let deep = line.len() - line.trim_start_matches('#').len();
    let rest = &line[deep..];
    // "## C#" is about a language; hashes on their own are an ornament.
    let says = rest.trim();
    let bare = says.trim_end_matches('#');
    let says = if bare.is_empty() || bare.ends_with(' ') { bare.trim_end() } else { says };
    ((1..=6).contains(&deep) && rest.starts_with(' ')).then_some((deep as u8, says))
}

fn is_rule(line: &str) -> bool {
    let bare: String = line.chars().filter(|letter| !letter.is_whitespace()).collect();
    bare.len() >= 3 && ["-", "*", "_"].into_iter().any(|mark| bare.replace(mark, "").is_empty())
}

/// The number of a counted list, and where the words of the item begin.
fn marker(line: &str) -> Option<(Option<u32>, usize)> {
    let from = indent(line);
    let rest = &line[from..];
    if rest.starts_with(['-', '*', '+']) && (rest[1..].starts_with(' ') || rest.len() == 1) && !is_rule(line) {
        return Some((None, from + 2.min(rest.len())));
    }
    let digits = rest.len() - rest.trim_start_matches(|letter: char| letter.is_ascii_digit()).len();
    let after = &rest[digits..];
    let counted = (1..=6).contains(&digits) && after.starts_with(['.', ')']) && (after[1..].starts_with(' ') || after.len() == 1);
    counted.then(|| (rest[..digits].parse().ok(), from + (digits + 2).min(rest.len())))
}

fn cells(line: &str) -> Vec<String> {
    let line = line.trim();
    let line = line.strip_prefix('|').unwrap_or(line);
    let mut all = vec![String::new()];
    let mut skips = false;
    for letter in line.chars() {
        match letter {
            '|' if !skips => all.push(String::new()),
            letter => all.last_mut().expect("a cell").push(letter),
        }
        skips = letter == '\\' && !skips;
    }
    if all.len() > 1 && all.last().is_some_and(|last| last.trim().is_empty()) {
        all.pop();
    }
    all.into_iter().map(|cell| cell.trim().replace("\\|", "|")).collect()
}

/// The line under the head of a table: which columns keep to the right.
fn under_head(line: &str) -> Option<Vec<bool>> {
    if !line.contains('|') || !line.contains('-') {
        return None;
    }
    cells(line).into_iter().map(|cell| (!cell.is_empty() && cell.contains('-') && cell.chars().all(|letter| matches!(letter, '-' | ':'))).then(|| cell.ends_with(':') && !cell.starts_with(':'))).collect()
}

pub(crate) fn begins_block(line: &str) -> bool {
    let bare = line.trim_start();
    fence(line).is_some() || heading(bare).is_some() || is_rule(line) || bare.starts_with('>') || marker(line).is_some()
}

fn read_lines(lines: &[&str], writes: bool) -> Vec<Block> {
    let mut at = 0;
    std::iter::from_fn(|| {
        let (_, block, next) = next_block(lines, at, writes)?;
        at = next;
        Some(block)
    })
    .collect()
}

/// The first block from the line `at` on: where it begins, what it is, and the
/// line after it.
fn next_block(lines: &[&str], at: usize, writes: bool) -> Option<(usize, Block, usize)> {
    let at = (at..lines.len()).find(|at| !lines[*at].trim().is_empty())?;
    let line = lines[at];
    let bare = line.trim();
    let (block, to) = if let Some(mark) = fence(line) {
        let shift = indent(line);
        let from = at + 1;
        let to = (from..lines.len()).find(|at| lines[*at].trim() == mark).unwrap_or(lines.len());
        let inside: Vec<&str> = lines[from..to].iter().map(|line| &line[indent(line).min(shift)..]).collect();
        (Block::Code { language: bare[mark.len()..].split_whitespace().next().unwrap_or("").into(), text: inside.join("\n").into() }, to + 1)
    } else if let Some((deep, says)) = heading(bare) {
        (Block::Head(deep, runs(says, false)), at + 1)
    } else if is_rule(line) {
        (Block::Rule, at + 1)
    } else if bare.starts_with('>') {
        let to = (at..lines.len()).find(|at| !lines[*at].trim_start().starts_with('>')).unwrap_or(lines.len());
        let inside: Vec<&str> = lines[at..to]
            .iter()
            .map(|line| {
                let line = &line.trim_start()[1..];
                line.strip_prefix(' ').unwrap_or(line)
            })
            .collect();
        (Block::Quote(read_lines(&inside, writes && to == lines.len())), to)
    } else if let Some((first, _)) = marker(line) {
        let (items, to) = read_items(lines, at, first.is_some(), writes);
        (Block::List { first, items }, to)
    } else if let Some(ends) = lines.get(at + 1).and_then(|next| under_head(next)).filter(|_| line.contains('|')) {
        let row = |line: &str| -> Vec<Vec<Run>> { cells(line).iter().map(|cell| runs(cell, false)).collect() };
        let to = (at + 2..lines.len()).find(|at| !lines[*at].contains('|')).unwrap_or(lines.len());
        (Block::Table { head: row(line), ends, rows: lines[at + 2..to].iter().map(|line| row(line)).collect() }, to)
    } else {
        let to = (at + 1..lines.len()).find(|at| lines[*at].trim().is_empty() || begins_block(lines[*at])).unwrap_or(lines.len());
        let says = lines[at..to].iter().map(|line| line.trim()).collect::<Vec<_>>().join("\n");
        (Block::Words(runs(&says, writes && to == lines.len())), to)
    };
    Some((at, block, to))
}

/// The items of one list, and the line after it. What stands deeper than the
/// mark belongs to the item.
fn read_items(lines: &[&str], from: usize, counted: bool, writes: bool) -> (Vec<Item>, usize) {
    let own = indent(lines[from]);
    let mut items = Vec::new();
    let mut at = from;
    while let Some((number, begin)) = lines.get(at).and_then(|line| marker(line)) {
        if number.is_some() != counted || indent(lines[at]) > own + 1 {
            break;
        }
        let mut inside = vec![&lines[at][begin.min(lines[at].len())..]];
        at += 1;
        while let Some(line) = lines.get(at) {
            let deep = indent(line);
            if line.trim().is_empty() {
                // A gap belongs to the item only when the item goes on after it.
                if lines[at..].iter().find(|line| !line.trim().is_empty()).is_none_or(|next| indent(next) < own + 2) {
                    break;
                }
                inside.push("");
            } else if deep >= own + 2 {
                inside.push(&line[deep.min(begin)..]);
            } else if marker(line).is_none() && !begins_block(line) && !inside.last().is_some_and(|last| last.is_empty()) {
                inside.push(line.trim());
            } else {
                break;
            }
            at += 1;
        }
        let task = inside[0].trim_start();
        let done = if task.starts_with("[ ] ") { Some(false) } else if task.starts_with("[x] ") || task.starts_with("[X] ") { Some(true) } else { None };
        if done.is_some() {
            inside[0] = &task[4..];
        }
        items.push(Item { done, blocks: read_lines(&inside, writes && at == lines.len()) });
        // One empty line between two items does not end the list.
        let next = (at..lines.len()).find(|at| !lines[*at].trim().is_empty());
        match next.filter(|next| marker(lines[*next]).is_some_and(|(number, _)| number.is_some() == counted && indent(lines[*next]) <= own + 1)) {
            Some(next) => at = next,
            None => break,
        }
    }
    (items, at)
}

/// One line, cut into pieces of one look.
pub fn runs(source: &str, writes: bool) -> Vec<Run> {
    let mut all = Vec::new();
    walk(source, &Run::default(), writes, &mut all);
    all
}

/// Only these addresses open; a page must not be able to run something.
pub(crate) fn is_safe(address: &str) -> bool {
    ["https://", "http://", "mailto:"].into_iter().any(|begin| address.get(..begin.len()).is_some_and(|own| own.eq_ignore_ascii_case(begin)))
}

fn walk(source: &str, look: &Run, writes: bool, all: &mut Vec<Run>) {
    let mut plain = String::new();
    let mut at = 0;
    let put = |plain: &mut String, all: &mut Vec<Run>| {
        if !plain.is_empty() {
            all.push(Run { text: std::mem::take(plain).into(), ..look.clone() });
        }
    };
    while let Some(letter) = source[at..].chars().next() {
        let rest = &source[at..];
        let after_word = source[..at].ends_with(char::is_alphanumeric);
        if letter == '\\' {
            if let Some(next) = rest[1..].chars().next().filter(char::is_ascii_punctuation) {
                plain.push(next);
                at += 1 + next.len_utf8();
                continue;
            }
        }
        if letter == '`' {
            let ticks = rest.len() - rest.trim_start_matches('`').len();
            let inside = &rest[ticks..];
            let end = inside.find(&rest[..ticks]);
            if let Some(end) = end.or((writes && !inside.is_empty()).then_some(inside.len())) {
                put(&mut plain, all);
                all.push(Run { text: inside[..end].trim_matches(' ').into(), code: true, ..look.clone() });
                at += (2 * ticks + end).min(rest.len());
                continue;
            }
        }
        if let Some((mark, end, whole)) = pair(rest, after_word, writes) {
            put(&mut plain, all);
            let mut inner = look.clone();
            match mark {
                "**" | "__" => inner.strong = true,
                "~~" => inner.gone = true,
                "==" | "<mark>" => inner.lit = true,
                "<u>" => inner.under = true,
                _ => inner.soft = true,
            }
            walk(&rest[mark.len()..end], &inner, writes, all);
            at += whole;
            continue;
        }
        if let Some((label, address, end)) = link(rest, writes) {
            put(&mut plain, all);
            let safe = is_safe(address).then(|| address.into());
            walk(label, &Run { link: safe, ..look.clone() }, writes, all);
            at += end;
            continue;
        }
        if !after_word && look.link.is_none() && (rest.starts_with("https://") || rest.starts_with("http://")) {
            let end = rest.find(|letter: char| letter.is_whitespace() || "<>\"|`".contains(letter)).unwrap_or(rest.len());
            let address = rest[..end].trim_end_matches(|letter| ".,;:!?)]*_'".contains(letter));
            if address.len() > 8 {
                put(&mut plain, all);
                all.push(Run { text: address.into(), link: Some(address.into()), ..look.clone() });
                at += address.len();
                continue;
            }
        }
        if let Some((mark, says)) = [("<br>", "\n"), ("<br/>", "\n"), ("<br />", "\n"), ("&nbsp;", "\u{a0}"), ("&amp;", "&"), ("&lt;", "<"), ("&gt;", ">"), ("&quot;", "\"")].into_iter().find(|(mark, _)| rest.starts_with(mark)) {
            plain.push_str(says);
            at += mark.len();
            continue;
        }
        plain.push(letter);
        at += letter.len_utf8();
    }
    put(&mut plain, all);
}

/// Letters that hold no marks, from this place on: one behind a slash, or a code.
fn bare_from(source: &str, at: usize) -> Option<usize> {
    let rest = &source[at..];
    if let Some(after) = rest.strip_prefix('\\') {
        return after.starts_with(|letter: char| letter.is_ascii_punctuation()).then_some(at + 2);
    }
    let ticks = rest.len() - rest.trim_start_matches('`').len();
    (ticks > 0).then(|| at + ticks + rest[ticks..].find(&rest[..ticks]).map_or(0, |end| end + ticks))
}

/// The first place from `at` on where a mark stands that `closes`.
fn find_mark<T>(source: &str, mut at: usize, mut closes: impl FnMut(usize, &str) -> Option<T>) -> Option<T> {
    while let Some(letter) = source[at..].chars().next() {
        if let Some(after) = bare_from(source, at) {
            at = after;
            continue;
        }
        if let Some(found) = closes(at, &source[at..]) {
            return Some(found);
        }
        at += letter.len_utf8();
    }
    None
}

/// A mark that changes the look, where the text in it ends, and where the mark
/// that closes it does.
fn pair(rest: &str, after_word: bool, writes: bool) -> Option<(&'static str, usize, usize)> {
    if let Some((mark, close)) = [("<u>", "</u>"), ("<mark>", "</mark>")].into_iter().find(|(mark, _)| rest.starts_with(mark)) {
        return find_mark(rest, mark.len(), |at, here| here.starts_with(close).then(|| (mark, at, at + close.len())));
    }
    let mark = ["**", "__", "~~", "==", "*", "_"].into_iter().find(|mark| rest.starts_with(mark))?;
    let inside = &rest[mark.len()..];
    // `a * b`, `a==b`, `snake_case` and a row of stars are what they look like.
    let alone = mark.starts_with(['_', '=']);
    if inside.starts_with(char::is_whitespace) || inside.is_empty() || (alone && after_word) || (mark.len() == 1 && inside.starts_with(mark)) {
        return None;
    }
    let mut from = 0;
    let end = find_mark(inside, 0, |at, here| {
        if at < from || !here.starts_with(mark) {
            return None;
        }
        let next = &here[mark.len()..];
        let part_of_word = alone && next.starts_with(char::is_alphanumeric);
        // The end of `*a **b***` belongs to the inner pair first.
        let longer = mark.len() == 1 && next.starts_with(mark);
        from = at + mark.len() * if longer { 2 } else { 1 };
        (at > 0 && !inside[..at].ends_with(char::is_whitespace) && !part_of_word && !longer).then_some(at + mark.len())
    });
    match end {
        Some(end) => Some((mark, end, end + mark.len())),
        None => (writes && mark == "**").then_some((mark, rest.len(), rest.len())),
    }
}

/// `[label](address)`; a picture is only named, nothing is fetched for it.
fn link(rest: &str, writes: bool) -> Option<(&str, &str, usize)> {
    let begin = if rest.starts_with("![") { 2 } else if rest.starts_with('[') { 1 } else { return None };
    let mut deep = 0;
    let close = find_mark(rest, begin, |at, here| {
        deep += match here.as_bytes()[0] {
            b'[' => 1,
            b']' if deep == 0 => return Some(at),
            b']' => -1,
            _ => 0,
        };
        None
    })?;
    let after = rest[close + 1..].strip_prefix('(')?;
    match after.find(')') {
        Some(end) => {
            let address = after[..end].split_whitespace().next().unwrap_or("");
            Some((&rest[begin..close], address, close + 2 + end + 1))
        }
        None if writes => Some((&rest[begin..close], "", rest.len())),
        None => None,
    }
}

/// The text alone, for the clipboard and for reading out.
pub fn bare(blocks: &[Block]) -> String {
    let line = |runs: &[Run]| runs.iter().map(|run| &*run.text).collect::<String>();
    let mut says = Vec::new();
    for block in blocks {
        match block {
            Block::Words(runs) | Block::Head(_, runs) => says.push(line(runs)),
            Block::Code { text, .. } => says.push(text.to_string()),
            Block::List { items, .. } => says.extend(items.iter().map(|item| bare(&item.blocks))),
            Block::Table { head, rows, .. } => says.extend(std::iter::once(head).chain(rows).map(|row| row.iter().map(|cell| line(cell)).collect::<Vec<_>>().join("\t"))),
            Block::Quote(inside) => says.push(bare(inside)),
            Block::Rule | Block::Thought(_) => {}
        }
    }
    says.join("\n")
}

/// Shows what `read` understood.
pub struct Prose<'a, M> {
    locale: &'a Locale,
    copy: Rc<dyn Fn(Str) -> M>,
    /// Thoughts somebody folded or opened, by their place.
    folds: HashMap<usize, bool>,
    turn: Option<Rc<dyn Fn(usize, bool) -> M>>,
}

impl<'a, M: 'static> Prose<'a, M> {
    /// `copy` answers the button over a piece of code.
    pub fn new(locale: &'a Locale, copy: impl Fn(Str) -> M + 'static) -> Prose<'a, M> {
        Prose { locale, copy: Rc::new(copy), folds: HashMap::new(), turn: None }
    }

    /// What was thought can be opened; `turn` hears which one, and whether it is
    /// to be open. Without this a thought is not shown.
    pub fn thoughts(mut self, folds: HashMap<usize, bool>, turn: impl Fn(usize, bool) -> M + 'static) -> Prose<'a, M> {
        self.folds = folds;
        self.turn = Some(Rc::new(turn));
        self
    }

    /// With `writes` the cursor stands behind the last letter.
    pub fn node(&self, blocks: &[Block], writes: bool) -> Node<M> {
        self.fill(boxed("tv-prose"), blocks, &[], writes)
    }

    /// The same for a text that is still read.
    pub fn read(&self, own: &Reading<M>, writes: bool) -> Node<M> {
        self.fill(boxed("tv-prose"), &own.blocks, &own.looks, writes)
    }

    fn fill(&self, node: Node<M>, blocks: &[Block], looks: &[Look<M>], writes: bool) -> Node<M> {
        let last = blocks.len().wrapping_sub(1);
        let mut thoughts = 0..;
        node.all(blocks.iter().enumerate().filter_map(|(at, block)| match block {
            Block::Thought(says) => self.thought(thoughts.next().unwrap_or(0), says, writes),
            block => {
                let writes = writes && at == last;
                Some(match looks.get(at) {
                    Some(look) => look.of((), || self.block(block, writes).still()),
                    None => self.block(block, writes),
                })
            }
        }))
        .maybe((writes && blocks.is_empty()).then(caret))
    }

    /// Open while the answer is written, then folded.
    fn thought(&self, nth: usize, says: &Str, writes: bool) -> Option<Node<M>> {
        let turn = self.turn.clone()?;
        let open = self.folds.get(&nth).copied().unwrap_or(writes);
        let letters = says.chars().count();
        Some(
            boxed(if open { "tv-thought is-open" } else { "tv-thought" })
                .child(
                    Node::new(Kind::Button, "tv-thought__head")
                        .attr("aria-expanded", if open { "true" } else { "false" })
                        .child(icon("bulb"))
                        .child(text("tv-thought__title", self.locale.t("talk.thought")))
                        .child(text("tv-thought__many", self.locale.count("talk.letters", letters)))
                        .child(icon("chevron-down"))
                        .on(On::Press, move |_| Some(turn(nth, !open))),
                )
                .child(boxed("tv-thought__fold").child(boxed("tv-thought__in").child(text("tv-thought__says", says.clone())))),
        )
    }

    fn words(node: Node<M>, runs: &[Run], writes: bool) -> Node<M> {
        node.all(runs.iter().map(|run| {
            let mut class = String::new();
            for (yes, name) in [(run.strong, "is-strong"), (run.soft, "is-soft"), (run.gone, "is-crossed"), (run.lit, "is-lit"), (run.under, "is-under"), (run.code, "is-code")] {
                if yes {
                    class.push_str(if class.is_empty() { "" } else { " " });
                    class.push_str(name);
                }
            }
            match &run.link {
                Some(address) => Node::new(Kind::Link, format!("tv-link {class}")).attr("href", address.clone()).says(run.text.clone()),
                None => text(class, run.text.clone()),
            }
        }))
        .maybe(writes.then(caret))
    }

    fn block(&self, block: &Block, writes: bool) -> Node<M> {
        match block {
            Block::Words(runs) => Self::words(boxed("tv-p"), runs, writes),
            Block::Head(deep, runs) => Self::words(boxed(if *deep <= 2 { "tv-h" } else { "tv-h is-small" }).attr("role", "heading").attr("aria-level", deep.to_string()), runs, writes),
            Block::Code { language, text: code } => {
                let (copy, own) = (self.copy.clone(), code.clone());
                boxed("tv-code-box")
                    .child(
                        boxed("tv-code-box__head")
                            .child(text("tv-code-box__name", language.clone()))
                            .child(Button::new(self.locale.t("copy")).icon("copy").small().weight(Weight::Quiet).node(move || copy(own.clone()))),
                    )
                    .child(code::block(language, code).maybe(writes.then(caret)))
            }
            Block::List { first, items } => {
                let last = items.len().wrapping_sub(1);
                boxed(if first.is_some() { "tv-list-of is-counted" } else { "tv-list-of" }).attr("role", "list").all(items.iter().enumerate().map(|(at, item)| {
                    let mark = match (item.done, first) {
                        (Some(done), _) => boxed(if done { "tv-check is-on" } else { "tv-check" }).attr("role", "img").attr("aria-label", self.locale.t(if done { "yes" } else { "no" })).child(icon("check")),
                        (_, Some(first)) => text("tv-list-of__mark", format!("{}.", first + at as u32)),
                        _ => boxed("tv-list-of__dot").attr("aria-hidden", "true"),
                    };
                    boxed("tv-list-of__one").attr("role", "listitem").child(mark).child(self.fill(boxed("tv-prose"), &item.blocks, &[], writes && at == last))
                }))
            }
            Block::Table { head, ends, rows } => {
                let row = |cells: &[Vec<Run>], class: &'static str, role: &'static str| {
                    boxed(class).attr("role", "row").all((0..head.len()).map(|at| {
                        let node = boxed(if ends.get(at).copied().unwrap_or(false) { "tv-sums__cell is-end" } else { "tv-sums__cell" }).attr("role", role);
                        Self::words(node, cells.get(at).map_or(&[], Vec::as_slice), false)
                    }))
                };
                boxed("tv-sums").attr("tabindex", "0").child(
                    boxed("tv-sums__in").attr("role", "table").child(row(head, "tv-sums__row is-head", "columnheader")).all(rows.iter().map(|cells| row(cells, "tv-sums__row", "cell"))),
                )
            }
            Block::Quote(inside) => self.fill(boxed("tv-quote"), inside, &[], writes),
            Block::Rule => boxed("tv-rule").attr("role", "separator"),
            Block::Thought(says) => text("tv-p", says.clone()),
        }
    }
}

fn caret<M: 'static>() -> Node<M> {
    boxed("tv-caret").attr("aria-hidden", "true")
}

#[cfg(test)]
mod tests {
    use super::*;

    const LINES: [&str; 30] = [
        "# Tytuł", "akapit **gruby", "koniec** dalej", "- raz", "  - w środku", "  dalszy ciąg", "1. x", "2. y", "", "", "", "```rust", "```", "~~~", "| a | b |", "|---|---:|", "| 1 | 2 |", "> cytat",
        "> - w cytacie", "---", "<think>", "</think>", "`kod", "[adres](https://a.example/b", "c)", "- [ ] zadanie", "zwykły tekst <", "***", "a | b", "żółć ~~precz~~ <b>",
    ];

    /// Whatever comes, and however it is cut, a text read piece by piece is the one
    /// read at once.
    #[test]
    fn a_text_read_on_is_the_text_read_from_nothing() {
        let mut seed = 7u32;
        let mut of = |below: usize| {
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            seed as usize % below
        };
        let mut skipped = 0;
        for _ in 0..1_500 {
            let source = (0..of(14) + 2).map(|_| LINES[of(LINES.len())]).collect::<Vec<_>>().join(if of(6) == 0 { "\r\n" } else { "\n" });
            let letters: Vec<char> = source.chars().collect();
            let (mut own, mut text, mut at) = (Reading::<()>::default(), String::new(), 0);
            while at < letters.len() {
                let to = (at + 1 + of(9)).min(letters.len());
                text.extend(&letters[at..to]);
                at = to;
                skipped += own.from;
                own.on(&text, true);
                assert_eq!(own.blocks, read(&text, true), "{text:?}");
                assert_eq!(own.looks.len(), own.blocks.len());
            }
            own.on(&text, false);
            assert_eq!(own.blocks, read(&text, false), "{text:?}");
        }
        assert!(skipped > 100_000, "it goes on from where it was: {skipped}");
    }

    #[test]
    fn a_text_goes_on_only_when_what_is_over_stands_in_it() {
        let mut own = Reading::<()>::default();
        own.on("Raz.\n\nDwa.\n\nTrzy", true);
        assert!(own.fits("Raz.\n\nDwa.\n\nTrzy", "Raz.\n\nDwa.\n\nTrzej"));
        assert!(!own.fits("Raz.\n\nDwa.\n\nTrzy", "Raz!\n\nDwa.\n\nTrzy i cztery"));
        assert!(!own.fits("Raz.\n\nDwa.\n\nTrzy", "Raz"));
    }
}
