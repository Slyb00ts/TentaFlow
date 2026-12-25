// =============================================================================
// File: tentaflow-view-web/src/writing.rs
// Purpose: What a browser knows about a text that is written: where the cursor
//          is, what a hand is about to do, and what comes from the clipboard.
//          A place is a line and a number of letters; the browser counts in
//          nodes and halves of letters.
// =============================================================================

use js_sys::{Array, Function, Object, Reflect};
use tentaflow_view::writer::{Block, Look, Piece, Shape, Text};
use tentaflow_view::{Caret, Does, Written};
use wasm_bindgen::prelude::*;
use wasm_bindgen::JsCast;
use web_sys::{DataTransfer, DomParser, DomRect, Element, InputEvent, Node, Range, Selection, StaticRange, SupportedType};

/// Our own marks on the clipboard: nothing is lost between two notes.
const MARKS: &str = "text/x-tentaflow-note";

fn all(root: &Element, what: &str) -> Vec<Element> {
    let list = root.query_selector_all(what).ok();
    list.map(|list| (0..list.length()).filter_map(|at| list.get(at)?.dyn_into().ok()).collect()).unwrap_or_default()
}

/// The lines that are drawn. A long text draws only some of them, and says in the
/// attribute which ones; without it they are all there, one after another.
fn lines(writing: &Element) -> Vec<(usize, Element)> {
    let number = |(nth, line): (usize, Element)| (line.get_attribute("line").and_then(|own| own.parse().ok()).unwrap_or(nth), line);
    all(writing, "[line]").into_iter().enumerate().map(number).collect()
}

fn line_of(all: &[(usize, Element)], nth: usize) -> Option<&Element> {
    all.iter().find(|(own, _)| *own == nth).map(|(_, line)| line)
}

fn range(from: (&Node, u32), to: (&Node, u32)) -> Option<Range> {
    let range = from.0.owner_document()?.create_range().ok()?;
    range.set_start(from.0, from.1).ok()?;
    range.set_end(to.0, to.1).ok()?;
    Some(range)
}

fn letters(range: &Range) -> usize {
    String::from(range.to_string()).chars().count()
}

/// The line the cursor is in, and what it says.
pub fn line(writing: &Element, nth: usize) -> Option<(Element, String)> {
    let line = line_of(&lines(writing), nth)?.clone();
    let says = says(&line);
    Some((line, says))
}

/// Nothing is marked, and no line that is drawn has a letter before the cursor.
pub fn at_start(writing: &Element, (from, to): (Caret, Caret)) -> bool {
    from == to && to.at == 0 && lines(writing).first().is_some_and(|(nth, _)| *nth == to.line)
}

fn says(line: &Element) -> String {
    line.text_content().unwrap_or_default()
}

fn caret_of(writing: &Element, node: &Node, offset: u32) -> Option<Caret> {
    if !writing.contains(Some(node)) {
        return None;
    }
    let element = node.dyn_ref::<Element>().cloned().or_else(|| node.parent_element())?;
    let all = lines(writing);
    if let Some(line) = element.closest("[line]").ok().flatten() {
        let nth = all.iter().find(|(_, own)| *own == line)?.0;
        return Some(Caret { line: nth, at: letters(&range((&line, 0), (node, offset))?) });
    }
    // Between two lines: the next one, or the end of the last.
    let point = range((node, offset), (node, offset))?;
    match all.iter().find(|(_, line)| point.compare_point(line, 0).unwrap_or(-1) >= 0) {
        Some((nth, _)) => Some(Caret { line: *nth, at: 0 }),
        None => all.last().map(|(nth, line)| Caret { line: *nth, at: says(line).chars().count() }),
    }
}

/// The place in the page; between two pieces the end of the first one, so what is
/// typed there by the browser itself looks like the letter before.
fn place_of(line: &Element, at: usize) -> (Node, u32) {
    fn walk(node: &Node, left: &mut usize, last: &mut Option<(Node, u32)>) -> bool {
        if let Some(text) = node.dyn_ref::<web_sys::Text>() {
            let says = text.data();
            let many = says.chars().count();
            let taken = (*left).min(many);
            *last = Some((node.clone(), says.chars().take(taken).map(|letter| letter.len_utf16() as u32).sum()));
            *left -= taken;
            return *left == 0;
        }
        let children = node.child_nodes();
        (0..children.length()).filter_map(|at| children.get(at)).any(|child| walk(&child, left, last))
    }
    let mut last = None;
    let mut left = at;
    walk(line, &mut left, &mut last);
    last.unwrap_or_else(|| (line.clone().into(), 0))
}

fn method(of: &JsValue, name: &str) -> Option<Function> {
    Reflect::get(of, &name.into()).ok()?.dyn_into().ok()
}

fn selection(writing: &Element) -> Option<Selection> {
    // Only Chrome tells what is marked inside of a shadow root by the root itself.
    let root = writing.get_root_node();
    if let Some(own) = method(&root, "getSelection") {
        return own.call0(&root).ok()?.dyn_into().ok();
    }
    web_sys::window()?.get_selection().ok()?
}

/// Where marking began and where the cursor is, when it is in this text.
pub fn marked(writing: &Element) -> Option<(Caret, Caret)> {
    let selection = selection(writing)?;
    let own = |node: Option<Node>, offset: u32| caret_of(writing, &node?, offset);
    if let (Some(from), Some(to)) = (own(selection.anchor_node(), selection.anchor_offset()), own(selection.focus_node(), selection.focus_offset())) {
        return Some((from, to));
    }
    // Safari says it this way.
    let ranges = method(&selection, "getComposedRanges")?;
    let options = Object::new();
    let _ = Reflect::set(&options, &"shadowRoots".into(), &Array::of1(&writing.get_root_node()));
    let found: StaticRange = Array::from(&ranges.call1(&selection, &options).ok()?).get(0).dyn_into().ok()?;
    let (from, to) = (caret_of(writing, &found.start_container(), found.start_offset())?, caret_of(writing, &found.end_container(), found.end_offset())?);
    let backwards = Reflect::get(&selection, &"direction".into()).ok().and_then(|own| own.as_string()).as_deref() == Some("backward");
    Some(if backwards { (to, from) } else { (from, to) })
}

/// Puts the cursor there. `false` when it was there already.
pub fn mark(writing: &Element, from: Caret, to: Caret) -> bool {
    if marked(writing) == Some((from, to)) {
        return false;
    }
    let all = lines(writing);
    let (Some(a), Some(b), Some(selection)) = (line_of(&all, from.line), line_of(&all, to.line), selection(writing)) else { return false };
    let ((a, at), (b, to)) = (place_of(a, from.at), place_of(b, to.at));
    selection.set_base_and_extent(&a, at, &b, to).is_ok()
}

/// The place on the screen of what is marked, or of the cursor.
pub fn rect(writing: &Element, from: Caret, to: Caret) -> Option<DomRect> {
    let (from, to) = (from.min(to), from.max(to));
    let all = lines(writing);
    let (a, b) = (line_of(&all, from.line)?, line_of(&all, to.line)?);
    let ((start, at), (end, till)) = (place_of(a, from.at), place_of(b, to.at));
    let rect = range((&start, at), (&end, till))?.get_bounding_client_rect();
    if rect.height() > 0.0 {
        return Some(rect);
    }
    // An empty line has no letters to ask about.
    let line = b.get_bounding_client_rect();
    let high = web_sys::window()?.get_computed_style(b).ok()??.get_property_value("line-height").ok()?.trim_end_matches("px").parse().unwrap_or(line.height());
    let left = web_sys::window()?.get_computed_style(b).ok()??.get_property_value("padding-left").ok()?.trim_end_matches("px").parse().unwrap_or(0.0);
    DomRect::new_with_x_and_y_and_width_and_height(line.left() + left, line.top(), 0.0, high).ok()
}

/// Scrolls what is around so that the cursor can be seen.
pub fn show(writing: &Element, at: Caret) {
    const ROOM: f64 = 14.0;
    let mut around = writing.parent_element();
    while let Some(own) = around {
        let style = web_sys::window().and_then(|window| window.get_computed_style(&own).ok()?);
        let says = |name: &str| style.as_ref().and_then(|style| style.get_property_value(name).ok()).unwrap_or_default();
        let flows = |name: &str| matches!(says(name).as_str(), "auto" | "scroll");
        if own.scroll_width() > own.client_width() && flows("overflow-x") {
            let (Some(caret), frame) = (rect(writing, at, at), own.get_bounding_client_rect()) else { return };
            // Something may stand at the left edge, over what scrolls under it.
            let covered: f64 = says("scroll-padding-left").trim_end_matches("px").parse().unwrap_or(0.0);
            let before = frame.left() + covered + ROOM - caret.left();
            let behind = caret.right() + 2.0 * ROOM - frame.left() - f64::from(own.client_width());
            if before > 0.0 || behind > 0.0 {
                own.set_scroll_left(own.scroll_left() + if before > 0.0 { -before } else { behind }.round() as i32);
            }
        }
        if own.scroll_height() > own.client_height() && flows("overflow-y") {
            let (Some(caret), frame) = (rect(writing, at, at), own.get_bounding_client_rect()) else { return };
            let over = frame.top() + ROOM - caret.top();
            let under = caret.bottom() + ROOM - frame.bottom();
            if over > 0.0 || under > 0.0 {
                own.set_scroll_top(own.scroll_top() + if over > 0.0 { -over } else { under }.round() as i32);
            }
        }
        around = own.parent_element();
    }
}

/// What the browser is about to do, told as the control understands it. `None`
/// when it is nothing a note knows.
pub fn intends(writing: &Element, event: &InputEvent, now: (Caret, Caret)) -> Option<Written> {
    let kind = event.input_type();
    let (from, to) = (now.0.min(now.1), now.0.max(now.1));
    let transfer = Reflect::get(event, &"dataTransfer".into()).ok().and_then(|own| own.dyn_into::<DataTransfer>().ok());
    let text = event.data().or_else(|| transfer.as_ref()?.get_data("text/plain").ok()).unwrap_or_default();
    // A whole word, a line up to the cursor, a letter made of a few: the browser
    // knows how much it is.
    let reach = || -> Option<(Caret, Caret)> {
        let own: StaticRange = event.get_target_ranges().get(0).dyn_into().ok()?;
        Some((caret_of(writing, &own.start_container(), own.start_offset())?, caret_of(writing, &own.end_container(), own.end_offset())?))
    };
    let told = |does: Does, from: Caret, to: Caret, text: String| Some(Written { does, from, to, text, blocks: Vec::new() });
    match kind.as_str() {
        "insertText" | "insertFromYank" => told(Does::Type, from, to, text),
        "insertReplacementText" => {
            let (from, to) = reach().unwrap_or((from, to));
            told(Does::Type, from, to, text)
        }
        "insertFromDrop" => {
            let (from, to) = reach().unwrap_or((from, to));
            transfer.map(|transfer| Written { from, to, ..pasted(&transfer) })
        }
        "insertParagraph" => told(Does::Break, from, to, String::new()),
        "insertLineBreak" => told(Does::Newline, from, to, String::new()),
        "historyUndo" => told(Does::Undo, from, to, String::new()),
        "historyRedo" => told(Does::Redo, from, to, String::new()),
        "formatBold" => told(Does::Look, from, to, "bold".into()),
        "formatItalic" => told(Does::Look, from, to, "italic".into()),
        "formatUnderline" => told(Does::Look, from, to, "underline".into()),
        "formatStrikeThrough" => told(Does::Look, from, to, "strike".into()),
        kind if kind.starts_with("delete") => {
            if from != to {
                return told(Does::Erase, from, to, String::new());
            }
            let ahead = kind.ends_with("Forward");
            let long = line_of(&lines(writing), to.line).map(says).unwrap_or_default().chars().count();
            if ahead && to.at >= long {
                return told(Does::Ahead, to, to, String::new());
            }
            if !ahead && to.at == 0 {
                return told(Does::Back, to, to, String::new());
            }
            // Never further than this line at once.
            let (a, b) = reach().filter(|(a, b)| a < b).unwrap_or(if ahead { (to, Caret { at: to.at + 1, ..to }) } else { (Caret { at: to.at - 1, ..to }, to) });
            let a = if a.line < to.line { Caret { line: to.line, at: 0 } } else { a };
            let b = if b.line > to.line { Caret { line: to.line, at: long } } else { b };
            told(Does::Erase, a, b, String::new())
        }
        _ => None,
    }
}

/// What is on the clipboard, with its structure when it has one.
pub fn pasted(transfer: &DataTransfer) -> Written {
    let part = |kind: &str| transfer.get_data(kind).unwrap_or_default();
    let (own, html, text) = (part(MARKS), part("text/html"), part("text/plain").replace("\r\n", "\n"));
    let blocks = if !own.is_empty() {
        tentaflow_view::writer::marks::read(&own)
    } else if html.is_empty() {
        Vec::new()
    } else {
        read_page(&html)
    };
    Written { does: Does::Paste, text, blocks, ..Written::default() }
}

pub fn clip(transfer: &DataTransfer, text: &str, html: &str, marks: &str) {
    for (kind, says) in [("text/plain", text), ("text/html", html), (MARKS, marks)] {
        let _ = transfer.set_data(kind, says);
    }
}

// ---- a piece of a page --------------------------------------------------------

/// Reads what another program put on the clipboard. It is only read: the page it
/// is made into has no window, so nothing in it runs and nothing is asked for.
fn read_page(html: &str) -> Vec<Block> {
    let Some(body) = DomParser::new().ok().and_then(|parser| parser.parse_from_string(html, SupportedType::TextHtml).ok()).and_then(|page| page.query_selector("body").ok().flatten()) else { return Vec::new() };
    let mut page = Page::default();
    page.walk(&body, &Context { look: Look::default(), link: None, shape: Shape::Plain, deep: 0 });
    page.close();
    page.all
}

#[derive(Clone)]
struct Context {
    look: Look,
    link: Option<tentaflow_view::Str>,
    /// What a line begun here is.
    shape: Shape,
    deep: u8,
}

#[derive(Default)]
struct Page {
    all: Vec<Block>,
    /// The line that is read now.
    line: Option<Block>,
}

impl Page {
    fn close(&mut self) {
        if let Some(mut line) = self.line.take() {
            let says = line.texts[0].says();
            let long = says.chars().count();
            let end = says.trim_end().chars().count();
            line.texts[0].splice(end, long, Text::default());
            if end > 0 {
                self.all.push(line);
            }
        }
    }

    fn say(&mut self, says: &str, at: &Context) {
        let line = self.line.get_or_insert_with(|| Block { deep: at.deep, ..Block::new(at.shape.clone(), Text::default()) });
        let begins = line.texts[0].is_empty() || line.texts[0].says().ends_with([' ', '\n']);
        // Gaps of a page are one gap.
        let mut out = String::new();
        let mut gap = begins;
        for letter in says.chars() {
            let is_gap = matches!(letter, ' ' | '\n' | '\t' | '\r');
            if !(is_gap && gap) {
                out.push(if is_gap { ' ' } else { letter });
            }
            gap = is_gap;
        }
        line.texts[0].push(Piece { text: out, look: at.look, link: at.link.clone() });
    }

    fn inside(&mut self, element: &Element, at: &Context) {
        let children = element.child_nodes();
        for child in (0..children.length()).filter_map(|nth| children.get(nth)) {
            if let Some(element) = child.dyn_ref::<Element>() {
                self.walk(element, at);
            } else if let Some(text) = child.dyn_ref::<web_sys::Text>() {
                let says = text.data();
                if self.line.is_some() || !says.trim_matches([' ', '\n', '\t', '\r']).is_empty() {
                    self.say(&says, at);
                }
            }
        }
    }

    fn walk(&mut self, element: &Element, at: &Context) {
        let tag = element.tag_name().to_lowercase();
        let style = element.get_attribute("style").unwrap_or_default().to_lowercase().replace(' ', "");
        let mut own = at.clone();
        let thick = style.split_once("font-weight:").map(|(_, rest)| rest.starts_with("bold") || rest.get(..1).is_some_and(|first| ("6"..="9").contains(&first)));
        // A program may put the whole page into <b> and say in its style that it is not.
        if let Some(thick) = thick.or(matches!(tag.as_str(), "b" | "strong").then_some(true)) {
            own.look = own.look.with(Look::STRONG, thick);
        }
        for (look, tags, said) in [
            (Look::SOFT, ["i", "em", "cite"], "font-style:italic"),
            (Look::UNDER, ["u", "ins", "u"], "text-decoration:underline"),
            (Look::GONE, ["s", "del", "strike"], "text-decoration:line-through"),
            (Look::CODE, ["code", "kbd", "samp"], ""),
            (Look::LIT, ["mark", "mark", "mark"], ""),
        ] {
            if tags.contains(&tag.as_str()) || (!said.is_empty() && style.contains(said)) {
                own.look = own.look.with(look, true);
            }
        }
        match tag.as_str() {
            "script" | "style" | "template" | "noscript" | "title" | "button" | "svg" => {}
            "br" => {
                if let Some(line) = &mut self.line {
                    line.texts[0].join(Text::plain("\n"));
                }
            }
            "hr" => {
                self.close();
                self.all.push(Block::new(Shape::Rule, Text::default()));
            }
            "a" => {
                let address = element.get_attribute("href").unwrap_or_default();
                let opens = ["https://", "http://", "mailto:"].iter().any(|begin| address.starts_with(begin));
                own.link = opens.then(|| address.as_str().into());
                own.look = own.look.with(Look::UNDER, false);
                self.inside(element, &own);
            }
            "pre" => {
                self.close();
                let says = element.text_content().unwrap_or_default();
                self.all.push(Block::new(Shape::Code("".into()), Text::plain(says.trim_end_matches('\n'))));
            }
            "table" => {
                self.close();
                self.table(element, &own);
            }
            "ul" | "ol" => {
                self.close();
                let deep = if at.shape.is_list() { at.deep + 1 } else { 0 };
                let shape = if tag == "ol" { Shape::Count } else { Shape::Dot };
                self.inside(element, &Context { shape, deep: deep.min(5), ..own });
                self.close();
            }
            "li" => {
                self.close();
                let own = Context { shape: if at.shape.is_list() { at.shape.clone() } else { Shape::Dot }, ..own };
                self.inside(element, &own);
                self.close();
            }
            "h1" | "h2" | "h3" | "h4" | "h5" | "h6" | "blockquote" => {
                self.close();
                let shape = if tag == "blockquote" { Shape::Quote } else { Shape::Head((tag.as_bytes()[1] - b'0').min(3)) };
                let look = if tag == "blockquote" { own.look } else { own.look.with(Look::STRONG, false) };
                self.inside(element, &Context { shape, look, ..own });
                self.close();
            }
            "p" | "div" | "section" | "article" | "header" | "footer" | "main" | "figure" | "dd" | "dt" | "dl" | "body" => {
                // The first words of a point are the point itself.
                if self.line.as_ref().is_some_and(|line| !line.texts[0].is_empty()) {
                    self.close();
                }
                self.inside(element, &own);
                if self.line.as_ref().is_some_and(|line| !line.texts[0].is_empty()) {
                    self.close();
                }
            }
            _ => self.inside(element, &own),
        }
    }

    fn table(&mut self, element: &Element, at: &Context) {
        let rows: Vec<Vec<Text>> = all(element, "tr")
            .iter()
            .filter(|row| row.closest("table").ok().flatten().as_ref() == Some(element))
            .map(|row| {
                let cells = row.children();
                (0..cells.length())
                    .filter_map(|nth| cells.item(nth))
                    .map(|cell| {
                        let mut inside = Page::default();
                        inside.inside(&cell, &Context { shape: Shape::Plain, deep: 0, ..at.clone() });
                        inside.close();
                        let mut text = Text::default();
                        for (nth, own) in inside.all.into_iter().flat_map(|block| block.texts).enumerate() {
                            if nth > 0 {
                                text.join(Text::plain("\n"));
                            }
                            text.join(own);
                        }
                        text
                    })
                    .collect()
            })
            .collect();
        let wide = rows.iter().map(Vec::len).max().unwrap_or(0);
        if wide == 0 {
            return;
        }
        let texts = rows.into_iter().flat_map(|mut row| {
            row.resize(wide, Text::default());
            row
        });
        self.all.push(Block { texts: texts.collect(), ..Block::table(wide, 0) });
    }
}
