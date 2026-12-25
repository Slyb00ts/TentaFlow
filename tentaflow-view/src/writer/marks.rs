// =============================================================================
// File: tentaflow-view/src/writer/marks.rs
// Purpose: The note as marks (Markdown) and back, the same for another program
//          (HTML), and the marks that work while they are typed.
// =============================================================================

use super::doc::{Block, Shape};
use super::text::{Look, Piece, Text};
use crate::prose;

/// What somebody wrote elsewhere, as blocks.
pub fn read(source: &str) -> Vec<Block> {
    let mut all = Vec::new();
    let mut rest = Vec::new();
    let mut fence = None;
    let words = |lines: &mut Vec<&str>, all: &mut Vec<Block>| take(prose::read(&std::mem::take(lines).join("\n"), false), 0, None, all);
    for line in source.lines() {
        let mark = ["```", "~~~"].into_iter().find(|mark| line.trim_start().starts_with(mark));
        match (fence, mark) {
            (None, Some(_)) => fence = mark,
            (Some(open), Some(own)) if open == own && line.trim() == own => fence = None,
            _ => {}
        }
        match picture(line).filter(|_| fence.is_none()) {
            Some(shown) => {
                words(&mut rest, &mut all);
                all.push(shown);
            }
            None => rest.push(line),
        }
    }
    words(&mut rest, &mut all);
    all
}

/// A picture alone in its line. One from another place stays a name: it would be
/// asked for by everybody who only looks at the note.
fn picture(line: &str) -> Option<Block> {
    let (name, src) = line.strip_prefix("![")?.strip_suffix(')')?.split_once("](")?;
    let own = src.starts_with("blob:") || src.starts_with("data:image/") || (src.starts_with('/') && !src.starts_with("//"));
    own.then(|| Block::new(Shape::Picture { src: src.into(), name: name.into() }, Text::plain(name)))
}

fn take(blocks: Vec<prose::Block>, deep: u8, under: Option<&Shape>, all: &mut Vec<Block>) {
    for block in blocks {
        let shape = under.cloned();
        match block {
            prose::Block::Words(runs) => all.push(Block::new(shape.unwrap_or(Shape::Plain), text(&runs))),
            prose::Block::Head(level, runs) => all.push(Block::new(Shape::Head(level.min(3)), text(&runs))),
            prose::Block::Code { language, text } => all.push(Block::new(Shape::Code(language), Text::plain(&text))),
            prose::Block::Rule => all.push(Block::new(Shape::Rule, Text::default())),
            // What a model thought first is not what it wrote.
            prose::Block::Thought(_) => {}
            prose::Block::Quote(inside) => take(inside, 0, Some(&Shape::Quote), all),
            prose::Block::Table { head, rows, .. } => {
                let wide = head.len().max(1);
                // Markdown has no table without a head; an empty one says there is none.
                let headed = rows.is_empty() || head.iter().any(|cell| cell.iter().any(|run| !run.text.trim().is_empty()));
                let cells = headed.then_some(&head).into_iter().chain(&rows).flat_map(|row| (0..wide).map(|at| row.get(at).map(|cell| text(cell)).unwrap_or_default()));
                all.push(Block { texts: cells.collect(), shape: Shape::Table { wide, head: headed }, ..Block::table(wide, 0) });
            }
            prose::Block::List { first, items } => {
                for item in items {
                    let shape = match (item.done, first) {
                        (Some(done), _) => Shape::Task(done),
                        (_, Some(_)) => Shape::Count,
                        _ => Shape::Dot,
                    };
                    let mut inside = item.blocks.into_iter().peekable();
                    let own = match inside.peek() {
                        Some(prose::Block::Words(runs)) => {
                            let own = text(runs);
                            inside.next();
                            own
                        }
                        _ => Text::default(),
                    };
                    all.push(Block { deep, ..Block::new(shape, own) });
                    take(inside.collect(), deep + 1, None, all);
                }
            }
        }
    }
}

fn text(runs: &[prose::Run]) -> Text {
    let mut text = Text::default();
    for run in runs {
        let looks = [(Look::STRONG, run.strong), (Look::SOFT, run.soft), (Look::GONE, run.gone), (Look::LIT, run.lit), (Look::UNDER, run.under), (Look::CODE, run.code)];
        let look = looks.into_iter().fold(Look::default(), |look, (own, on)| look.with(own, on));
        text.push(Piece { text: run.text.to_string(), look, link: run.link.clone() });
    }
    // Lines that hold nothing are written as ends of lines, one too many.
    let says = text.says();
    if !says.is_empty() && says.chars().all(|letter| letter == '\n') {
        text = Text::plain(&says[1..]);
    }
    text
}

/// `glued` letters have marks right beside them, `linked` ones are in brackets.
fn safe(says: &str, glued: bool, linked: bool) -> String {
    let mut out = String::new();
    let mut before = ' ';
    let mut letters = says.chars().peekable();
    while let Some(letter) = letters.next() {
        let next = letters.peek().copied();
        // One of a pair, or one that would make a pair with a mark beside it.
        let twin = |own: char| next == Some(own) || before == own || glued && (next.is_none() || out.is_empty());
        let next = next.unwrap_or(' ');
        let marks = match letter {
            '\\' => next.is_ascii_punctuation() || glued && letters.peek().is_none(),
            ']' => linked,
            // An address nobody made a link of.
            ':' => !linked && next == '/' && (out.ends_with("http") || out.ends_with("https")),
            '*' | '`' | '[' => true,
            // `snake_case` is what it looks like.
            '_' => !(before.is_alphanumeric() && next.is_alphanumeric()),
            '~' | '=' => twin(letter),
            '<' => next.is_ascii_alphabetic() || next == '/',
            '&' => next.is_ascii_alphabetic(),
            _ => false,
        };
        if marks {
            out.push('\\');
        }
        out.push(letter);
        before = letter;
    }
    out
}

const MARKS: [(Look, &str, &str); 5] = [(Look::LIT, "==", "=="), (Look::UNDER, "<u>", "</u>"), (Look::STRONG, "**", "**"), (Look::GONE, "~~", "~~"), (Look::SOFT, "_", "_")];

/// Pieces of one link, or of none, with their looks put into each other. A gap
/// stands outside of the marks: inside of them it would not be read as one.
fn looks(pieces: &[Piece], before: Option<char>, after: Option<char>) -> String {
    let mut out = String::new();
    let mut gap = String::new();
    let mut open: Vec<(Look, &str)> = Vec::new();
    for (nth, piece) in pieces.iter().enumerate() {
        let bare = piece.text.trim_matches([' ', '\n', '\u{a0}']);
        if bare.is_empty() {
            gap.push_str(&piece.text);
            continue;
        }
        let from = piece.text.find(bare).unwrap_or(0);
        while open.iter().any(|(look, _)| !piece.look.has(*look)) {
            out.push_str(open.pop().expect("one that is open").1);
        }
        gap.push_str(&piece.text[..from]);
        out.push_str(&std::mem::take(&mut gap));
        for (look, begin, end) in MARKS {
            if !piece.look.has(look) || open.iter().any(|(own, _)| *own == look) {
                continue;
            }
            // Two of them are no marks beside a letter; another one stands for them.
            let next = pieces[nth..].iter().find(|own| !own.look.has(look)).map_or(after, |own| own.text.chars().next());
            let glued = out.chars().next_back().or(before).is_some_and(char::is_alphanumeric) || next.is_some_and(char::is_alphanumeric);
            let (begin, end) = match look {
                Look::LIT if glued => ("<mark>", "</mark>"),
                Look::SOFT if glued => ("*", "*"),
                _ => (begin, end),
            };
            out.push_str(begin);
            open.push((look, end));
        }
        if piece.look.has(Look::CODE) {
            let mark = if bare.contains('`') { "`` " } else { "`" };
            out.push_str(mark);
            out.push_str(bare);
            out.extend(mark.chars().rev());
        } else {
            out.push_str(&safe(bare, pieces.len() > 1 || !piece.look.is_plain() || piece.link.is_some(), piece.link.is_some()));
        }
        gap.push_str(&piece.text[from + bare.len()..]);
    }
    while let Some((_, end)) = open.pop() {
        out.push_str(end);
    }
    out + &gap
}

fn line(text: &Text) -> String {
    let mut out = String::new();
    let pieces = text.pieces();
    let mut at = 0;
    while at < pieces.len() {
        let link = &pieces[at].link;
        let to = pieces[at..].iter().position(|own| own.link != *link).map_or(pieces.len(), |long| at + long);
        match link {
            Some(link) => {
                let address: String = link.chars().map(|letter| match letter {
                    ' ' => "%20".into(),
                    '(' => "%28".into(),
                    ')' => "%29".into(),
                    own => own.to_string(),
                }).collect();
                out.push_str(&format!("[{}]({address})", looks(&pieces[at..to], None, None)));
            }
            None => {
                let after = pieces.get(to).map(|_| '[');
                out.push_str(&looks(&pieces[at..to], out.chars().next_back(), after));
            }
        }
        at = to;
    }
    out
}

/// A cell stands in one line, and its walls are not letters of it.
fn cell(text: &Text) -> String {
    line(text).replace('|', "\\|").replace('\n', "<br>")
}

/// The lines of one text: `under` begins every one after the first. An empty one
/// is written down, or it would end the text.
fn lines(text: &Text, under: &str) -> String {
    let says = line(text);
    if says.chars().all(|letter| letter == '\n') {
        return "<br>".repeat(says.len() + 1);
    }
    let mut out = String::new();
    let mut all = says.split('\n').peekable();
    let mut begins = true;
    while let Some(own) = all.next() {
        // What only looks like a mark is told from one.
        if begins && (prose::begins_block(own) || own.starts_with('|')) {
            let digits = own.len() - own.trim_start_matches(|letter: char| letter.is_ascii_digit()).len();
            out.push_str(&format!("{}\\{}", &own[..digits], &own[digits..]));
        } else {
            out.push_str(own);
        }
        begins = !own.is_empty() && all.peek().is_some_and(|next| !next.is_empty());
        if all.peek().is_some() {
            out.push_str(if begins { "\n" } else { "<br>" });
            if begins {
                out.push_str(under);
            }
        }
    }
    out
}

/// The note as Markdown.
pub fn write<'a>(blocks: impl IntoIterator<Item = &'a Block>) -> String {
    let mut out = String::new();
    let mut before: Option<&Block> = None;
    let mut counts = [0u32; 8];
    for block in blocks {
        let close = before.is_some_and(|own| own.shape.is_list() && block.shape.is_list() || own.shape == Shape::Quote && block.shape == Shape::Quote);
        if before.is_some() {
            out.push_str(if close && block.shape == Shape::Quote { "\n>\n" } else if close { "\n" } else { "\n\n" });
        }
        let deep = usize::from(block.deep);
        counts[if block.shape.is_list() { deep + 1 } else { 0 }..].fill(0);
        let gap = "    ".repeat(deep);
        let item = |mark: &str| format!("{gap}{mark}{}", lines(&block.texts[0], &format!("{gap}{}", " ".repeat(mark.len().min(3)))));
        out.push_str(&match &block.shape {
            Shape::Plain => lines(&block.texts[0], ""),
            Shape::Head(level) => {
                let says = line(&block.texts[0]).replace('\n', " ");
                // Hashes at the end would be taken for an ornament.
                let body = says.trim_end_matches('#');
                let slash = if body.len() < says.len() && (body.is_empty() || body.ends_with(' ')) { "\\" } else { "" };
                format!("{} {body}{slash}{}", "#".repeat(usize::from(*level)), &says[body.len()..])
            }
            Shape::Dot => item("- "),
            Shape::Count => {
                counts[deep] += 1;
                item(&format!("{}. ", counts[deep]))
            }
            Shape::Task(done) => item(if *done { "- [x] " } else { "- [ ] " }),
            Shape::Quote => format!("> {}", lines(&block.texts[0], "> ")),
            Shape::Code(language) => {
                let says = block.texts[0].says();
                let fence = if says.contains("```") { "~~~" } else { "```" };
                format!("{fence}{language}\n{says}\n{fence}")
            }
            Shape::Rule => "---".to_owned(),
            Shape::Picture { src, name } => {
                let says = block.texts[0].says();
                format!("![{}]({src})", if says.is_empty() { name.to_string() } else { says })
            }
            Shape::Table { wide, head } => {
                let row = |cells: &[Text]| format!("| {} |", cells.iter().map(cell).collect::<Vec<_>>().join(" | "));
                let mut rows: Vec<String> = block.texts.chunks(*wide).map(row).collect();
                if !head {
                    rows.insert(0, row(&vec![Text::default(); *wide]));
                }
                rows.insert(1, format!("|{}", " --- |".repeat(*wide)));
                rows.join("\n")
            }
        });
        before = Some(block);
    }
    out
}

fn web(says: &str) -> String {
    says.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;").replace('\n', "<br>")
}

fn web_line(text: &Text) -> String {
    text.pieces()
        .iter()
        .map(|piece| {
            let mut says = web(&piece.text);
            for (look, tag) in [(Look::CODE, "code"), (Look::GONE, "s"), (Look::UNDER, "u"), (Look::SOFT, "em"), (Look::STRONG, "strong"), (Look::LIT, "mark")] {
                if piece.look.has(look) {
                    says = format!("<{tag}>{says}</{tag}>");
                }
            }
            match &piece.link {
                Some(link) => format!("<a href=\"{}\">{says}</a>", web(link)),
                None => says,
            }
        })
        .collect()
}

/// The same for a program that does not know Markdown.
pub fn html<'a>(blocks: impl IntoIterator<Item = &'a Block>) -> String {
    let mut out = String::new();
    // The lists that are open now, by their tag.
    let mut open: Vec<&'static str> = Vec::new();
    for block in blocks {
        let deep = if block.shape.is_list() { usize::from(block.deep) + 1 } else { 0 };
        let tag = if block.shape == Shape::Count { "ol" } else { "ul" };
        while open.len() > deep || open.len() == deep && open.last().is_some_and(|last| *last != tag) {
            out.push_str(&format!("</{}>", open.pop().expect("an open list")));
        }
        while open.len() < deep {
            out.push_str(&format!("<{tag}>"));
            open.push(tag);
        }
        out.push_str(&match &block.shape {
            Shape::Plain => format!("<p>{}</p>", web_line(&block.texts[0])),
            Shape::Head(level) => format!("<h{level}>{}</h{level}>", web_line(&block.texts[0])),
            Shape::Dot | Shape::Count => format!("<li>{}</li>", web_line(&block.texts[0])),
            Shape::Task(done) => format!("<li>{} {}</li>", if *done { "\u{2611}" } else { "\u{2610}" }, web_line(&block.texts[0])),
            Shape::Quote => format!("<blockquote>{}</blockquote>", web_line(&block.texts[0])),
            Shape::Code(_) => format!("<pre><code>{}</code></pre>", web(&block.texts[0].says()).replace("<br>", "\n")),
            Shape::Rule => "<hr>".to_owned(),
            Shape::Picture { name, .. } => format!("<p>{}</p>", web(name)),
            Shape::Table { wide, head } => {
                let rows = block.texts.chunks(*wide).enumerate().map(|(nth, row)| {
                    let tag = if nth == 0 && *head { "th" } else { "td" };
                    format!("<tr>{}</tr>", row.iter().map(|cell| format!("<{tag}>{}</{tag}>", web_line(cell))).collect::<String>())
                });
                format!("<table>{}</table>", rows.collect::<String>())
            }
        });
    }
    while let Some(tag) = open.pop() {
        out.push_str(&format!("</{tag}>"));
    }
    out
}

/// A line that begins like this, with a gap typed just now, becomes something
/// else. Says what, and how many letters said it.
pub fn begins(before: &str) -> Option<(Shape, usize)> {
    let mark = before.strip_suffix(' ')?;
    let shape = match mark {
        "#" => Shape::Head(1),
        "##" => Shape::Head(2),
        "###" => Shape::Head(3),
        "-" | "*" | "+" => Shape::Dot,
        "1." | "1)" => Shape::Count,
        "[]" | "[ ]" | "- [ ]" => Shape::Task(false),
        "[x]" | "- [x]" => Shape::Task(true),
        ">" => Shape::Quote,
        _ => return Shape::Code("".into()).into_code(mark).map(|shape| (shape, before.chars().count())),
    };
    Some((shape, before.chars().count()))
}

impl Shape {
    /// "```sql" names the language too.
    fn into_code(self, mark: &str) -> Option<Shape> {
        let language = mark.strip_prefix("```")?;
        language.chars().all(char::is_alphanumeric).then(|| Shape::Code(language.into()))
    }
}

/// A pair of marks closed by the last letter: where it begins, how long a mark is
/// and what the letters between look like.
pub fn closes(before: &str) -> Option<(usize, usize, Look)> {
    for (mark, look) in [("**", Look::STRONG), ("__", Look::STRONG), ("~~", Look::GONE), ("==", Look::LIT), ("`", Look::CODE), ("*", Look::SOFT), ("_", Look::SOFT)] {
        let Some(inside) = before.strip_suffix(mark) else { continue };
        let Some(open) = inside.rfind(mark) else { continue };
        let says = &inside[open + mark.len()..];
        let outside = inside[..open].chars().next_back();
        let half = mark.len() == 1 && (outside == mark.chars().next() || says.starts_with(mark) || says.ends_with(mark));
        if says.is_empty() || says.starts_with(char::is_whitespace) || says.ends_with(char::is_whitespace) || half || mark.starts_with('_') && outside.is_some_and(char::is_alphanumeric) {
            continue;
        }
        return Some((before[..open].chars().count(), mark.len(), look));
    }
    None
}
