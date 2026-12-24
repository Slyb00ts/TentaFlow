// =============================================================================
// File: tentaflow-view/src/writer/view.rs
// Purpose: How a note looks: the text with its blocks, the bar over it, the small
//          bar next to what is marked, and the lists that open over the text.
// =============================================================================

use super::*;
use crate::code;
use crate::data::Tone;
use crate::files::taking;
use crate::node::{boxed, icon, text, Key, Kind, Node, On, Place};
use crate::parts::{self, Button, Weight};

/// Under this width the bar keeps to what a phone needs.
const NARROW: f64 = 560.0;
/// From this one everything stands in the bar.
const FULL: f64 = 820.0;
/// Words a person reads in a minute.
const READS: usize = 200;

const LANGUAGES: [(&str, &str); 8] = [("", "note.code.plain"), ("sql", "SQL"), ("python", "Python"), ("rust", "Rust"), ("javascript", "JavaScript"), ("json", "JSON"), ("yaml", "YAML"), ("bash", "Bash")];

pub(super) struct Item {
    icon: &'static str,
    name: &'static str,
    /// What does the same when it is typed.
    hint: &'static str,
    pub(super) put: Put,
}

fn shapes() -> [Item; 9] {
    let item = |icon, name, hint, shape| Item { icon, name, hint, put: Put::Shape(shape) };
    [
        item("type", "note.plain", "", Shape::Plain),
        item("heading", "note.head1", "#", Shape::Head(1)),
        item("heading", "note.head2", "##", Shape::Head(2)),
        item("heading", "note.head3", "###", Shape::Head(3)),
        item("list-bullets", "note.dots", "-", Shape::Dot),
        item("list-ordered", "note.numbers", "1.", Shape::Count),
        item("check-square", "note.tasks", "[]", Shape::Task(false)),
        item("quote", "note.quote", ">", Shape::Quote),
        item("code", "note.code", "```", Shape::Code("".into())),
    ]
}

fn things() -> [Item; 3] {
    [
        Item { icon: "table", name: "note.table", hint: "", put: Put::Table },
        Item { icon: "image", name: "note.picture", hint: "", put: Put::Picture },
        Item { icon: "minus", name: "note.rule", hint: "---", put: Put::Rule },
    ]
}

const LOOKS: [(Look, &str, &str, &str); 6] = [
    (Look::STRONG, "bold", "note.bold", "B"),
    (Look::SOFT, "italic", "note.italic", "I"),
    (Look::UNDER, "underline", "note.under", "U"),
    (Look::GONE, "strikethrough", "note.gone", "⇧X"),
    (Look::CODE, "code", "note.mono", "E"),
    (Look::LIT, "highlighter", "note.lit", "⇧H"),
];

fn class_of(look: Look) -> String {
    [(Look::STRONG, "is-strong"), (Look::SOFT, "is-soft"), (Look::UNDER, "is-under"), (Look::GONE, "is-crossed"), (Look::CODE, "is-code"), (Look::LIT, "is-lit")].into_iter().filter(|(own, _)| look.has(*own)).map(|(_, name)| name).collect::<Vec<_>>().join(" ")
}

impl Writer {
    fn t(&self, key: &'static str) -> &'static str {
        self.locale.t(key)
    }

    fn is_narrow(&self) -> bool {
        self.wide > 0.0 && self.wide < NARROW
    }

    /// The list for `/`, without what does not fit the letters after it.
    pub(super) fn slash_items(&self) -> Vec<Item> {
        let Some(word) = self.slash_word() else { return Vec::new() };
        let word = crate::locale::plain(&word);
        shapes().into_iter().chain(things()).filter(|item| crate::locale::plain(self.t(item.name)).contains(&word)).collect()
    }

    // ---- the text -----------------------------------------------------------------

    /// The letters of a line in their looks. What a window asks about stays marked
    /// while the window has the keyboard.
    fn letters(&self, line: usize, own: &Text) -> Vec<Node<WriterMsg>> {
        let long = own.len();
        let (from, to) = self.ends();
        let held = matches!(self.open, Some(Open::Link { .. })) && from != to && (from.line..=to.line).contains(&line);
        let (a, b) = if held { (if line == from.line { from.at } else { 0 }, if line == to.line { to.at.min(long) } else { long }) } else { (0, 0) };
        let reads = self.mode == Mode::Read;
        let mut nodes = Vec::new();
        for (begin, end, held) in [(0, a, false), (a, b, true), (b, long, false)] {
            if begin >= end {
                continue;
            }
            nodes.extend(own.part(begin, end).pieces().iter().map(|piece| {
                let looks = class_of(piece.look);
                let held = if held { " is-held" } else { "" };
                match &piece.link {
                    Some(link) if reads => Node::new(Kind::Link, format!("tv-link {looks}")).attr("href", link.clone()).says(piece.text.as_str()),
                    Some(link) => text(format!("tv-link {looks}{held}"), piece.text.as_str()).attr("data-href", link.clone()),
                    None => text(format!("{looks}{held}"), piece.text.as_str()),
                }
            }));
        }
        nodes
    }

    /// Something has to stand in a line for the cursor to stand there too.
    fn end(own: &Text) -> Option<Node<WriterMsg>> {
        (own.is_empty() || own.says().ends_with('\n')).then(|| Node::new(Kind::Break, ""))
    }

    fn line(&self, class: impl Into<std::borrow::Cow<'static, str>>, line: usize, own: &Text) -> Node<WriterMsg> {
        boxed(class).attr("line", "").all(self.letters(line, own)).maybe(Self::end(own))
    }

    fn block(&self, nth: usize, block: &Block, line: usize, number: Option<u32>) -> Node<WriterMsg> {
        let id = block.id;
        let writes = self.mode == Mode::Write;
        let here = writes && self.doc.at(self.to.line).is_some_and(|(own, _)| own == nth);
        let (kind, inside) = match &block.shape {
            Shape::Plain => ("is-plain", vec![self.line("tv-bl__text", line, &block.texts[0])]),
            Shape::Head(level) => (["is-head-1", "is-head-2", "is-head-3"][usize::from((*level).clamp(1, 3)) - 1], vec![self.line("tv-bl__text", line, &block.texts[0]).attr("role", "heading").attr("aria-level", level.to_string())]),
            Shape::Dot => ("is-dot", vec![self.line("tv-bl__text", line, &block.texts[0])]),
            Shape::Count => ("is-count", vec![self.line("tv-bl__text", line, &block.texts[0])]),
            Shape::Quote => ("is-quote", vec![self.line("tv-bl__text", line, &block.texts[0])]),
            Shape::Task(done) => {
                let label = block.texts[0].says();
                let check = Node::new(Kind::Button, if *done { "tv-check is-on" } else { "tv-check" })
                    .attr("role", "checkbox")
                    .attr("aria-checked", if *done { "true" } else { "false" })
                    .attr("aria-label", if label.is_empty() { self.t("note.tasks").to_owned() } else { label })
                    .attr("contenteditable", "false")
                    .attr("tabindex", "-1")
                    .attr("keeps", "cursor")
                    .child(icon("check"))
                    .sends(On::Press, WriterMsg::Tick(id));
                (if *done { "is-task is-done" } else { "is-task" }, vec![check, self.line("tv-bl__text", line, &block.texts[0])])
            }
            Shape::Code(language) => ("is-code-box", vec![self.code(id, language, &block.texts[0])]),
            Shape::Rule => ("is-rule", vec![boxed("tv-rule").attr("role", "separator").attr("contenteditable", "false")]),
            Shape::Picture { src, name } => (
                "is-picture",
                vec![
                    boxed("tv-bl__picture").attr("contenteditable", "false").child(Node::new(Kind::Picture, "").attr("src", src.clone()).attr("alt", name.clone())),
                    self.line("tv-bl__under", line, &block.texts[0]).attr_if(block.texts[0].is_empty() && writes, "data-hint", self.t("note.under_picture")),
                ],
            ),
            Shape::Table { wide, head } => ("is-table", vec![self.table(block, line, *wide, *head, here)]),
        };
        let hint = match &block.shape {
            _ if !writes || !block.is_empty() => None,
            Shape::Plain if self.doc.is_empty() => Some("note.hint"),
            Shape::Plain if here && !self.is_marked() => Some("note.hint.here"),
            Shape::Head(_) => Some("note.hint.head"),
            Shape::Task(_) if here => Some("note.hint.task"),
            _ => None,
        };
        let hand = self.hand.as_ref();
        let carried = hand.is_some_and(|hand| hand.id == id);
        // The line between two blocks that says where it lands.
        let lands = match hand {
            Some(hand) if hand.to == nth && !carried && self.doc.nth(hand.id).is_none_or(|own| own + 1 != nth) => " is-under-line",
            Some(hand) if hand.to == nth + 1 && nth + 1 == self.doc.blocks().len() && !carried => " is-over-line",
            _ => "",
        };
        let grip = writes.then(|| {
            Node::new(Kind::Button, if self.open == Some(Open::Block(id)) { "tv-bl__grip is-on" } else { "tv-bl__grip" })
                .key(format!("grip/{id}"))
                .attr("contenteditable", "false")
                .attr("tabindex", "-1")
                .attr("keeps", "cursor")
                .attr("lifts", "")
                .attr("aria-label", self.t("note.block"))
                .attr("title", self.t("note.block.says"))
                .child(icon("grip"))
                .sends(On::Press, WriterMsg::Menu(id))
                .on(On::Drag, move |event| Some(WriterMsg::Pick(id, event.phase, event.x, event.y)))
        });
        boxed(format!("tv-bl {kind}{lands}{}", if carried { " is-carried-off" } else { "" }))
            .key(id)
            .attr_if(self.hand.is_some() || self.settles, "settles", format!("block/{id}"))
            .attr_if(number.is_some(), "data-number", number.map(|own| format!("{own}.")).unwrap_or_default())
            .attr_if(hint.is_some(), "data-hint", hint.map_or("", |key| self.t(key)))
            .place(Place::Var("--deep", block.deep.to_string()))
            .maybe(grip)
            .all(inside)
    }

    fn code(&self, id: u64, language: &Str, own: &Text) -> Node<WriterMsg> {
        let says = own.says();
        let name = LANGUAGES.iter().find(|(own, _)| **own == **language).map_or(&**language, |(_, name)| self.t(name));
        let head = boxed("tv-code-box__head").attr("contenteditable", "false").attr("keeps", "cursor");
        let head = if self.mode == Mode::Write {
            head.child(Button::new(name).small().weight(Weight::Quiet).after("chevron-down").sends(WriterMsg::Languages(id)).key(format!("language/{id}")).attr("aria-haspopup", "menu").attr("tabindex", "-1"))
        } else {
            head.child(text("tv-code-box__name", name))
        };
        let copy: Str = says.as_str().into();
        boxed("tv-code-box")
            .child(head.child(Button::new(self.t("copy")).icon("copy").small().bare().weight(Weight::Quiet).sends(WriterMsg::Copy(copy)).attr("tabindex", "-1")))
            .child(boxed("tv-code").attr("line", "").attr("spellcheck", "false").all(code::parts(language, &says).into_iter().map(|(look, piece)| text(look.class(), piece))).maybe(Self::end(own)))
    }

    fn table(&self, block: &Block, line: usize, wide: usize, head: bool, here: bool) -> Node<WriterMsg> {
        let rows = block.texts.chunks(wide).enumerate().map(|(row, cells)| {
            let is_head = head && row == 0;
            boxed(if is_head { "tv-sums__row is-head" } else { "tv-sums__row" }).attr("role", "row").all(cells.iter().enumerate().map(|(col, own)| {
                self.line("tv-sums__cell", line + row * wide + col, own).attr("role", if is_head { "columnheader" } else { "cell" })
            }))
        });
        let does = |glyph, key: &'static str, message| Button::new(self.t(key)).icon(glyph).bare().small().weight(Weight::Quiet).sends(message).attr("tabindex", "-1");
        let bar = here.then(|| {
            boxed("tv-bl__cells")
                .key("cells-bar")
                .leaves(140)
                .attr("contenteditable", "false")
                .attr("keeps", "cursor")
                .attr("role", "toolbar")
                .attr("aria-label", self.t("note.table"))
                .child(does("layout-rows", "note.row.add", WriterMsg::Cells(Cells::AddRow)))
                .child(does("layout-columns", "note.col.add", WriterMsg::Cells(Cells::AddColumn)))
                .child(does("more", "note.table.more", WriterMsg::CellMenu).key("cells").attr("aria-haspopup", "menu"))
        });
        boxed("tv-bl__table").child(boxed("tv-sums").key("sums").child(boxed("tv-sums__in").attr("role", "table").all(rows))).maybe(bar)
    }

    fn body(&self) -> Node<WriterMsg> {
        let numbers = self.doc.numbers();
        let mut line = 0;
        let blocks: Vec<Node<WriterMsg>> = self
            .doc
            .blocks()
            .iter()
            .enumerate()
            .map(|(nth, block)| {
                let first = line;
                line += block.texts.len();
                self.block(nth, block, first, numbers[nth])
            })
            .collect();
        let writes = self.mode == Mode::Write;
        let place = |at: Caret| format!("{}:{}", at.line, at.at);
        let body = Node::new(Kind::Writing, "tv-writer__body")
            .key("body")
            .attr("contenteditable", if writes { "true" } else { "false" })
            .attr("role", if writes { "textbox" } else { "document" })
            .attr("aria-label", if self.title.is_empty() { self.t("note.untitled").to_owned() } else { self.title.clone() })
            .attr("marks", format!("{},{}", place(self.from), place(self.to)))
            .attr_if(writes, "aria-multiline", "true")
            .on(On::Write, |event| event.write.clone().map(|own| WriterMsg::Write { own, phase: event.phase, touch: event.touch }))
            .on(On::Over, |event| Some(WriterMsg::Over((event.phase == Phase::Move).then_some(event.nth))))
            .all(blocks);
        if !writes {
            return body;
        }
        let slash = matches!(self.open, Some(Open::Slash { .. })) && !self.slash_items().is_empty();
        let shuts = matches!(self.open, Some(Open::Slash { .. })) || self.marked;
        let shape = self.here().map(|block| block.shape.clone()).unwrap_or(Shape::Plain);
        body.on(On::Key, move |event| {
            let key = event.text.to_lowercase();
            if event.command {
                return Some(match (key.as_str(), event.shift) {
                    ("z", false) => WriterMsg::Undo,
                    ("z", true) | ("y", _) => WriterMsg::Redo,
                    ("b", false) => WriterMsg::Look(Look::STRONG),
                    ("i", false) => WriterMsg::Look(Look::SOFT),
                    ("u", false) => WriterMsg::Look(Look::UNDER),
                    ("x", true) => WriterMsg::Look(Look::GONE),
                    ("e", false) => WriterMsg::Look(Look::CODE),
                    ("h", true) => WriterMsg::Look(Look::LIT),
                    ("k", false) => WriterMsg::Link,
                    ("s", false) => WriterMsg::SaveNow,
                    ("enter", _) if matches!(shape, Shape::Task(_)) => WriterMsg::TickHere,
                    _ => return None,
                });
            }
            match key.as_str() {
                "arrowdown" if slash => Some(WriterMsg::Slash(1)),
                "arrowup" if slash => Some(WriterMsg::Slash(-1)),
                "enter" | "tab" if slash => Some(WriterMsg::SlashTake(None)),
                "escape" if shuts => Some(WriterMsg::Shut),
                "arrowup" | "arrowdown" if event.alt && event.shift => Some(WriterMsg::Step(None, key == "arrowdown")),
                "tab" if matches!(shape, Shape::Table { .. }) => Some(WriterMsg::Cell(event.shift)),
                "tab" if shape.is_list() => Some(WriterMsg::Indent(!event.shift)),
                "tab" if matches!(shape, Shape::Code(_)) && !event.shift => Some(WriterMsg::Tabbed),
                _ => None,
            }
        })
    }

    // ---- the bar --------------------------------------------------------------------

    fn does(&self, glyph: &'static str, key: &'static str, on: bool, message: WriterMsg) -> Node<WriterMsg> {
        Button::new(self.t(key)).icon(glyph).bare().small().weight(Weight::Quiet).on(on).sends(message).attr("aria-pressed", if on { "true" } else { "false" }).attr("tabindex", "-1")
    }

    fn look_button(&self, (look, glyph, key, short): (Look, &'static str, &'static str, &'static str)) -> Node<WriterMsg> {
        let button = self.does(glyph, key, self.has(look), WriterMsg::Look(look));
        button.attr("title", format!("{} (Ctrl+{})", self.t(key), short.replace('⇧', "Shift+")))
    }

    fn shape_button(&self, item: Item) -> Node<WriterMsg> {
        let on = matches!((&item.put, self.here()), (Put::Shape(shape), Some(block)) if block.shape.is_like(shape));
        self.does(item.icon, item.name, on, WriterMsg::Put(item.put))
    }

    fn bar(&self) -> Node<WriterMsg> {
        let narrow = self.is_narrow();
        let full = self.wide == 0.0 || self.wide >= FULL;
        let shape = self.here().map(|block| block.shape.clone()).unwrap_or(Shape::Plain);
        let name = shapes().into_iter().find(|item| matches!(&item.put, Put::Shape(own) if own.is_like(&shape))).map_or("note.plain", |item| item.name);
        let line = || boxed("tv-writer__line").attr("aria-hidden", "true");
        let travels = |back: bool| {
            let (glyph, key, off) = if back { ("undo", "note.undo", self.past.is_empty()) } else { ("redo", "note.redo", self.future.is_empty()) };
            Button::new(self.t(key)).icon(glyph).bare().small().weight(Weight::Quiet).off(off).sends(if back { WriterMsg::Undo } else { WriterMsg::Redo }).attr("tabindex", "-1")
        };
        let style = Button::new(self.t(name)).small().weight(Weight::Quiet);
        let style = if narrow { style.icon("type").bare() } else { style };
        let style = style.after("chevron-down").sends(WriterMsg::Shapes).key("shapes").attr("aria-haspopup", "menu").attr("aria-expanded", if self.open == Some(Open::Shapes) { "true" } else { "false" }).attr("tabindex", "-1");
        let mut bar = boxed("tv-writer__bar").attr("role", "toolbar").attr("aria-label", self.t("note.bar")).attr("keeps", "cursor");
        bar = bar.child(travels(true)).maybe((!narrow).then(|| travels(false))).child(line()).child(style).child(line());
        bar = bar.all(LOOKS.into_iter().take(if full { 6 } else if narrow { 2 } else { 3 }).map(|own| self.look_button(own))).child(line());
        let [_, _, _, _, dots, numbers, tasks, quote, _] = shapes();
        let lists = if narrow { vec![dots, tasks] } else if full { vec![dots, numbers, tasks, quote] } else { vec![dots, numbers, tasks] };
        bar = bar.all(lists.into_iter().map(|item| self.shape_button(item))).child(line());
        if !narrow {
            let linked = self.doc.text(self.to.line).is_some_and(|text| text.link_at(self.to.at).is_some());
            bar = bar.child(self.does("link", "note.link", linked, WriterMsg::Link).attr("title", format!("{} (Ctrl+K)", self.t("note.link"))));
        }
        bar = bar.child(self.does("image", "note.picture", false, WriterMsg::Put(Put::Picture)));
        if full {
            bar = bar.child(self.does("table", "note.table", matches!(shape, Shape::Table { .. }), WriterMsg::Put(Put::Table)));
        }
        let more = self.does("more", "note.more", self.open == Some(Open::More), WriterMsg::More).key("more").attr("aria-haspopup", "menu");
        let speak = self.speaks.then(|| self.does("mic", if self.voice.is_some() { "voice.stop" } else { "voice.start" }, self.voice.is_some(), WriterMsg::Speak));
        bar.child(more).child(boxed("tv-space")).maybe(speak)
    }

    /// The bar that comes to what is marked, or to a link.
    fn near(&self) -> Option<Node<WriterMsg>> {
        if self.mode != Mode::Write || self.hand.is_some() || self.open.is_some() {
            return None;
        }
        let float = |class: &'static str| Node::new(Kind::Float, class).attr("at", "caret").attr("side", "above").attr("keeps", "cursor").attr("role", "toolbar").leaves(120);
        if self.marked && self.is_marked() && !self.touch && !self.in_code() {
            let looks = LOOKS.into_iter().map(|own| self.look_button(own));
            return Some(float("tv-pop tv-writer__near").key("near").attr("aria-label", self.t("note.marked")).all(looks).child(boxed("tv-writer__line").attr("aria-hidden", "true")).child(self.does("link", "note.link", false, WriterMsg::Link)));
        }
        let (link, ..) = self.doc.text(self.to.line)?.link_at(self.to.at).filter(|_| !self.is_marked())?;
        let bare = link.trim_start_matches("https://").trim_start_matches("http://").trim_start_matches("mailto:").trim_end_matches('/').to_owned();
        Some(
            float("tv-pop tv-writer__near is-link")
                .key("near-link")
                .attr("aria-label", self.t("note.link"))
                .child(icon("link"))
                .child(Node::new(Kind::Link, "tv-link").attr("href", link).attr("tabindex", "-1").says(bare))
                .child(self.does("edit", "note.link.change", false, WriterMsg::Link))
                .child(self.does("x", "note.link.off", false, WriterMsg::LinkOff)),
        )
    }

    // ---- what opens ----------------------------------------------------------------------

    fn item(&self, item: &Item) -> Node<WriterMsg> {
        parts::item(Some(item.icon), self.t(item.name), "").maybe((!item.hint.is_empty()).then(|| text("tv-key", item.hint).attr("aria-hidden", "true")))
    }

    fn slash_list(&self) -> Option<Node<WriterMsg>> {
        let Some(Open::Slash { nth: now, .. }) = &self.open else { return None };
        let items = self.slash_items();
        let nodes: Vec<Node<WriterMsg>> = items
            .iter()
            .enumerate()
            .map(|(nth, item)| {
                let on = nth == *now;
                let mut node = self.item(item).key(format!("slash/{nth}")).attr("role", "option").attr("aria-selected", if on { "true" } else { "false" }).attr("tabindex", "-1").sends(On::Press, WriterMsg::SlashTake(Some(nth)));
                if on {
                    node.class = "tv-item is-near".into();
                }
                node
            })
            .collect();
        (!nodes.is_empty()).then(|| {
            Node::new(Kind::Float, "tv-pop tv-pop--menu tv-writer__slash").key("slash").attr("at", "caret").attr("keeps", "cursor").attr("role", "listbox").attr("aria-label", self.t("note.insert")).leaves(120).all(nodes)
        })
    }

    fn over(&self) -> Option<Node<WriterMsg>> {
        let menu = |anchor: Key| {
            let anchor = match anchor {
                Key::Name(name) => name,
                Key::At(at) => at.to_string().into(),
            };
            Node::new(Kind::Overlay, "tv-pop tv-pop--menu").key("over").attr("role", "menu").attr("anchor", anchor).leaves(120).sends(On::Dismiss, WriterMsg::Shut)
        };
        let shape = self.here().map(|block| block.shape.clone()).unwrap_or(Shape::Plain);
        let choose = |item: &Item| {
            let on = matches!(&item.put, Put::Shape(own) if own.is_like(&shape));
            let node = self.item(item).sends(On::Press, if on { WriterMsg::Shut } else { WriterMsg::Put(item.put.clone()) });
            if on { node.maybe(Some(icon("check"))).with_class("tv-item is-on") } else { node }
        };
        let does = |glyph, key: &'static str, message: WriterMsg| parts::item(Some(glyph), self.t(key), "").sends(On::Press, message);
        let line = || boxed("tv-pop__line");
        match self.open.as_ref()? {
            Open::Slash { .. } => None,
            Open::Shapes => Some(menu("shapes".into()).all(shapes().iter().map(choose))),
            Open::More => {
                let (narrow, full) = (self.is_narrow(), self.wide == 0.0 || self.wide >= FULL);
                let mut nodes = Vec::new();
                if narrow {
                    nodes.push(does("redo", "note.redo", WriterMsg::Redo));
                    nodes.push(does("link", "note.link", WriterMsg::Link));
                }
                if !full {
                    nodes.extend(LOOKS.into_iter().skip(if narrow { 2 } else { 3 }).map(|(look, glyph, key, _)| {
                        let on = self.has(look);
                        does(glyph, key, WriterMsg::Look(look)).maybe(on.then(|| icon("check"))).with_class(if on { "tv-item is-on" } else { "tv-item" })
                    }));
                    nodes.push(line());
                    nodes.push(does("table", "note.table", WriterMsg::Put(Put::Table)));
                }
                nodes.push(does("code", "note.code", WriterMsg::Put(Put::Shape(Shape::Code("".into())))));
                nodes.push(does("minus", "note.rule", WriterMsg::Put(Put::Rule)));
                nodes.push(line());
                if shape.is_list() {
                    nodes.push(does("indent", "note.deeper", WriterMsg::Indent(true)));
                    nodes.push(does("outdent", "note.higher", WriterMsg::Indent(false)));
                }
                nodes.push(does("arrow-up", "note.up", WriterMsg::Step(None, false)));
                nodes.push(does("arrow-down", "note.down", WriterMsg::Step(None, true)));
                Some(menu("more".into()).all(nodes))
            }
            Open::Block(id) => {
                let id = *id;
                let nth = self.doc.nth(id)?;
                let flows = self.doc.blocks()[nth].shape.flows();
                let turns: Vec<Node<WriterMsg>> = if flows {
                    std::iter::once(text("tv-pop__label", self.t("note.turn"))).chain(shapes().iter().map(choose)).chain([line()]).collect()
                } else {
                    Vec::new()
                };
                Some(
                    menu(format!("grip/{id}").into())
                        .all(turns)
                        .maybe((nth > 0).then(|| does("arrow-up", "note.up", WriterMsg::Step(Some(id), false))))
                        .maybe((nth + 1 < self.doc.blocks().len()).then(|| does("arrow-down", "note.down", WriterMsg::Step(Some(id), true))))
                        .child(does("copy", "note.double", WriterMsg::Double(id)))
                        .child(does("trash", "remove", WriterMsg::Remove(id)).with_class("tv-item is-danger")),
                )
            }
            Open::Languages(id) => {
                let id = *id;
                let now = match &self.doc.blocks()[self.doc.nth(id)?].shape {
                    Shape::Code(language) => language.clone(),
                    _ => return None,
                };
                Some(menu(format!("language/{id}").into()).all(LANGUAGES.iter().map(|(own, name)| {
                    let on = **own == *now;
                    parts::item(None, self.t(name), if on { "is-on" } else { "" }).maybe(on.then(|| icon("check"))).sends(On::Press, WriterMsg::Language(id, (*own).into()))
                })))
            }
            Open::Cells => {
                let head = matches!(shape, Shape::Table { head: true, .. });
                Some(
                    menu("cells".into())
                        .attr("side", "end")
                        .child(does("table", "note.table.head", WriterMsg::Cells(Cells::Head)).maybe(head.then(|| icon("check"))).with_class(if head { "tv-item is-on" } else { "tv-item" }))
                        .child(line())
                        .child(does("layout-rows", "note.row.off", WriterMsg::Cells(Cells::DropRow)))
                        .child(does("layout-columns", "note.col.off", WriterMsg::Cells(Cells::DropColumn)))
                        .child(does("trash", "note.table.off", WriterMsg::Remove(self.this())).with_class("tv-item is-danger")),
                )
            }
            Open::Link { address, had } => {
                let can = Self::address(address).is_some();
                let field = parts::Field::new(self.t("note.link.address"), address.as_str()).hint("https://").icon("link").node(Some("address"), |says| WriterMsg::Address(says.to_owned()), None);
                Some(
                    Node::new(Kind::Overlay, "tv-pop tv-pop--field")
                        .key("link")
                        .attr("role", "dialog")
                        .attr("aria-label", self.t("note.link"))
                        .attr("at", "caret")
                        .leaves(120)
                        .sends(On::Dismiss, WriterMsg::Shut)
                        .on(On::Key, |event| (event.text == "Enter").then_some(WriterMsg::LinkDone))
                        .child(boxed("tv-pop__head").child(text("tv-pop__title", self.t("note.link"))))
                        .child(field)
                        .child(
                            boxed("tv-writer__does")
                                .maybe(had.then(|| Button::new(self.t("note.link.off")).small().weight(Weight::Quiet).sends(WriterMsg::LinkOff)))
                                .child(boxed("tv-space"))
                                .child(Button::new(self.t("cancel")).small().weight(Weight::Quiet).sends(WriterMsg::Shut))
                                .child(Button::new(self.t("save")).small().weight(Weight::Main).off(!can).sends(WriterMsg::LinkDone)),
                        ),
                )
            }
        }
    }

    // ---- everything -------------------------------------------------------------------------

    fn foot(&self) -> Node<WriterMsg> {
        let minutes = self.words.div_ceil(READS).max(1);
        let words = self.locale.count("note.words", self.words);
        let says = if self.words == 0 || self.is_narrow() { words } else { format!("{words} · {}", self.locale.with("note.reads", &[&minutes.to_string()])) };
        let (tone, kept): (Tone, Str) = match &self.kept {
            Kept::Quiet => (Tone::Plain, "".into()),
            Kept::Changed => (Tone::Plain, self.t("note.changed").into()),
            Kept::Saving => (Tone::Accent, self.t("note.saving").into()),
            Kept::Saved => (Tone::Good, self.t("note.saved").into()),
            Kept::Failed(_) => (Tone::Bad, self.t("note.failed").into()),
        };
        let failed = match &self.kept {
            Kept::Failed(why) => Some(why.clone()),
            _ => None,
        };
        let modes = [(Mode::Write, "edit", "note.write"), (Mode::Marks, "hash", "note.marks"), (Mode::Read, "eye", "note.read")];
        let narrow = self.is_narrow();
        let modes = modes.into_iter().map(|(mode, glyph, key)| (narrow.then_some(glyph), if narrow { "".into() } else { self.t(key).into() }, mode == self.mode, WriterMsg::Mode(mode)));
        let mut modes = parts::switcher(self.t("note.view").into(), modes);
        for (node, key) in modes.children.iter_mut().zip(["note.write", "note.marks", "note.read"]) {
            node.attrs.push(("aria-label", self.t(key).into()));
        }
        boxed("tv-writer__foot")
            .child(text("tv-writer__count", says))
            .child(boxed("tv-writer__kept").attr("role", "status").maybe((!kept.is_empty()).then(|| parts::state(tone, kept).key(tone.name()))).maybe(failed.map(|why| Button::new(self.t("note.again")).small().weight(Weight::Quiet).sends(WriterMsg::SaveNow).attr("title", why))))
            .child(modes)
    }

    pub(super) fn draw(&self) -> Node<WriterMsg> {
        let title = Node::new(Kind::Field, "tv-writer__title")
            .key("title")
            .attr("value", self.title.as_str())
            .attr("placeholder", self.t("note.untitled"))
            .attr("aria-label", self.t("note.title"))
            .attr_if(self.mode == Mode::Read, "readonly", "")
            .on(On::Input, |event| Some(WriterMsg::Title(event.text.clone())))
            .on(On::Key, |event| matches!(event.text.as_str(), "Enter" | "ArrowDown").then_some(WriterMsg::Begin));
        let sheet = boxed("tv-writer__sheet").child(title).child(if self.mode == Mode::Marks {
            let area = Node::new(Kind::Area, "tv-writer__source").key("source").attr("value", self.source.as_str()).attr("aria-label", self.t("note.marks")).attr("spellcheck", "false").on(On::Input, |event| Some(WriterMsg::Source(event.text.clone())));
            boxed("tv-writer__grows").key("marks").attr("data-grows", self.source.as_str()).child(area)
        } else {
            self.body()
        });
        let bar = boxed(if self.mode == Mode::Write { "tv-writer__top" } else { "tv-writer__top is-shut" }).attr_if(self.mode != Mode::Write, "inert", "").child(boxed("tv-writer__clip").child(self.bar()));
        let ghost = self.hand.as_ref().and_then(|hand| {
            let block = &self.doc.blocks()[self.doc.nth(hand.id)?];
            let says: String = block.texts.iter().map(Text::says).find(|says| !says.trim().is_empty()).unwrap_or_default().chars().take(60).collect();
            let glyph = match &block.shape {
                Shape::Table { .. } => "table",
                Shape::Picture { .. } => "image",
                Shape::Rule => "minus",
                own => shapes().into_iter().find(|item| matches!(&item.put, Put::Shape(shape) if shape.is_like(own))).map_or("type", |item| item.icon),
            };
            Some(Node::new(Kind::Float, "tv-carried").key("carried").place(Place::X(hand.x)).place(Place::Y(hand.y)).child(boxed("tv-writer__ghost").child(icon(glyph)).child(text("", if says.is_empty() { self.t("note.block").to_owned() } else { says }))))
        });
        // A picture chosen in any of the lists comes through this one.
        let pick = taking(Node::new(Kind::Button, "tv-writer__pick").key("picture").attr("tabindex", "-1").attr("aria-hidden", "true"), &self.wants, WriterMsg::Held, WriterMsg::Take);
        let class = format!("tv-writer{}{}{}", if self.is_narrow() { " is-narrow" } else { "" }, if self.held { " is-over" } else { "" }, if self.hand.is_some() { " is-carrying" } else { "" });
        let class = if self.mode == Mode::Read { format!("{class} is-read") } else { class };
        taking(boxed(class), &self.wants, WriterMsg::Held, WriterMsg::Take)
            .key("note")
            .attr("avoids", "keyboard")
            .on(On::Resize, |event| Some(WriterMsg::Wide(event.width)))
            .child(bar)
            .maybe(self.voice.as_ref().map(|voice| boxed("tv-writer__voice").key("voice").leaves(200).child(voice.view(WriterMsg::Voice))))
            .child(boxed("tv-writer__page").key("page").child(sheet))
            .child(self.foot())
            .child(pick)
            .maybe(self.near())
            .maybe(self.slash_list())
            .maybe(self.over())
            .maybe(ghost)
    }
}
