// =============================================================================
// File: tentaflow-view/src/outcome/html.rs
// Purpose: What a program wrote as HTML, read as text with structure. Only what is
//          known gets through; scripts, styles and forms are left out with all that
//          is in them, so nothing of it is ever run or fetched.
// =============================================================================

use crate::prose::{Block, Item, Run};

const DEEP: usize = 48;
/// Left out with everything in them.
const GONE: [&str; 22] = ["script", "style", "iframe", "object", "embed", "form", "button", "select", "textarea", "template", "svg", "math", "audio", "video", "canvas", "head", "title", "noscript", "map", "applet", "frameset", "dialog"];
/// They have no end.
const ALONE: [&str; 13] = ["br", "hr", "img", "input", "link", "meta", "base", "col", "source", "track", "wbr", "area", "param"];

#[derive(Debug)]
enum Piece {
    Text(String),
    Tag { name: String, says: Vec<(String, String)>, inside: Vec<Piece> },
}

/// The end of the tag that begins at the start, not one in quotes.
fn end_of(tag: &str) -> Option<usize> {
    let mut quote = None;
    for (at, letter) in tag.char_indices() {
        match (quote, letter) {
            (Some(own), _) if own == letter => quote = None,
            (None, '"' | '\'') => quote = Some(letter),
            (None, '>') => return Some(at),
            _ => {}
        }
    }
    None
}

fn attributes(mut left: &str) -> Vec<(String, String)> {
    let mut all = Vec::new();
    loop {
        left = left.trim_start_matches(|own: char| own.is_whitespace() || own == '/');
        if left.is_empty() {
            return all;
        }
        let end = left.find(|own: char| own.is_whitespace() || own == '=' || own == '/').unwrap_or(left.len()).max(1);
        let end = (end..=left.len()).find(|at| left.is_char_boundary(*at)).unwrap_or(left.len());
        let name = left[..end].to_lowercase();
        left = left[end..].trim_start();
        let Some(rest) = left.strip_prefix('=') else {
            all.push((name, String::new()));
            continue;
        };
        let rest = rest.trim_start();
        let (value, after) = match rest.chars().next().filter(|own| matches!(own, '"' | '\'')) {
            Some(quote) => rest[1..].split_once(quote).unwrap_or((&rest[1..], "")),
            None => rest.split_at(rest.find(char::is_whitespace).unwrap_or(rest.len())),
        };
        all.push((name, plain(value)));
        left = after;
    }
}

/// Letters that are written with a name or a number.
fn plain(says: &str) -> String {
    let mut all = String::with_capacity(says.len());
    let mut left = says;
    while let Some(at) = left.find('&') {
        all.push_str(&left[..at]);
        left = &left[at + 1..];
        let end = left.find(';').filter(|end| *end > 0 && *end <= 10);
        let letter = end.and_then(|end| {
            let name = &left[..end];
            if let Some(code) = name.strip_prefix('#') {
                let code = match code.strip_prefix(['x', 'X']) {
                    Some(own) => u32::from_str_radix(own, 16).ok(),
                    None => code.parse().ok(),
                };
                return code.and_then(char::from_u32).filter(|own| *own == '\n' || !own.is_control());
            }
            Some(match name {
                "amp" => '&',
                "lt" => '<',
                "gt" => '>',
                "quot" => '"',
                "apos" => '\'',
                "nbsp" => '\u{a0}',
                "ndash" => '–',
                "mdash" => '\u{2014}',
                "hellip" => '…',
                "times" => '×',
                "middot" => '·',
                "deg" => '°',
                "plusmn" => '±',
                "minus" => '−',
                "le" => '≤',
                "ge" => '≥',
                "ne" => '≠',
                "rarr" => '→',
                "larr" => '←',
                "alpha" => 'α',
                "beta" => 'β',
                "theta" => 'θ',
                "lambda" => 'λ',
                "mu" | "micro" => 'µ',
                "pi" => 'π',
                "sigma" => 'σ',
                "phi" => 'φ',
                "psi" => 'ψ',
                "rang" => '⟩',
                "lang" => '⟨',
                _ => return None,
            })
        });
        match (letter, end) {
            (Some(letter), Some(end)) => {
                all.push(letter);
                left = &left[end + 1..];
            }
            _ => all.push('&'),
        }
    }
    all.push_str(left);
    all
}

/// Some tags end when the next of their kind begins.
fn ends_before(open: &str, next: &str) -> bool {
    match open {
        "li" => next == "li",
        "p" => matches!(next, "p" | "div" | "ul" | "ol" | "dl" | "table" | "pre" | "blockquote" | "hr" | "h1" | "h2" | "h3" | "h4" | "h5" | "h6"),
        "td" | "th" => matches!(next, "td" | "th" | "tr" | "tbody" | "tfoot"),
        "tr" => matches!(next, "tr" | "tbody" | "tfoot"),
        "thead" | "tbody" => matches!(next, "tbody" | "tfoot"),
        "dt" | "dd" => matches!(next, "dt" | "dd"),
        _ => false,
    }
}

fn pieces(says: &str) -> Vec<Piece> {
    type Open = (String, Vec<(String, String)>, Vec<Piece>);
    let mut open: Vec<Open> = vec![(String::new(), Vec::new(), Vec::new())];
    fn close(open: &mut Vec<Open>) {
        if let Some((name, says, inside)) = open.pop() {
            if let Some(over) = open.last_mut() {
                over.2.push(Piece::Tag { name, says, inside });
            }
        }
    }
    let mut left = says;
    while !left.is_empty() {
        let is_tag = left.starts_with('<') && left[1..].starts_with(|own: char| own.is_ascii_alphabetic() || matches!(own, '/' | '!' | '?'));
        if !is_tag {
            let end = left.char_indices().skip(1).find(|own| own.1 == '<').map_or(left.len(), |own| own.0);
            open.last_mut().expect("has a root").2.push(Piece::Text(plain(&left[..end])));
            left = &left[end..];
            continue;
        }
        if let Some(rest) = left.strip_prefix("<!--") {
            left = rest.split_once("-->").map_or("", |own| own.1);
            continue;
        }
        let Some(end) = end_of(left) else { break };
        let tag = &left[1..end];
        left = &left[end + 1..];
        if tag.starts_with(['!', '?']) {
            continue;
        }
        if let Some(name) = tag.strip_prefix('/') {
            let name = name.trim().to_lowercase();
            if let Some(at) = open.iter().rposition(|own| own.0 == name).filter(|at| *at > 0) {
                while open.len() > at {
                    close(&mut open);
                }
            }
            continue;
        }
        let cut = tag.find(|own: char| own.is_whitespace() || own == '/').unwrap_or(tag.len());
        let name = tag[..cut].to_lowercase();
        while open.len() > 1 && ends_before(&open.last().expect("is open").0, &name) {
            close(&mut open);
        }
        if matches!(&*name, "script" | "style") {
            // Nothing in it is a tag until its own end.
            let end = format!("</{name}");
            let at = left.to_ascii_lowercase().find(&end).unwrap_or(left.len());
            left = left[at..].split_once('>').map_or("", |own| own.1);
            continue;
        }
        let says = attributes(&tag[cut..]);
        if ALONE.contains(&&*name) || tag.ends_with('/') || open.len() > DEEP {
            open.last_mut().expect("has a root").2.push(Piece::Tag { name, says, inside: Vec::new() });
        } else {
            open.push((name, says, Vec::new()));
        }
    }
    while open.len() > 1 {
        close(&mut open);
    }
    open.pop().map(|own| own.2).unwrap_or_default()
}

fn is_block(name: &str) -> bool {
    matches!(name, "p" | "div" | "section" | "article" | "main" | "header" | "footer" | "figure" | "figcaption" | "center" | "details" | "summary" | "h1" | "h2" | "h3" | "h4" | "h5" | "h6" | "ul" | "ol" | "dl" | "dt" | "dd" | "table" | "pre" | "blockquote" | "hr" | "body" | "html")
}

/// Everything that is written in it, with the spaces it has.
fn all_text(pieces: &[Piece]) -> String {
    pieces
        .iter()
        .map(|own| match own {
            Piece::Text(own) => own.clone(),
            Piece::Tag { name, .. } if name == "br" => "\n".into(),
            Piece::Tag { name, .. } if GONE.contains(&&**name) => String::new(),
            Piece::Tag { inside, .. } => all_text(inside),
        })
        .collect()
}

#[derive(Default)]
struct Flow {
    blocks: Vec<Block>,
    runs: Vec<Run>,
}

impl Flow {
    fn ends(&mut self) {
        let mut runs = std::mem::take(&mut self.runs);
        // Spaces at the edges are only how the source is written.
        if let Some(first) = runs.first_mut() {
            first.text = first.text.trim_start_matches([' ', '\n']).into();
        }
        if let Some(last) = runs.last_mut() {
            last.text = last.text.trim_end_matches([' ', '\n']).into();
        }
        runs.retain(|own| !own.text.is_empty());
        if !runs.is_empty() {
            self.blocks.push(Block::Words(runs));
        }
    }

    fn write(&mut self, says: &str, look: &Run) {
        let mut one = String::with_capacity(says.len());
        let mut space = self.runs.last().is_none_or(|own| own.text.ends_with([' ', '\n']));
        for letter in says.chars() {
            let is_space = letter.is_ascii_whitespace();
            if !(is_space && space) {
                one.push(if is_space { ' ' } else { letter });
            }
            space = is_space;
        }
        if one.is_empty() {
            return;
        }
        match self.runs.last_mut().filter(|own| (own.strong, own.soft, own.gone, own.lit, own.under, own.code, &own.link) == (look.strong, look.soft, look.gone, look.lit, look.under, look.code, &look.link)) {
            Some(own) => own.text = format!("{}{one}", own.text).into(),
            None => self.runs.push(Run { text: one.into(), ..look.clone() }),
        }
    }

    fn read(&mut self, pieces: &[Piece], look: &Run) {
        for piece in pieces {
            let (name, says, inside) = match piece {
                Piece::Text(own) => {
                    self.write(own, look);
                    continue;
                }
                Piece::Tag { name, says, inside } => (&**name, says, inside),
            };
            if GONE.contains(&name) {
                continue;
            }
            let attribute = |name: &str| says.iter().find(|own| own.0 == name).map(|own| &*own.1);
            if is_block(name) {
                self.ends();
            }
            match name {
                "br" => {
                    let run = Run { text: "\n".into(), ..Run::default() };
                    self.runs.push(run);
                }
                "hr" => self.blocks.push(Block::Rule),
                "img" => {
                    if let Some(says) = attribute("alt").filter(|own| !own.trim().is_empty()) {
                        self.write(&format!("[{says}]"), &Run { soft: true, ..look.clone() });
                    }
                }
                "h1" | "h2" | "h3" | "h4" | "h5" | "h6" => {
                    let mut own = Flow::default();
                    own.read(inside, &Run::default());
                    own.ends();
                    let runs: Vec<Run> = own.blocks.into_iter().filter_map(|own| if let Block::Words(runs) = own { Some(runs) } else { None }).flatten().collect();
                    if !runs.is_empty() {
                        self.blocks.push(Block::Head(name.as_bytes()[1] - b'0', runs));
                    }
                }
                "pre" => {
                    let says = all_text(inside);
                    let says = says.strip_prefix('\n').unwrap_or(&says).trim_end();
                    if !says.is_empty() {
                        self.blocks.push(Block::Code { language: "".into(), text: says.into() });
                    }
                }
                "ul" | "ol" => {
                    let items: Vec<Item> = inside.iter().filter_map(|own| matches!(own, Piece::Tag { name, .. } if name == "li").then(|| Item { done: None, blocks: blocks(std::slice::from_ref(own)) })).collect();
                    let first = (name == "ol").then(|| attribute("start").and_then(|own| own.parse().ok()).unwrap_or(1));
                    if !items.is_empty() {
                        self.blocks.push(Block::List { first, items });
                    }
                }
                "table" => self.blocks.extend(table(inside)),
                "blockquote" => {
                    let inside = blocks(inside);
                    if !inside.is_empty() {
                        self.blocks.push(Block::Quote(inside));
                    }
                }
                _ => {
                    let mut look = look.clone();
                    match name {
                        "b" | "strong" | "dt" | "summary" => look.strong = true,
                        "i" | "em" | "cite" | "var" | "figcaption" => look.soft = true,
                        "s" | "del" | "strike" => look.gone = true,
                        "u" | "ins" => look.under = true,
                        "mark" => look.lit = true,
                        "code" | "kbd" | "samp" | "tt" => look.code = true,
                        "a" => look.link = attribute("href").map(str::trim).filter(|own| ["http://", "https://", "mailto:"].iter().any(|safe| own.get(..safe.len()).is_some_and(|own| own.eq_ignore_ascii_case(safe)))).map(Into::into),
                        _ => {}
                    }
                    self.read(inside, &look);
                }
            }
            if is_block(name) {
                self.ends();
            }
        }
    }
}

fn blocks(pieces: &[Piece]) -> Vec<Block> {
    let mut flow = Flow::default();
    flow.read(pieces, &Run::default());
    flow.ends();
    flow.blocks
}

/// The rows of a table, wherever they stand in it: the cells, and whether each is a
/// name. What lies over many places is said once.
fn rows(pieces: &[Piece], all: &mut Vec<Vec<(bool, Vec<Run>)>>, says: &mut Vec<Block>) {
    for piece in pieces {
        let Piece::Tag { name, inside, .. } = piece else { continue };
        match &**name {
            "caption" => says.extend(blocks(inside)),
            "tr" => {
                let mut row = Vec::new();
                for cell in inside {
                    let Piece::Tag { name, says, inside } = cell else { continue };
                    if name != "td" && name != "th" {
                        continue;
                    }
                    let mut runs = Vec::new();
                    for block in blocks(inside) {
                        match block {
                            Block::Words(own) | Block::Head(_, own) => runs.extend(own),
                            Block::Code { text, .. } => runs.push(Run { text, code: true, ..Run::default() }),
                            _ => {}
                        }
                    }
                    let wide = says.iter().find(|own| own.0 == "colspan").and_then(|own| own.1.parse::<usize>().ok()).unwrap_or(1).clamp(1, 64);
                    row.push((name == "th", runs));
                    row.extend((1..wide).map(|_| (name == "th", Vec::new())));
                }
                if !row.is_empty() {
                    all.push(row);
                }
            }
            "table" => {}
            _ => rows(inside, all, says),
        }
    }
}

fn table(inside: &[Piece]) -> Vec<Block> {
    let (mut all, mut says) = (Vec::new(), Vec::new());
    rows(inside, &mut all, &mut says);
    let Some(wide) = all.iter().map(Vec::len).max() else { return says };
    // The first row names the columns when nothing but names stands in it.
    let head: Vec<Vec<Run>> = if all[0].iter().all(|own| own.0) { all.remove(0).into_iter().map(|own| own.1).chain(std::iter::repeat(Vec::new())).take(wide).collect() } else { vec![Vec::new(); wide] };
    let text = |runs: &[Run]| runs.iter().map(|own| &*own.text).collect::<String>();
    let ends = (0..wide)
        .map(|at| {
            let mut cells = all.iter().filter_map(|row| row.get(at)).map(|own| text(&own.1)).filter(|own| !own.trim().is_empty()).peekable();
            cells.peek().is_some() && cells.all(|own| is_number(&own))
        })
        .collect();
    let rows = all
        .into_iter()
        .map(|row| {
            row.into_iter()
                .map(|(name, mut runs)| {
                    runs.iter_mut().for_each(|own| own.strong |= name);
                    runs
                })
                .collect()
        })
        .collect();
    says.push(Block::Table { head, ends, rows });
    says
}

fn is_number(says: &str) -> bool {
    let says = says.trim().trim_end_matches(['%', '€', '$']).trim_end().replace(['\u{a0}', ' '], "").replace('−', "-");
    says == "NaN" || says.replace(',', ".").parse::<f64>().is_ok()
}

pub fn read(says: &str) -> Vec<Block> {
    blocks(&pieces(says))
}

/// A word for a table is its size; anything else is judged by its blocks.
pub fn size(blocks: &[Block]) -> usize {
    blocks
        .iter()
        .map(|own| match own {
            Block::Table { rows, .. } => rows.len() + 1,
            Block::Code { text, .. } => text.lines().count() + 1,
            Block::List { items, .. } => items.iter().map(|own| size(&own.blocks)).sum(),
            Block::Quote(inside) => size(inside),
            Block::Words(runs) => runs.iter().map(|own| own.text.len()).sum::<usize>() / 110 + 1,
            _ => 1,
        })
        .sum()
}
