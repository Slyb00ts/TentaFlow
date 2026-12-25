// =============================================================================
// File: tentaflow-view/src/grid/view.rs
// Purpose: The frame of the grid (bar above it, notes under it) and the table.
// =============================================================================

use std::rc::Rc;

use crate::busy;
use crate::data::{Facets, Field, FieldKind, Filter, Right, Test, Tone, Value};
use crate::node::{boxed, icon, text, Kind, Node, On, Phase, Place, Str};
use crate::parts::{self, Button, Weight};

use super::cells::{field_icon, is_right, share_of};
use super::window::{Holder, Window};
use super::{heights, key_of, view_name, Drag, Grid, Msg, OpenPopup, Popup, Rows, Select, View};

/// Under this width the bar has no room for a switch, the search and words on its buttons.
const TIGHT: f64 = 760.0;

impl Grid {
    pub(super) fn draw(&self) -> Node<Msg> {
        let narrow = self.narrow();
        let class = format!("tv-grid is-{}{}{}{}", view_name(self.view), if narrow { " is-narrow" } else { "" }, if self.options.dense { " is-dense" } else { "" }, if self.options.ruled { " is-ruled" } else { "" }) + if self.options.bare { " is-bare" } else { "" };
        boxed(class)
            .maybe(self.bar())
            .maybe(self.chips())
            .child(boxed("tv-frame").child(self.rows()).maybe(self.nothing()))
            .maybe(self.legend())
            .maybe(self.wrong_bar().or_else(|| self.choice_bar()))
            .maybe(self.undo_bar())
            .all(self.popups())
            .maybe(self.form_window())
    }

    // ---- bar ------------------------------------------------------------------

    fn bar(&self) -> Option<Node<Msg>> {
        let options = &self.options;
        let t = |key| self.locale.t(key);
        // The heads of a table are enough to sort it.
        let fields = options.filter || (options.sort && options.views.iter().any(|view| *view != View::Table));
        let (turns, turn) = &options.turns;
        if !(options.search || fields || options.choose || options.views.len() > 1 || self.may_add() || !turns.is_empty()) {
            return None;
        }
        let narrow = self.narrow();
        let mut bar = boxed("tv-bar-top");
        if !turns.is_empty() {
            bar = bar.child(parts::switcher(options.label.clone(), turns.iter().enumerate().map(|(at, (id, says))| (None, says.clone(), at == *turn, Msg::Other(id.clone())))));
        }
        if options.search {
            let typed: Str = self.typed.get(&("".into(), 0)).map_or("", String::as_str).into();
            bar = bar.child(
                parts::Field::new(t("search"), typed)
                    .hint(match self.total_says().filter(|_| narrow) {
                        Some(says) => format!("{}: {says}", t("search")),
                        None => t("search").to_owned(),
                    })
                    .icon("search")
                    .shortcut("/")
                    .node(None, |words| Msg::Search(words.into()), Some(Msg::Search("".into())))
                    .key("search"),
            );
        }
        if fields {
            let on = self.feed.filters().len();
            let mut button = Button::new(t(if options.filter { "filters" } else { "order" })).icon("sliders").on(matches!(self.popup, Some(Popup::Fields)));
            // Next to a switch there is less room for words.
            button.bare = narrow || (!turns.is_empty() && self.width > 0.0 && self.width < TIGHT);
            bar = bar.child(button.sends(Msg::Open(OpenPopup::Fields)).key("b:fields").maybe((on > 0).then(|| text("tv-count", on.to_string()))));
        }
        bar = bar.child(boxed("tv-space")).maybe(self.sum().filter(|_| !narrow));
        if options.views.len() > 1 {
            bar = bar.child(if narrow { self.view_button() } else { self.view_switch() });
        }
        if options.choose && !narrow {
            bar = bar.child(Button::new(t("columns")).icon("columns").bare().weight(Weight::Quiet).on(self.popup == Some(Popup::Columns)).sends(Msg::Open(OpenPopup::Columns)).key("b:columns"));
        }
        if self.may_add() {
            let mut add = Button::new(self.add_says()).icon("plus").weight(Weight::Main);
            add.bare = narrow;
            bar = bar.child(add.sends(Msg::NewRow { under: None }));
        }
        Some(bar)
    }

    /// How many rows there are, in the words of the owner.
    fn total_says(&self) -> Option<String> {
        let tops = self.feed.total().filter(|_| !self.options.uncounted)?;
        let total = if self.options.sections { self.feed.len() - tops } else { tops };
        Some(match &self.options.noun {
            Some(noun) => self.locale.count_of(noun, total),
            None => self.locale.count("rows", total),
        })
    }

    fn sum(&self) -> Option<Node<Msg>> {
        let says = self.total_says()?;
        Some(text("tv-sum", if self.feed.narrowed() { self.locale.with("fits", &[&says]) } else { says }).attr("role", "status"))
    }

    /// "Nowy bucket" says more than "Dodaj".
    pub(super) fn add_says(&self) -> Str {
        self.options.add_says.clone().unwrap_or_else(|| self.locale.t("add").into())
    }

    fn view_icon(view: View) -> &'static str {
        match view {
            View::Table => "table",
            View::List => "list",
            View::Tiles => "grid-2x2",
            View::Tree => "branch",
        }
    }

    pub(super) fn view_label(&self, view: View) -> &'static str {
        self.locale.t(match view {
            View::Table => "view.table",
            View::List => "view.list",
            View::Tiles => "view.tiles",
            View::Tree => "view.tree",
        })
    }

    fn view_switch(&self) -> Node<Msg> {
        boxed("tv-switcher").attr("role", "radiogroup").attr("aria-label", self.locale.t("views")).all(self.options.views.iter().map(|view| {
            let on = *view == self.view;
            Node::new(Kind::Button, if on { "tv-switcher__one is-on" } else { "tv-switcher__one" })
                .attr("role", "radio")
                .attr("aria-checked", if on { "true" } else { "false" })
                .attr("aria-label", self.view_label(*view))
                .attr("title", self.view_label(*view))
                .child(icon(Self::view_icon(*view)))
                .sends(On::Press, Msg::View(*view))
        }))
    }

    fn view_button(&self) -> Node<Msg> {
        Button::new(self.locale.t("views")).icon(Self::view_icon(self.view)).bare().sends(Msg::Open(OpenPopup::Views)).key("b:views")
    }

    /// Filters that are on, each with its own way out.
    fn chips(&self) -> Option<Node<Msg>> {
        let filters = self.feed.filters();
        if filters.is_empty() {
            return None;
        }
        // Without filters the field for searching says it on a phone.
        let total = self.sum().filter(|_| self.narrow());
        let several = filters.len() > 1;
        Some(
            boxed("tv-chips")
                .all(filters.iter().filter_map(|filter| {
                    let field = self.feed.field(&filter.field)?;
                    let name = filter.field.clone();
                    Some(
                        boxed("tv-chip")
                            .key(key_of("f", &filter.field))
                            .child(Node::new(Kind::Button, "tv-chip__open").child(text("tv-chip__name", field.label.clone())).child(text("", self.filter_says(field, filter))).sends(On::Press, Msg::Open(OpenPopup::Field { field: name.clone(), back: false })))
                            .child(Node::new(Kind::Button, "tv-chip__out").attr("aria-label", self.locale.t("filter.off")).child(icon("x")).sends(On::Press, Msg::Narrow { field: name, filter: None })),
                    )
                }))
                .maybe(several.then(|| Button::new(self.locale.t("filters.off")).weight(Weight::Quiet).small().sends(Msg::Widen)))
                .child(boxed("tv-space"))
                .maybe(total),
        )
    }

    pub(super) fn filter_says(&self, field: &Field, filter: &Filter) -> String {
        use crate::data::{FieldKind, Value};
        let show = |n: f64| match field.kind {
            FieldKind::Time { .. } => self.locale.time(n as i64, false),
            _ => self.locale.said(field, n, true),
        };
        let whole = |value: &Value| value.number().map_or_else(|| self.locale.show(field, value).to_string(), show);
        // The unit is said once, at the end.
        let two = |a: f64, b: f64| {
            let (first, last) = (if day_kind(field) { show(a) } else { self.locale.said(field, a, false) }, show(b));
            if a == b || first == last { last } else { self.locale.with("says.between", &[&first, &last]) }
        };
        let day = matches!(field.kind, FieldKind::Time { .. });
        let list = |names: Vec<Str>, except: bool| {
            let more = names.len().saturating_sub(2);
            let first = names[..names.len().min(2)].join(", ");
            let says = if more > 0 { format!("{first} +{more}") } else { first };
            match (names.is_empty(), except) {
                (true, _) => self.locale.t("says.nothing").to_owned(),
                (_, true) => self.locale.with("says.without", &[&says]),
                _ => says,
            }
        };
        let missing = || Str::from(self.locale.t("missing"));
        let name = |value: &Str| if value.is_empty() { missing() } else { field.choice(value).map_or_else(|| value.clone(), |choice| choice.label.clone()) };
        let ranges = |ranges: &[(f64, f64)], none: bool| {
            // Days in a row are said as one range.
            let mut sorted = ranges.to_vec();
            sorted.sort_by(|a, b| a.0.total_cmp(&b.0));
            let mut joined: Vec<(f64, f64)> = Vec::new();
            for (from, to) in sorted {
                match joined.last_mut() {
                    Some(last) if day && from - last.1 <= 7_200_001.0 => last.1 = to,
                    _ => joined.push((from, to)),
                }
            }
            let mut names: Vec<Str> = joined
                .iter()
                .map(|(from, to)| two(*from, *to).into())
                .collect();
            names.extend(none.then(missing));
            names
        };
        match &filter.test {
            Test::Contains(words) => self.locale.with("says.contains", &[words]),
            Test::Lacks(words) => self.locale.with("says.lacks", &[words]),
            Test::Starts(words) => self.locale.with("says.starts", &[words]),
            Test::Ends(words) => self.locale.with("says.ends", &[words]),
            Test::Same(value) => format!("= {}", whole(value)),
            Test::Not(value) => format!("≠ {}", whole(value)),
            Test::Above(n) if day => self.locale.with("says.after", &[&show(*n)]),
            Test::Below(n) if day => self.locale.with("says.before", &[&show(*n)]),
            Test::Above(n) => format!("> {}", show(*n)),
            Test::Below(n) => format!("< {}", show(*n)),
            Test::Between { from: Some(from), to: Some(to) } => two(*from, *to),
            Test::Between { from: Some(from), to: None } => self.locale.with("says.from", &[&show(*from)]),
            Test::Between { from: None, to } => self.locale.with("says.to", &[&show(to.unwrap_or(0.0))]),
            Test::OneOf(values) => list(values.iter().map(name).collect(), false),
            Test::NoneOf(values) => list(values.iter().map(name).collect(), true),
            Test::Within { ranges: own, missing } => list(ranges(own, *missing), false),
            Test::Without { ranges: own, missing } => list(ranges(own, *missing), true),
            Test::Is(yes) => self.locale.t(if *yes { "yes" } else { "no" }).to_owned(),
            Test::Missing => self.locale.t("op.missing").to_owned(),
            Test::Present => self.locale.t("op.present").to_owned(),
        }
    }

    // ---- rows -----------------------------------------------------------------

    fn rows(&self) -> Node<Msg> {
        let table = self.view == View::Table;
        let tree = self.draws_branches();
        let shown = self.shown();
        let mut scroll = boxed("tv-scroll")
            .key("rows")
            .attr("tabindex", "0")
            .attr("role", match (table, tree) {
                (_, true) => "treegrid",
                (true, _) => "grid",
                _ => "listbox",
            })
            .attr("aria-label", self.options.label.clone())
            .attr("aria-rowcount", self.feed.len().to_string())
            .attr_if(table, "aria-colcount", shown.len().to_string())
            .attr_if(self.options.select == Select::Many, "aria-multiselectable", "true")
            .attr_if(self.by_keys, "data-keys", "")
            .on(On::Scroll, |event| Some(Msg::Scrolled { x: event.x, y: event.y }))
            .on(On::Resize, |event| Some(Msg::Sized { width: event.width, height: event.height }))
            .on(On::Key, self.keys());
        if let Some((line, column)) = self.active {
            scroll = scroll.attr("aria-activedescendant", if table { format!("tv-c{line}-{column}") } else { format!("tv-r{line}") });
        }
        if table {
            let widths = self.widths();
            let mut template = String::new();
            let (lead, tail) = (self.lead_width(), self.tail_width());
            if lead > 0.0 {
                template.push_str(&format!("{lead}px "));
            }
            let mut left = lead;
            for (place, wide) in widths.iter().enumerate() {
                template.push_str(&format!("{wide}px "));
                if self.is_pinned(shown[place], place) {
                    scroll = scroll.place(Place::Var(LEFT[place.min(LEFT.len() - 1)], format!("{left}px")));
                    left += wide;
                }
            }
            if tail > 0.0 {
                template.push_str(&format!("minmax({tail}px, 1fr)"));
            }
            let sum = widths.iter().sum::<f64>() + lead + tail;
            scroll = scroll.place(Place::Var("--cols", template)).place(Place::Var("--wide", format!("{sum}px"))).child(self.head(&shown, &widths));
        }
        // The sheet with the rows is moved by the control and not by the browser,
        // which would move it before there are rows to show there.
        let gone = self.moving.iter().flat_map(|moving| &moving.gone).map(|(line, y)| (line, *y));
        let lines = self.lines.iter().zip(self.places.iter().copied()).chain(gone).map(|(line, y)| (line, self.window.drawn(y)));
        let sheet = boxed("tv-sheet").place(Place::Y(self.window.sheet()));
        let sheet = match self.view {
            View::Table => sheet.all(lines.flat_map(|(line, y)| self.table_row(line, y))),
            _ => sheet.all(lines.map(|(line, y)| self.card(line, y))),
        };
        let mut class = String::from("tv-body");
        for (on, name) in [(self.moving.is_some(), " is-moving"), (self.still, " is-still"), (self.feed.is_old(), " is-old"), (self.edit.is_some() || self.refused.is_some(), " is-said")] {
            if on {
                class.push_str(name);
            }
        }
        let grow = self.moving.as_ref().and_then(|moving| moving.grow.map(|(from, to)| Place::Grow { from, to, nth: moving.serial }));
        let mut body = boxed(class).place(Place::H(Window::canvas(self.full)));
        if let Some(grow) = grow {
            body = body.place(grow);
        }
        if self.options.detail {
            // What a row opens to stays in sight while a wide table is moved sideways. Asking the
            // surface for this width, with a container, leaves a scrolled list too low in Chrome.
            scroll = scroll.place(Place::Var("--seen", format!("{}px", self.width)));
        }
        scroll.place(Place::Var("--head", format!("{}px", self.head_height()))).child(body.child(boxed("tv-window-of-rows").child(sheet)))
    }

    /// What the way of the row to its new place says about it.
    pub(super) fn on_its_way(&self, mut node: Node<Msg>, own: &Holder) -> Node<Msg> {
        let Some(moving) = &self.moving else { return node };
        let mut class = node.class.to_string();
        if moving.over.contains(own) {
            class.push_str(" is-over");
        }
        if moving.gone.iter().any(|(line, _)| super::holder(line) == *own) {
            class.push_str(" is-gone");
        }
        node.class = class.into();
        match moving.slides.get(own) {
            Some(by) => node.place(Place::Slide { by: *by, nth: moving.serial }),
            None => node,
        }
    }

    /// Only the keys that do something here; the others stay with the browser.
    fn keys(&self) -> impl Fn(&crate::node::Event) -> Option<Msg> + 'static {
        let here = self.active.is_some();
        let picked = self.picked.count(self.feed.total().unwrap_or(0)) > 0;
        let (edits, removes, picks) = (self.may_edit() && self.view == View::Table, self.may_remove(), self.options.select);
        move |event| {
            let takes = event.own
                && match event.text.as_str() {
                    "ArrowDown" | "ArrowUp" | "ArrowLeft" | "ArrowRight" | "PageDown" | "PageUp" | "Home" | "End" => !event.alt,
                    "Enter" | "F2" => here,
                    " " => here && picks != Select::None,
                    "Escape" => here || picked,
                    "Delete" | "Backspace" => picked && removes,
                    "a" if event.command => picks == Select::Many,
                    "c" if event.command => here || picked,
                    text => here && edits && !event.command && !event.alt && text.chars().count() == 1,
                };
            takes.then(|| Msg::Key(Rc::new(event.clone())))
        }
    }

    fn head(&self, shown: &[usize], widths: &[f64]) -> Node<Msg> {
        let options = &self.options;
        let total = self.feed.total().unwrap_or(0);
        let chosen = self.picked.count(total);
        let pictures = options.pictures && !self.narrow();
        let mut head = boxed("tv-head").attr("role", "row").place(Place::H(self.head_height()));
        if options.select == Select::Many {
            head = head.child(boxed("tv-lead").child(parts::check(chosen > 0 && chosen == total, chosen > 0 && chosen < total, self.locale.t("pick.all"))).sends(On::Press, Msg::CheckAll));
        }
        for (place, at) in shown.iter().enumerate() {
            let column = &self.columns[*at];
            let Some(field) = self.feed.field(&column.field) else { continue };
            let sort = self.feed.sort().iter().position(|sort| sort.field == column.field);
            let down = sort.is_some_and(|at| self.feed.sort()[at].down);
            let filtered = self.feed.filter(&column.field).is_some();
            let pinned = self.is_pinned(*at, place);
            let last_pinned = pinned && shown.get(place + 1).is_none_or(|next| !self.is_pinned(*next, place + 1));
            let dragged = match &self.drag {
                Some(Drag::Head { field, dx, .. }) if *field == column.field => Some(*dx),
                _ => None,
            };
            let before = matches!(&self.drag, Some(Drag::Head { before: Some(before), .. }) if *before == column.field);
            let (name, sorts) = (column.field.clone(), options.sort);
            let mut class = String::from("tv-th");
            for (on, extra) in [
                (is_right(field, &column.look), " is-right"),
                (matches!(field.kind, FieldKind::Right(_)), " is-middle"),
                (sort.is_some(), " is-sorted"),
                (filtered, " is-filtered"),
                (pinned, " is-pinned"),
                (last_pinned, " is-last-pinned"),
                (dragged.is_some(), " is-dragged"),
                (before, " is-before"),
                (sorts, " can-sort"),
            ] {
                if on {
                    class.push_str(extra);
                }
            }
            // The picture of the kind helps to look through data; where nothing
            // is sorted or narrowed the name is enough.
            let glyph = (options.sort || options.filter).then(|| icon(if filtered { "filter" } else { field_icon(field) }));
            let mut line = boxed("tv-th__line").maybe(glyph).child(text("tv-th__name", field.label.clone())).maybe(unit_of(field).map(|unit| text("tv-th__unit", unit)));
            if sort.is_some() {
                line = line.child(boxed(if down { "tv-th__sort is-down" } else { "tv-th__sort" }).child(icon("arrow-up")));
                if self.feed.sort().len() > 1 {
                    line = line.child(text("tv-th__nth", (sort.unwrap_or(0) + 1).to_string()));
                }
            }
            let mut cell = boxed(class)
                .key(key_of("h", &column.field))
                .attr("role", "columnheader")
                .attr("title", field.label.clone())
                .attr("aria-sort", match (sort, down) {
                    (None, _) => "none",
                    (_, false) => "ascending",
                    (_, true) => "descending",
                })
                .child(line)
                .maybe(pictures.then(|| self.picture(field)));
            if pinned {
                cell = cell.place(Place::Var("--left", format!("var(--l{place})")));
            }
            if let Some(dx) = dragged {
                cell = cell.place(Place::X(dx));
            }
            if sorts {
                let name = name.clone();
                cell = cell.on(On::Press, move |event| Some(Msg::Sort { field: name.clone(), more: event.shift || event.command }));
            }
            if options.filter || options.sort {
                let open = Msg::Open(OpenPopup::Field { field: name.clone(), back: false });
                cell = cell.child(
                    Node::new(Kind::Button, if matches!(&self.popup, Some(Popup::Field { field, back: false }) if *field == name) { "tv-th__menu is-on" } else { "tv-th__menu" })
                        .key(key_of("hm", &name))
                        .attr("aria-label", self.locale.with("column.menu", &[&field.label]))
                        .child(icon("chevron-down"))
                        .sends(On::Press, open.clone()),
                );
                cell = cell.sends(On::Menu, open);
            }
            if options.reorder && !self.narrow() {
                let name = name.clone();
                cell = cell.on(On::Drag, move |event| Some(Msg::Move { field: name.clone(), event: Rc::new(event.clone()) }));
            }
            if options.resize {
                let resized = matches!(&self.drag, Some(Drag::Width { field, .. }) if *field == name);
                let fits = name.clone();
                cell = cell.child(
                    boxed(if resized { "tv-size is-on" } else { "tv-size" })
                        .attr("title", self.locale.t("column.size"))
                        .attr("aria-hidden", "true")
                        .on(On::Drag, move |event| Some(Msg::Resize { field: name.clone(), event: Rc::new(event.clone()) }))
                        .sends(On::Press, Msg::ForgetRefused)
                        .sends(On::Double, Msg::Fit(fits)),
                );
            }
            head = head.child(cell);
        }
        let end = matches!(&self.drag, Some(Drag::Head { before: None, .. }));
        let rest = (self.width - widths.iter().sum::<f64>() - self.lead_width()).max(0.0);
        if self.tail_width() > 0.0 || rest > 1.0 || end {
            head = head.child(boxed(if end { "tv-tail is-before" } else { "tv-tail" }));
        }
        head
    }

    /// What the values of the column look like, small.
    fn picture(&self, field: &Field) -> Node<Msg> {
        let Some(facets) = self.feed.known_facets(&field.id) else { return boxed("tv-picture is-empty") };
        match facets {
            Facets::Spread { .. } => boxed("tv-picture").attr("aria-hidden", "true").all(heights(facets).into_iter().map(|high| boxed("tv-picture__bar").place(share_of("--high", high)))),
            Facets::Choices { counts, .. } => {
                let all: usize = counts.iter().map(|(_, count)| count).sum();
                // Many different texts have no shape worth showing.
                let coloured = counts.iter().any(|(value, _)| field.choice(value).is_some());
                if !coloured || all == 0 {
                    return boxed("tv-picture is-empty");
                }
                boxed("tv-picture is-parts").attr("aria-hidden", "true").all(counts.iter().take(8).map(|(value, count)| {
                    boxed("tv-picture__part").attr("data-tone", field.choice(value).map_or(Tone::Plain, |choice| choice.tone).name()).place(Place::Var("--part", count.to_string()))
                }))
            }
        }
    }

    fn table_row(&self, line: &crate::data::Line, y: f64) -> Vec<Node<Msg>> {
        let shown = self.shown();
        let at = line.at;
        let holder = super::holder(line);
        let row = boxed("tv-row").key(self.slots.of(&holder)).attr("role", "row").attr("aria-rowindex", (at + 1).to_string()).place(Place::Y(y)).place(Place::H(if self.is_section(line) { self.section_height() } else { self.row_height() }));
        let Some(record) = &line.record else {
            return vec![row.attr("aria-busy", "true").maybe((self.lead_width() > 0.0).then(|| boxed("tv-lead"))).all((0..shown.len()).map(|n| boxed("tv-td").child(boxed("tv-wait").place(share_of("--share", 0.4 + 0.12 * ((at + n) % 4) as f64)))))];
        };
        if self.is_section(line) {
            let mut row = row;
            row.class = "tv-row is-section".into();
            return vec![self.on_its_way(row.child(self.found_in(self.title(record), "tv-section")), &holder)];
        }
        let picked = self.is_picked(line, record);
        let mut class = String::from("tv-row");
        for (on, name) in [
            (picked, " is-picked"),
            (self.stands.as_ref() == Some(&record.id), " is-told"),
            (self.active.is_some_and(|(line, _)| line == at), " is-here"),
            (record.only_path, " is-path"),
            (self.fresh.as_ref() == Some(&record.id), " is-new"),
            (at % 2 == 1, " is-odd"),
            (record.fixed, " is-fixed"),
            (line.depth == 0 && self.feed.can().tree, " is-top"),
        ] {
            if on {
                class.push_str(name);
            }
        }
        let mut row = row
            .attr_if(self.options.select != Select::None, "aria-selected", if picked { "true" } else { "false" })
            .attr_if(self.feed.can().tree, "aria-level", (line.depth + 1).to_string())
            .attr_if(record.has_children, "aria-expanded", if line.open { "true" } else { "false" });
        row.class = class.into();
        if self.options.select == Select::Many {
            row = row.child(match self.options.tops && line.depth > 0 {
                true => boxed("tv-lead is-part"),
                false => boxed("tv-lead").child(parts::check(picked, false, self.title(record))).on(On::Press, move |event| Some(Msg::Check { line: at, shift: event.shift })),
            });
        }
        row = row.all(shown.iter().enumerate().map(|(place, column)| self.cell(line, record, &self.columns[*column], place)));
        if self.has_row_menu() {
            row = row
                .child(boxed("tv-tail").child(self.row_menu_button(at)))
                .on(On::Menu, move |event| Some(Msg::Open(OpenPopup::Row { line: at, x: event.x, y: event.y, at_pointer: true })));
        }
        let mut nodes = vec![self.on_its_way(row, &holder)];
        if let Some(detail) = self.details.iter().chain(self.moving.iter().flat_map(|moving| &moving.details)).find(|detail| detail.id == record.id) {
            let id = detail.id.clone();
            nodes.push(self.on_its_way(
                boxed("tv-detail")
                    .key(format!("d:{}", record.id).as_str())
                    .place(Place::Y(y + self.row_height()))
                    .child(Node::new(Kind::Host, "tv-detail__in").attr("slot", "detail").attr("data-row", record.id.to_string()).on(On::Resize, move |event| Some(Msg::DetailSized { id: id.clone(), height: event.height }))),
                &holder,
            ));
        }
        nodes
    }

    // ---- around the rows ------------------------------------------------------

    /// What the signs of the rights mean; drawn once under all of them.
    fn legend(&self) -> Option<Node<Msg>> {
        let has = |right: Right| self.feed.fields.iter().any(|field| field.kind == FieldKind::Right(right));
        let one = |sign: Node<Msg>, says: &str| boxed("tv-signs__one").child(sign).child(text("", says.to_owned()));
        let value = |right: &str| Value::Text(right.into());
        let mut signs = Vec::new();
        if has(Right::Level) {
            for (letter, key) in [("R", "right.read"), ("W", "right.w"), ("D", "right.d")] {
                signs.push(one(boxed("tv-right is-level").attr("data-kind", "has").child(text(if letter == "D" { "is-on is-most" } else { "is-on" }, letter)), self.locale.t(key)));
            }
            signs.push(one(parts::right(Right::Has, &value("deny"), "".into()), self.locale.t("right.none")));
        } else if has(Right::Has) {
            signs.push(one(parts::right(Right::Has, &value("allow"), "".into()), self.locale.t("right.allow")));
            signs.push(one(parts::right(Right::Has, &value("deny"), "".into()), self.locale.t("right.deny")));
        } else {
            return None;
        }
        let taken = if has(Right::Level) { Value::Missing } else { Value::Inherited { value: Rc::new(value("allow")), from: "".into() } };
        signs.push(one(parts::right(Right::Has, &taken, "".into()), self.locale.t("right.inherits")));
        Some(boxed("tv-signs").all(signs))
    }

    fn nothing(&self) -> Option<Node<Msg>> {
        if let (0, Some(why)) = (self.feed.len(), self.feed.wrong()) {
            return Some(busy::failed(&self.locale, self.locale.t("busy.failed").into(), why.clone(), Msg::Retry));
        }
        if self.feed.total()? > 0 {
            return None;
        }
        let narrowed = self.feed.narrowed();
        let t = |key| self.locale.t(key);
        Some(
            boxed("tv-nothing")
                .attr("role", "status")
                .child(boxed("tv-nothing__mark").child(icon(if narrowed { "search" } else { "inbox" })))
                .child(text("tv-nothing__title", t(if narrowed { "nothing.fits" } else { "nothing.here" })))
                .maybe(if narrowed {
                    Some(Button::new(t("filters.off")).sends(Msg::Widen))
                } else {
                    self.may_add().then(|| Button::new(self.add_says()).icon("plus").sends(Msg::NewRow { under: None }))
                }),
        )
    }

    /// What can be done with the chosen rows; it covers the lower edge, nothing moves.
    fn choice_bar(&self) -> Option<Node<Msg>> {
        let count = self.picked.count(self.feed.total().unwrap_or(0));
        if count == 0 || self.options.select != Select::Many || self.options.quiet {
            return None;
        }
        let t = |key| self.locale.t(key);
        let says = match &self.copied {
            // What a server still keeps is not in the clipboard, and that is said.
            Some(copied) if copied.rows < copied.of => self.locale.with("copied.part", &[&self.locale.count("rows", copied.rows), &self.locale.number(copied.of as f64, 0)]),
            Some(copied) => self.locale.with("copied", &[&self.locale.count("rows", copied.rows)]),
            None => self.locale.count("picked", count),
        };
        Some(
            boxed("tv-float")
                .key("float")
                .leaves(140)
                .attr("role", "toolbar")
                .child(text("tv-float__says", says))
                .all(self.options.actions.iter().filter(|action| action.on != Rows::One).map(|action| {
                    let fits = !matches!(action.on, Rows::Just(many) if many != count);
                    Button::new(action.label.clone()).icon(action.icon).small().weight(if action.danger { Weight::Danger } else { Weight::Plain }).off(!fits).sends(Msg::ActPicked(action.id.clone()))
                }))
                .child(Button::new(t("copy")).icon("copy").small().sends(Msg::Copy))
                .maybe(self.may_remove().then(|| Button::new(t("remove")).icon("trash").weight(Weight::Danger).small().sends(Msg::RemovePicked)))
                .child(Button::new(t("pick.none")).icon("x").weight(Weight::Quiet).small().bare().sends(Msg::Unpick)),
        )
    }

    /// The rows that were read stay, and it is said that the others did not come.
    fn wrong_bar(&self) -> Option<Node<Msg>> {
        let why = self.feed.wrong().filter(|_| !self.feed.is_empty())?;
        Some(busy::lost(&self.locale, why.clone(), Msg::Retry))
    }

    fn undo_bar(&self) -> Option<Node<Msg>> {
        let undo = self.undo.as_ref()?;
        Some(
            boxed("tv-float")
                .key("float")
                .leaves(140)
                .attr("role", "status")
                .child(icon("trash"))
                .child(text("tv-float__says", self.locale.with("removed", &[&self.locale.count("rows", undo.ids.len())])))
                .child(Button::new(self.locale.t("undo")).icon("undo").small().sends(Msg::Undo)),
        )
    }
}

fn day_kind(field: &Field) -> bool {
    matches!(field.kind, crate::data::FieldKind::Time { .. })
}

/// Said once in the head, not in every row.
fn unit_of(field: &Field) -> Option<Str> {
    match &field.kind {
        crate::data::FieldKind::Number { unit, .. } if !unit.is_empty() && !unit.contains('|') => Some(unit.clone()),
        _ => None,
    }
}

/// Names of the values with the places of the pinned columns.
const LEFT: [&str; 8] = ["--l0", "--l1", "--l2", "--l3", "--l4", "--l5", "--l6", "--l7"];

/// A brush over the picture of a range: where it began and where it is, 0 to 1.
pub(super) fn brushed(event: &crate::node::Event) -> Option<(f64, f64)> {
    if event.width <= 0.0 || event.phase == Phase::Cancel {
        return None;
    }
    let at = |x: f64| (x / event.width).clamp(0.0, 1.0);
    let (a, b) = (at(event.in_x - event.dx), at(event.in_x));
    Some((a.min(b), a.max(b)))
}
