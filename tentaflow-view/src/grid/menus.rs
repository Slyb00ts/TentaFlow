// =============================================================================
// File: tentaflow-view/src/grid/menus.rs
// Purpose: What opens over the grid: order and filter of a field, the list of
//          fields, the choice of columns, the menu of a row, the form of a row.
// =============================================================================

use std::collections::HashSet;
use std::ops::Range;
use std::rc::Rc;

use crate::data::{Facets, Field, FieldKind, Filter, Test, Value};
use crate::node::{boxed, icon, text, Event, Kind, Node, On, Phase, Str};
use crate::parts::{self, Button, Weight};

use super::cells::{field_icon, share_of};
use super::view::brushed;
use super::{heights, key_of, Asking, Form, Grid, Msg, Op, OpenPopup, Part, Popup};

/// Rows of the list drawn at once; the field above finds the others.
const LISTED: usize = 400;

/// One value of the list and how it is written in a filter.
struct Entry {
    pick: Pick,
    label: Str,
    count: usize,
}

#[derive(Clone, PartialEq)]
enum Pick {
    /// An empty text is a missing value.
    Text(Str),
    Range(f64, f64),
    /// A missing number or time.
    Nothing,
}

impl Pick {
    /// Without a filter everything is chosen, as in a spreadsheet.
    fn is_on(&self, filter: Option<&Test>, named: &HashSet<Str>) -> bool {
        let among = |ranges: &[(f64, f64)], missing: bool| match self {
            Pick::Range(from, to) => ranges.iter().any(|(a, b)| from >= a && to <= b),
            Pick::Nothing => missing,
            Pick::Text(_) => false,
        };
        match (filter, self) {
            (None, _) => true,
            (Some(Test::OneOf(_)), Pick::Text(value)) => named.contains(value),
            (Some(Test::NoneOf(_)), Pick::Text(value)) => !named.contains(value),
            (Some(Test::Within { ranges, missing }), _) => among(ranges, *missing),
            (Some(Test::Without { ranges, missing }), _) => !among(ranges, *missing),
            (Some(Test::Between { from, to }), Pick::Range(a, b)) => from.is_none_or(|from| *a >= from) && to.is_none_or(|to| *b <= to),
            (Some(Test::Missing), Pick::Nothing) => true,
            (Some(Test::Missing), Pick::Text(value)) => value.is_empty(),
            (Some(Test::Present), Pick::Text(value)) => !value.is_empty(),
            (Some(Test::Present), Pick::Range(..)) => true,
            _ => false,
        }
    }

    fn only(&self) -> Test {
        match self {
            Pick::Text(value) => Test::OneOf(Rc::from([value.clone()])),
            Pick::Range(from, to) => Test::Within { ranges: Rc::from([(*from, *to)]), missing: false },
            Pick::Nothing => Test::Missing,
        }
    }

    /// Nothing chosen, for a list of values like this one.
    fn none(&self) -> Test {
        match self {
            Pick::Text(_) => Test::OneOf(Rc::from([])),
            _ => Test::Within { ranges: Rc::from([]), missing: false },
        }
    }
}

/// The filter after some of the entries are turned on or off. The shorter of
/// "only these" and "all but these" is kept, so a new value of the data shows up
/// when almost everything is chosen.
fn turned(all: &[Entry], own: Range<usize>, on: bool, filter: Option<&Test>) -> Option<Test> {
    let named = named(filter);
    let chosen = |at: usize| if own.contains(&at) { on } else { all[at].pick.is_on(filter, &named) };
    let (yes, no): (Vec<usize>, Vec<usize>) = (0..all.len()).partition(|at| chosen(*at));
    if no.is_empty() {
        return None;
    }
    let texts = matches!(all[0].pick, Pick::Text(_));
    let except = no.len() < yes.len();
    let kept = if except { no } else { yes };
    if texts {
        let words: Rc<[Str]> = kept.iter().filter_map(|at| if let Pick::Text(value) = &all[*at].pick { Some(value.clone()) } else { None }).collect();
        return Some(if except { Test::NoneOf(words) } else { Test::OneOf(words) });
    }
    let missing = kept.iter().any(|at| all[*at].pick == Pick::Nothing);
    let ranges = joined(kept.iter().map(|at| &all[*at]));
    Some(if except { Test::Without { ranges, missing } } else { Test::Within { ranges, missing } })
}

/// Texts written in the filter, for looking up thousands of them.
fn named(filter: Option<&Test>) -> HashSet<Str> {
    match filter {
        Some(Test::OneOf(list) | Test::NoneOf(list)) => list.iter().cloned().collect(),
        _ => HashSet::new(),
    }
}

/// Days that follow each other become one range. Numbers stay as they are:
/// between 4 and 5 there may be a 4.5.
fn joined<'a>(entries: impl Iterator<Item = &'a Entry>) -> Rc<[(f64, f64)]> {
    let mut ranges: Vec<(f64, f64)> = entries.filter_map(|entry| if let Pick::Range(from, to) = entry.pick { Some((from, to)) } else { None }).collect();
    ranges.sort_by(|a, b| a.0.total_cmp(&b.0));
    let mut whole: Vec<(f64, f64)> = Vec::new();
    for (from, to) in ranges {
        match whole.last_mut() {
            Some(last) if to > from && from - last.1 <= 1.0 => last.1 = to,
            _ => whole.push((from, to)),
        }
    }
    whole.into()
}

/// What the rows of one list have in common.
struct Listing<'a> {
    field: &'a Field,
    entries: Rc<[Entry]>,
    filter: Option<Rc<Test>>,
    named: HashSet<Str>,
    most: usize,
}

impl Listing<'_> {
    fn is_on(&self, at: usize) -> bool {
        self.entries[at].pick.is_on(self.filter.as_deref(), &self.named)
    }

    /// Worked out when it is pressed: a list may have thousands of days.
    fn turns(&self, own: Range<usize>, on: bool) -> impl Fn(&Event) -> Option<Msg> + 'static {
        let (field, entries, filter) = (self.field.id.clone(), self.entries.clone(), self.filter.clone());
        move |_| Some(Msg::Narrow { field: field.clone(), filter: turned(&entries, own.clone(), on, filter.as_deref()).map(|test| Filter { field: field.clone(), test }) })
    }

    fn only(&self, own: Range<usize>) -> impl Fn(&Event) -> Option<Msg> + 'static {
        let (field, entries) = (self.field.id.clone(), self.entries.clone());
        move |_| {
            let own = &entries[own.clone()];
            let test = if own.len() == 1 { own[0].pick.only() } else { Test::Within { ranges: joined(own.iter()), missing: false } };
            Some(Msg::Narrow { field: field.clone(), filter: Some(Filter { field: field.clone(), test }) })
        }
    }
}

fn one_of(on: bool) -> Node<Msg> {
    Node::new(Kind::Button, if on { "tv-switcher__one is-on" } else { "tv-switcher__one" }).attr("aria-checked", if on { "true" } else { "false" })
}

impl Grid {
    pub(super) fn popups(&self) -> Option<Node<Msg>> {
        let popup = self.popup.as_ref()?;
        let over = |anchor: &str, class: &'static str| {
            Node::new(Kind::Overlay, class).key("popup").leaves(120).attr("anchor", anchor).sends(On::Dismiss, Msg::Close)
        };
        Some(match popup {
            Popup::Field { field, back } => {
                let anchor = if *back { "b:fields".to_owned() } else if self.view == super::View::Table && self.head_has(field) { format!("hm:{field}") } else { format!("f:{field}") };
                let anchor = if !*back && self.view != super::View::Table && self.feed.filter(field).is_none() { "b:fields".to_owned() } else { anchor };
                over(&anchor, "tv-pop tv-pop--field").attr("role", "dialog").all(self.field_panel(field, *back))
            }
            Popup::Fields => over("b:fields", "tv-pop tv-pop--fields").attr("role", "menu").all(self.fields_panel()),
            Popup::Columns => over("b:columns", "tv-pop tv-pop--menu").attr("role", "menu").attr("side", "end").all(self.columns_panel()),
            Popup::Views => over("b:views", "tv-pop tv-pop--menu").attr("role", "menu").attr("side", "end").all(self.options.views.iter().map(|view| {
                let on = *view == self.view;
                parts::item(None, self.view_label(*view), if on { "is-on" } else { "" }).maybe(on.then(|| icon("check"))).sends(On::Press, Msg::View(*view))
            })),
            Popup::Row { line, x, y, at_pointer } => {
                let menu = if *at_pointer {
                    over("", "tv-pop tv-pop--menu").attr("at", format!("{x},{y}"))
                } else {
                    over(&format!("m:{line}"), "tv-pop tv-pop--menu").attr("side", "end")
                };
                menu.attr("role", "menu").all(self.row_panel(*line))
            }
        })
    }

    fn head_has(&self, field: &str) -> bool {
        self.columns.iter().any(|column| column.shown && &*column.field == field)
    }

    // ---- one field ------------------------------------------------------------

    fn field_panel(&self, name: &Str, back: bool) -> Vec<Node<Msg>> {
        let Some(field) = self.feed.field(name) else { return Vec::new() };
        let t = |key| self.locale.t(key);
        let mut nodes = vec![boxed("tv-pop__head")
            .maybe(back.then(|| Button::new(t("back")).icon("chevron-left").bare().small().weight(Weight::Quiet).sends(Msg::Open(OpenPopup::Fields))))
            .maybe((!back).then(|| icon(field_icon(field))))
            .child(text("tv-pop__title", field.label.clone()))
            .maybe(self.feed.filter(name).map(|_| Button::new(t("filter.off")).small().weight(Weight::Quiet).sends(Msg::Narrow { field: name.clone(), filter: None })))];
        if self.options.sort {
            nodes.push(self.sort_switch(field));
        }
        if self.options.filter {
            nodes.push(boxed("tv-pop__part").all(self.filter_panel(field)));
        }
        let column = self.columns.iter().find(|column| column.field == *name);
        if let Some(column) = column.filter(|_| self.view == super::View::Table && !self.narrow()) {
            let mut row = boxed("tv-pop__foot");
            if self.options.reorder {
                row = row.child(Button::new(t(if column.pinned { "column.unpin" } else { "column.pin" })).icon("pin").small().weight(Weight::Quiet).sends(Msg::Pin(name.clone())));
            }
            if self.options.resize {
                row = row.child(Button::new(t("column.fit")).icon("fit").small().weight(Weight::Quiet).sends(Msg::Fit(name.clone())));
            }
            if self.options.choose {
                row = row.child(Button::new(t("column.hide")).icon("eye-off").small().weight(Weight::Quiet).sends(Msg::Show { field: name.clone(), on: false }));
            }
            if !row.children.is_empty() {
                nodes.push(row);
            }
        }
        nodes
    }

    fn sort_switch(&self, field: &Field) -> Node<Msg> {
        let now = self.feed.sort().iter().find(|sort| sort.field == field.id).map(|sort| sort.down);
        let (up, down) = match field.kind {
            FieldKind::Number { .. } | FieldKind::Length | FieldKind::Bytes => ("sort.least", "sort.most"),
            FieldKind::Time { .. } => ("sort.oldest", "sort.newest"),
            _ => ("sort.az", "sort.za"),
        };
        boxed("tv-switcher is-wide").attr("role", "radiogroup").attr("aria-label", self.locale.t("order")).all([(Some(false), up, "arrow-up"), (Some(true), down, "arrow-down")].map(|(way, key, glyph)| {
            let on = now == way;
            Node::new(Kind::Button, if on { "tv-switcher__one is-on" } else { "tv-switcher__one" })
                .attr("role", "radio")
                .attr("aria-checked", if on { "true" } else { "false" })
                .child(icon(glyph))
                .child(text("", self.locale.t(key)))
                .sends(On::Press, Msg::SetSort { field: field.id.clone(), down: if on { None } else { way } })
        }))
    }

    fn filter_panel(&self, field: &Field) -> Vec<Node<Msg>> {
        let t = |key| self.locale.t(key);
        let filter = self.feed.filter(&field.id).map(|filter| &filter.test);
        let name = field.id.clone();
        if field.kind == FieldKind::Bool {
            return vec![boxed("tv-switcher is-wide").all([(None, "all"), (Some(true), "yes"), (Some(false), "no")].map(|(wanted, key)| {
                let on = filter == wanted.map(Test::Is).as_ref();
                let test = wanted.map(|yes| Filter { field: name.clone(), test: Test::Is(yes) });
                one_of(on).child(text("", t(key))).sends(On::Press, Msg::Narrow { field: name.clone(), filter: test })
            }))];
        }
        let Some(facets) = self.feed.known_facets(&field.id) else {
            return vec![boxed("tv-pop__wait").child(parts::spinner())];
        };
        let asking = self.asked(field);
        let entries = self.entries(field, facets);
        let choice = matches!(field.kind, FieldKind::Choice(_));
        // A list of values nobody could go through is not offered.
        let listed = !matches!(facets, Facets::Choices { more: true, .. }) && (choice || (entries.len() > 1 && entries.iter().any(|entry| entry.count > 1)));
        let mut nodes = Vec::new();
        if listed && !choice {
            nodes.push(boxed("tv-switcher is-wide").attr("role", "tablist").all([(false, "ask.sentence", "sliders"), (true, "ask.list", "check-square")].map(|(list, key, glyph)| {
                one_of(asking.list == list).attr("role", "tab").child(icon(glyph)).child(text("", t(key))).sends(On::Press, Msg::AskList(list))
            })));
        }
        if choice || (listed && asking.list) {
            nodes.extend(self.list_panel(field, entries, filter, &asking));
        } else {
            nodes.extend(self.sentence_panel(field, facets, filter, &asking));
        }
        nodes
    }

    // ---- filter as a sentence ---------------------------------------------------

    fn op_label(&self, field: &Field, op: Op) -> &'static str {
        let day = matches!(field.kind, FieldKind::Time { .. });
        self.locale.t(match op {
            Op::Between => "op.between",
            Op::Same if day => "op.on",
            Op::Same => "op.same",
            Op::Not => "op.not",
            Op::Above if day => "op.after",
            Op::Above => "op.above",
            Op::AtLeast => "op.least",
            Op::Below if day => "op.before",
            Op::Below => "op.below",
            Op::AtMost => "op.most",
            Op::Contains => "op.contains",
            Op::Lacks => "op.lacks",
            Op::Starts => "op.starts",
            Op::Ends => "op.ends",
            Op::Missing => "op.missing",
            Op::Present => "op.present",
        })
    }

    fn sentence_panel(&self, field: &Field, facets: &Facets, filter: Option<&Test>, asking: &Asking) -> Vec<Node<Msg>> {
        let t = |key| self.locale.t(key);
        let mut nodes = vec![Node::new(Kind::Button, if asking.choosing { "tv-ask is-open" } else { "tv-ask" })
            .attr("aria-expanded", if asking.choosing { "true" } else { "false" })
            .child(text("tv-ask__label", self.op_label(field, asking.op)))
            .child(icon("chevron-down"))
            .sends(On::Press, Msg::AskOpen)];
        if asking.choosing {
            nodes.push(boxed("tv-ask__list").attr("role", "listbox").all(Op::all(&field.kind).iter().map(|op| {
                let on = *op == asking.op;
                Node::new(Kind::Button, if on { "tv-item is-on" } else { "tv-item" })
                    .attr("role", "option")
                    .attr("aria-selected", if on { "true" } else { "false" })
                    .child(text("tv-item__label", self.op_label(field, *op)))
                    .maybe(on.then(|| icon("check")))
                    .sends(On::Press, Msg::AskOp(*op))
            })));
            return nodes;
        }
        if let Facets::Spread { from, to, step, buckets, .. } = facets {
            if buckets.len() > 1 && asking.op.values() > 0 {
                nodes.push(self.spread(field, (*from, *to, *step), facets));
            }
        }
        if matches!(field.kind, FieldKind::Time { .. }) && asking.op == Op::Between {
            nodes.push(self.quick_times(field, facets, filter));
        }
        let typed = |slot| Str::from(self.typed.get(&(field.id.clone(), slot)).map_or("", String::as_str));
        let fields = asking.op.values();
        if fields > 0 {
            let day = matches!(field.kind, FieldKind::Time { .. });
            nodes.push(boxed(if fields == 2 { "tv-range" } else { "tv-range is-one" }).all((0..fields).map(|slot| {
                let own = field.id.clone();
                let hint = if fields == 2 { t(if slot == 0 { "from" } else { "to" }) } else if day { "2026-12-24" } else { t("value") };
                parts::Field::new(hint, typed(slot)).hint(hint).numeric(field.kind.is_number()).node(None, move |words| Msg::Typed { field: own.clone(), slot, text: words.to_owned() }, None)
            })));
        }
        nodes
    }

    // ---- filter as a list, the way a spreadsheet has it -------------------------

    fn entries(&self, field: &Field, facets: &Facets) -> Vec<Entry> {
        match facets {
            Facets::Choices { counts, missing, .. } => counts
                .iter()
                .map(|(value, count)| Entry { pick: Pick::Text(value.clone()), label: field.choice(value).map_or_else(|| value.clone(), |choice| choice.label.clone()), count: *count })
                .chain((*missing > 0).then(|| Entry { pick: Pick::Text("".into()), label: self.locale.t("missing").into(), count: *missing }))
                .collect(),
            Facets::Spread { values, missing, .. } => {
                let day = matches!(field.kind, FieldKind::Time { .. });
                values
                    .iter()
                    .map(|(from, to, count)| Entry {
                        pick: Pick::Range(*from, *to),
                        label: if day { self.locale.time(*from as i64, false).into() } else { self.locale.show(field, &Value::Number(*from)) },
                        count: *count,
                    })
                    .chain((*missing > 0 && !values.is_empty()).then(|| Entry { pick: Pick::Nothing, label: self.locale.t("missing").into(), count: *missing }))
                    .collect()
            }
        }
    }

    fn list_panel(&self, field: &Field, entries: Vec<Entry>, filter: Option<&Test>, asking: &Asking) -> Vec<Node<Msg>> {
        let t = |key| self.locale.t(key);
        let words = self.typed.get(&(field.id.clone(), 2)).cloned().unwrap_or_default();
        let wanted = crate::locale::plain(words.trim());
        let mut nodes = Vec::new();
        if entries.len() > 8 {
            let own = field.id.clone();
            nodes.push(
                parts::Field::new(t("search"), words)
                    .hint(t("search"))
                    .icon("search")
                    .node(None, move |words| Msg::Typed { field: own.clone(), slot: 2, text: words.to_owned() }, Some(Msg::Typed { field: field.id.clone(), slot: 2, text: String::new() })),
            );
        }
        let most = entries.iter().map(|entry| entry.count).max().unwrap_or(1).max(1);
        let listing = Listing { field, entries: entries.into(), filter: filter.cloned().map(Rc::new), named: named(filter), most };
        let whole = 0..listing.entries.len();
        let on = whole.clone().filter(|at| listing.is_on(*at)).count();
        let every = on == whole.len();
        let mut list = boxed("tv-choices").key(key_of("list", &field.id)).attr("role", "group");
        if wanted.is_empty() {
            // Turning everything off leaves an empty screen, and the next press fills it.
            let next = if every { Some(Filter { field: field.id.clone(), test: listing.entries[0].pick.none() }) } else { None };
            list = list.child(
                Node::new(Kind::Button, "tv-choice is-all")
                    .attr("role", "menuitemcheckbox")
                    .attr("aria-checked", if every { "true" } else if on > 0 { "mixed" } else { "false" })
                    .child(parts::check(every, !every && on > 0, t("pick.all")))
                    .child(text("tv-choice__name", t("pick.all")))
                    .sends(On::Press, Msg::Narrow { field: field.id.clone(), filter: next }),
            );
        }
        if matches!(field.kind, FieldKind::Time { .. }) && wanted.is_empty() {
            let mut rows = Vec::new();
            self.time_rows(&listing, whole, 0, asking, &mut rows);
            list = list.all(rows);
        } else {
            let fits = whole.filter(|at| wanted.is_empty() || crate::locale::plain(&listing.entries[*at].label).contains(&wanted));
            list = list.all(fits.take(LISTED).map(|at| self.entry_row(&listing, at)));
        }
        nodes.push(list);
        nodes
    }

    fn entry_row(&self, listing: &Listing, at: usize) -> Node<Msg> {
        let entry = &listing.entries[at];
        let on = listing.is_on(at);
        let choice = match &entry.pick {
            Pick::Text(value) => listing.field.choice(value),
            _ => None,
        };
        boxed(if on { "tv-choice is-on" } else { "tv-choice" })
            .key(key_of("v", &entry.label))
            .place(share_of("--share", entry.count as f64 / listing.most as f64))
            .child(
                Node::new(Kind::Button, "tv-choice__press")
                    .attr("role", "menuitemcheckbox")
                    .attr("aria-checked", if on { "true" } else { "false" })
                    .child(parts::check(on, false, entry.label.clone()))
                    .child(match choice {
                        Some(choice) => parts::mark(choice.tone, entry.label.clone()),
                        None => text("tv-choice__name", entry.label.clone()),
                    })
                    .on(On::Press, listing.turns(at..at + 1, !on)),
            )
            .child(Node::new(Kind::Button, "tv-choice__only").attr("tabindex", "-1").says(self.locale.t("pick.only")).on(On::Press, listing.only(at..at + 1)))
            .child(text("tv-choice__count", self.locale.about(entry.count as f64)))
    }

    /// Years, months in them and days in those; a short time begins with months.
    fn time_rows(&self, listing: &Listing, days: Range<usize>, level: u8, asking: &Asking, rows: &mut Vec<Node<Msg>>) {
        if level == 2 {
            rows.extend(days.map(|at| self.entry_row(listing, at).attr("data-inner", "2")));
            return;
        }
        let month = |at: usize| match listing.entries[at].pick {
            Pick::Range(from, _) => Some(self.locale.month(from as i64)),
            _ => None,
        };
        let years = level == 0 && {
            let known: Vec<i64> = [days.clone().find_map(month), days.clone().rev().find_map(month)].into_iter().flatten().collect();
            known.len() == 2 && (known[0] - known[1]).abs() >= 18
        };
        let part = |at: usize| month(at).map(|month| if years { Part::Year(month.div_euclid(12)) } else { Part::Month(month) });
        let mut at = days.start;
        while at < days.end {
            let Some(group) = part(at) else {
                rows.push(self.entry_row(listing, at));
                at += 1;
                continue;
            };
            let end = (at..days.end).find(|next| part(*next) != Some(group)).unwrap_or(days.end);
            let open = asking.parts.contains(&group);
            rows.push(self.part_row(listing, group, at..end, open).attr_if(level == 1, "data-inner", "1"));
            if open {
                self.time_rows(listing, at..end, if years { 1 } else { 2 }, asking, rows);
            }
            at = end;
        }
    }

    fn part_row(&self, listing: &Listing, part: Part, own: Range<usize>, open: bool) -> Node<Msg> {
        let on = own.clone().filter(|at| listing.is_on(*at)).count();
        let every = on == own.len();
        let rows: usize = listing.entries[own.clone()].iter().map(|entry| entry.count).sum();
        let label = match part {
            Part::Year(year) => Str::from(year.to_string()),
            Part::Month(month) => self.locale.month_name(month),
        };
        boxed("tv-choice is-part")
            .key(key_of("part", &format!("{part:?}")))
            .child(Node::new(Kind::Button, if open { "tv-turn is-open" } else { "tv-turn" }).attr("aria-label", self.locale.t(if open { "close" } else { "open" })).child(icon("chevron-right")).sends(On::Press, Msg::AskPart(part)))
            .child(
                Node::new(Kind::Button, "tv-choice__press")
                    .attr("role", "menuitemcheckbox")
                    .attr("aria-checked", if every { "true" } else if on > 0 { "mixed" } else { "false" })
                    .child(parts::check(every, !every && on > 0, label.clone()))
                    .child(text("tv-choice__name", label))
                    .on(On::Press, listing.turns(own.clone(), !every)),
            )
            .child(Node::new(Kind::Button, "tv-choice__only").attr("tabindex", "-1").says(self.locale.t("pick.only")).on(On::Press, listing.only(own)))
            .child(text("tv-choice__count", self.locale.about(rows as f64)))
    }

    /// The picture of the range; drawing over it chooses a part.
    fn spread(&self, field: &Field, (from, to, step): (f64, f64, f64), facets: &Facets) -> Node<Msg> {
        let (low, high) = match self.feed.filter(&field.id).map(|filter| &filter.test) {
            Some(Test::Between { from: a, to: b }) => (a.unwrap_or(f64::NEG_INFINITY), b.unwrap_or(f64::INFINITY)),
            Some(Test::Above(limit)) => (*limit, f64::INFINITY),
            Some(Test::Below(limit)) => (f64::NEG_INFINITY, *limit),
            Some(Test::Same(value)) => value.number().map_or((0.0, 0.0), |n| (n, n)),
            _ => (f64::NEG_INFINITY, f64::INFINITY),
        };
        let bars = heights(facets);
        let wide = step * bars.len() as f64;
        // The smallest difference two values of the field can have.
        let unit = match field.kind {
            FieldKind::Number { decimals, .. } => 10f64.powi(-i32::from(decimals)),
            _ => 0.0,
        };
        let name = field.id.clone();
        let whole_day = matches!(field.kind, FieldKind::Time { .. });
        let show = |n: f64| match field.kind {
            FieldKind::Time { .. } => Str::from(self.locale.time(n as i64, false)),
            _ => self.locale.show(field, &Value::Number(n)),
        };
        boxed("tv-spread")
            .child(
                boxed("tv-spread__bars")
                    .attr("title", self.locale.t("spread.hint"))
                    .all(bars.iter().enumerate().map(|(at, high_bar)| {
                        let (a, b) = (from + step * at as f64, from + step * (at + 1) as f64);
                        let on = b - unit * 0.5 > low && a <= high;
                        boxed(if on { "tv-spread__bar is-on" } else { "tv-spread__bar" }).place(share_of("--high", *high_bar))
                    }))
                    .on(On::Drag, move |event| {
                        if event.phase != Phase::End && event.dx.abs() < 3.0 {
                            return None;
                        }
                        let (a, b) = brushed(event)?;
                        let (mut a, mut b) = (from + wide * a, from + wide * b);
                        if event.dx.abs() < 3.0 {
                            // A press chooses the one bar under the pointer.
                            let bar = ((a - from) / step).floor();
                            (a, b) = (from + step * bar, from + step * (bar + 1.0) - unit);
                        }
                        if whole_day {
                            (a, b) = ((a / 86_400_000.0).floor() * 86_400_000.0, (b / 86_400_000.0).ceil() * 86_400_000.0 - 1.0);
                        } else {
                            let unit = unit.max(10f64.powf((to - from).log10().floor() - 2.0));
                            (a, b) = ((a / unit).round() * unit, ((b / unit).round() * unit).min(to));
                        }
                        Some(Msg::Narrow { field: name.clone(), filter: Some(Filter { field: name.clone(), test: Test::Between { from: Some(a), to: Some(b) } }) })
                    }),
            )
            .child(boxed("tv-spread__ends").child(text("", show(from))).child(text("", show(to))))
    }

    /// The last day, week and month of the data.
    fn quick_times(&self, field: &Field, facets: &Facets, filter: Option<&Test>) -> Node<Msg> {
        let Facets::Spread { to, .. } = facets else { return boxed("") };
        let day = 86_400_000.0;
        let end = (*to / day).floor() * day;
        boxed("tv-switcher is-wide").all([(1.0, "time.day"), (7.0, "time.week"), (30.0, "time.month")].map(|(days, key)| {
            let test = Test::Between { from: Some(end - (days - 1.0) * day), to: None };
            let on = filter == Some(&test);
            let next = (!on).then(|| Filter { field: field.id.clone(), test });
            one_of(on).child(text("", self.locale.t(key))).sends(On::Press, Msg::Narrow { field: field.id.clone(), filter: next })
        }))
    }

    // ---- lists ----------------------------------------------------------------

    fn fields_panel(&self) -> Vec<Node<Msg>> {
        let head = boxed("tv-pop__head")
            .child(text("tv-pop__title", self.locale.t(if self.options.filter { "filters" } else { "order" })))
            .maybe(self.feed.narrowed().then(|| Button::new(self.locale.t("filters.off")).small().weight(Weight::Quiet).sends(Msg::Widen)));
        let rows = self.columns.iter().filter_map(|column| {
            let field = self.feed.field(&column.field)?;
            let filter = self.feed.filter(&column.field);
            let sort = self.feed.sort().iter().find(|sort| sort.field == column.field);
            Some(
                Node::new(Kind::Button, if filter.is_some() || sort.is_some() { "tv-item is-set" } else { "tv-item" })
                    .attr("role", "menuitem")
                    .child(icon(field_icon(field)))
                    .child(text("tv-item__label", field.label.clone()))
                    .maybe(filter.map(|filter| text("tv-item__says", self.filter_says(field, filter))))
                    .maybe(sort.map(|sort| icon(if sort.down { "arrow-down" } else { "arrow-up" })))
                    .child(icon("chevron-right"))
                    .sends(On::Press, Msg::Open(OpenPopup::Field { field: column.field.clone(), back: true })),
            )
        });
        std::iter::once(head).chain(rows).collect()
    }

    fn columns_panel(&self) -> Vec<Node<Msg>> {
        let mut nodes = vec![boxed("tv-pop__head").child(text("tv-pop__title", self.locale.t("columns")))];
        nodes.extend(self.columns.iter().filter_map(|column| {
            let field = self.feed.field(&column.field)?;
            Some(
                Node::new(Kind::Button, "tv-item")
                    .attr("role", "menuitemcheckbox")
                    .attr("aria-checked", if column.shown { "true" } else { "false" })
                    .child(icon(if column.pinned { "pin" } else { field_icon(field) }))
                    .child(text("tv-item__label", field.label.clone()))
                    .child(parts::switch(column.shown, field.label.clone()))
                    .sends(On::Press, Msg::Show { field: column.field.clone(), on: !column.shown }),
            )
        }));
        nodes
    }

    fn row_panel(&self, line: usize) -> Vec<Node<Msg>> {
        let Some(record) = self.record(line) else { return Vec::new() };
        let t = |key| self.locale.t(key);
        let mut nodes: Vec<Node<Msg>> = Vec::new();
        for action in self.options.actions.iter().filter(|action| !action.danger) {
            nodes.push(parts::item(Some(action.icon), action.label.clone(), "").sends(On::Press, Msg::Act { action: action.id.clone(), line }));
        }
        if self.options.select == super::Select::Many && self.view != super::View::Table {
            nodes.push(parts::item(Some("check-square"), t("pick.one"), "").sends(On::Press, Msg::Check { line, shift: false }));
        }
        if self.may_edit() {
            nodes.push(parts::item(Some("edit"), t("edit"), "").sends(On::Press, Msg::EditRow(line)));
        }
        if self.may_add() && self.feed.can().tree {
            nodes.push(parts::item(Some("plus"), t("add.under"), "").sends(On::Press, Msg::NewRow { under: Some(record.id.clone()) }));
        }
        let danger: Vec<_> = self.options.actions.iter().filter(|action| action.danger).collect();
        if !nodes.is_empty() && (self.may_remove() || !danger.is_empty()) {
            nodes.push(boxed("tv-pop__line"));
        }
        for action in danger {
            nodes.push(parts::item(Some(action.icon), action.label.clone(), "is-danger").sends(On::Press, Msg::Act { action: action.id.clone(), line }));
        }
        if self.may_remove() {
            nodes.push(parts::item(Some("trash"), t("remove"), "is-danger").sends(On::Press, Msg::Remove(vec![record.id.clone()])));
        }
        nodes
    }

    // ---- form -----------------------------------------------------------------

    pub(super) fn form_window(&self) -> Option<Node<Msg>> {
        let form = self.form.as_ref()?;
        let t = |key| self.locale.t(key);
        let title = if form.id.is_some() { Str::from(t("form.edit")) } else { self.options.add_says.clone().unwrap_or_else(|| t("form.new").into()) };
        let fields: Vec<&Field> = self.feed.fields.iter().filter(|field| field.editable).collect();
        Some(
            Node::new(Kind::Overlay, "tv-window")
                .key("form")
                .leaves(160)
                .attr("role", "dialog")
                .attr("aria-modal", "true")
                .attr("aria-label", title.clone())
                .sends(On::Dismiss, Msg::FormClose)
                .on(On::Key, |event| (event.text == "Enter" && !event.shift).then_some(Msg::FormSave))
                .child(boxed("tv-window__head").child(text("tv-window__title", title)).child(Button::new(t("close")).icon("x").bare().small().weight(Weight::Quiet).sends(Msg::FormClose)))
                .child(
                    boxed("tv-window__body")
                        .maybe(form.refused.clone().map(|says| boxed("tv-note-bad").attr("role", "alert").child(icon("alert")).child(text("", says))))
                        .all(fields.iter().enumerate().map(|(at, field)| self.form_row(form, field, at == 0))),
                )
                .child(
                    boxed("tv-window__foot").child(Button::new(t("cancel")).weight(Weight::Quiet).sends(Msg::FormClose)).child(
                        Button::new(t(if form.id.is_some() { "save" } else { "add" })).weight(Weight::Main).off(form.saving).sends(Msg::FormSave),
                    ),
                ),
        )
    }

    fn form_row(&self, form: &Form, field: &Field, first: bool) -> Node<Msg> {
        let value = form.texts.get(&field.id).cloned().unwrap_or_default();
        let wrong = form.wrong.get(&field.id).cloned();
        let name = field.id.clone();
        let control = match &field.kind {
            FieldKind::Choice(choices) => boxed("tv-options").attr("role", "radiogroup").attr("aria-label", field.label.clone()).all(choices.iter().map(|choice| {
                let on = value == *choice.value;
                Node::new(Kind::Button, if on { "tv-option is-on" } else { "tv-option" })
                    .attr("role", "radio")
                    .attr("aria-checked", if on { "true" } else { "false" })
                    .child(parts::mark(choice.tone, choice.label.clone()))
                    .sends(On::Press, Msg::FormText { field: name.clone(), text: if on && !field.required { String::new() } else { choice.value.to_string() } })
            })),
            FieldKind::Bool => {
                let on = value == self.locale.t("yes");
                Node::new(Kind::Button, "tv-switch-row")
                    .child(parts::switch(on, field.label.clone()))
                    .child(text("", self.locale.t(if on { "yes" } else { "no" })))
                    .sends(On::Press, Msg::FormText { field: name, text: self.locale.t(if on { "no" } else { "yes" }).to_owned() })
            }
            kind => {
                let unit = match kind {
                    FieldKind::Number { unit, .. } => unit.clone(),
                    _ => "".into(),
                };
                let hint = if matches!(kind, FieldKind::Time { .. }) { "2026-12-24 13:58" } else { "" };
                parts::Field::new(field.label.clone(), value)
                    .hint(hint)
                    .numeric(kind.is_number())
                    .wrong(wrong.is_some())
                    .node(first.then_some("form-first"), move |words| Msg::FormText { field: name.clone(), text: words.to_owned() }, None)
                    .maybe((!unit.is_empty()).then(|| text("tv-field__unit", unit)))
            }
        };
        let wide = matches!(field.kind, FieldKind::Choice(_) | FieldKind::Text | FieldKind::Tags);
        boxed(if wide { "tv-form-row is-wide" } else { "tv-form-row" })
            .key(key_of("row", &field.id))
            .child(boxed("tv-label").child(text("", field.label.clone())).maybe((!field.required).then(|| text("tv-label__may", self.locale.t("optional")))))
            .child(control)
            .maybe(wrong.map(|says| boxed("tv-hint is-wrong").attr("role", "alert").child(text("", says))))
    }
}

