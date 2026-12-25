// =============================================================================
// File: tentaflow-view/src/grid/cards.rs
// Purpose: The same rows as a list, as tiles standing beside each other, and as
//          a tree of names.
// =============================================================================

use crate::data::{FieldKind, Line, Record};
use crate::node::{boxed, icon, text, Node, On, Place, Str};
use crate::parts;

use super::cells::share_of;
use super::{Column, Grid, Look, Msg, OpenPopup, Role, Select, View, TILE_GAP};

impl Grid {
    pub(super) fn card(&self, line: &Line, y: f64) -> Node<Msg> {
        let at = line.at;
        let holder = super::holder(line);
        let row_height = if self.is_section(line) { self.section_height() } else { self.row_height() };
        let mut card = boxed("tv-card").key(self.slots.of(&holder)).attr("role", "option").attr("aria-rowindex", (at + 1).to_string()).place(Place::Y(y));
        card = match self.view {
            View::Tiles => {
                let many = self.tiles_in_row();
                let room = self.body_width();
                let wide = (room - TILE_GAP * (many - 1) as f64) / many as f64;
                card.place(Place::X(((at % many) as f64 * (wide + TILE_GAP)).round())).place(Place::W(wide.floor())).place(Place::H(self.tile_height()))
            }
            _ => card.place(Place::H(row_height)),
        };
        let Some(record) = &line.record else {
            return card.attr("aria-busy", "true").child(boxed("tv-wait").place(share_of("--share", 0.5)));
        };
        if self.is_section(line) {
            card.class = "tv-card is-section".into();
            return self.on_its_way(card.child(self.found_in(self.title(record), "tv-section")), &holder);
        }
        let picked = self.is_picked(line, record);
        let mut class = String::from("tv-card");
        for (on, name) in [
            (picked, " is-picked"),
            (self.stands.as_ref() == Some(&record.id), " is-told"),
            (self.active.is_some_and(|(line, _)| line == at), " is-here"),
            (record.only_path, " is-path"),
            (record.fixed, " is-fixed"),
            (self.fresh.as_ref() == Some(&record.id), " is-new"),
        ] {
            if on {
                class.push_str(name);
            }
        }
        card.class = class.into();
        card = card
            .attr("id", format!("tv-r{at}"))
            .attr_if(self.options.select != Select::None, "aria-selected", if picked { "true" } else { "false" })
            .on(On::Press, move |event| Some(Msg::Press { line: at, column: None, shift: event.shift, command: event.command }))
            .on(On::Double, move |_| Some(Msg::Double { line: at, column: None }));
        if self.has_row_menu() {
            card = card.on(On::Menu, move |event| Some(Msg::Open(OpenPopup::Row { line: at, x: event.x, y: event.y, at_pointer: true })));
        }
        let card = match self.view {
            View::Tiles => self.tile(card, line, record),
            View::Tree => self.leaf(card, line, record),
            _ => self.listed(card, line, record),
        };
        self.on_its_way(card, &holder)
    }

    pub(super) fn body_width(&self) -> f64 {
        self.width - 2.0 * super::MARGIN
    }

    fn pick_box(&self, line: &Line, record: &Record) -> Option<Node<Msg>> {
        let at = line.at;
        (self.options.select == Select::Many && !(self.options.tops && line.depth > 0))
            .then(|| boxed("tv-pick").child(parts::check(self.is_picked(line, record), false, self.title(record))).on(On::Press, move |event| Some(Msg::Check { line: at, shift: event.shift })))
    }

    fn value_of(&self, line: &Line, record: &Record, column: &Column) -> Option<Node<Msg>> {
        let field = self.feed.field(&column.field)?;
        let value = self.value(record, &column.field);
        (!value.is_missing()).then(|| self.drawn(line, record, column, field, &value))
    }

    fn name(&self, record: &Record) -> Node<Msg> {
        self.found_in(self.title(record), "tv-name")
    }

    /// The line under the title: the note, and on a phone the first facts with it.
    fn note(&self, record: &Record, facts: usize) -> Option<Node<Msg>> {
        // What stands under the title in a table stands under it here too.
        let under = self.by_role(Role::Title).filter_map(|column| match &column.look {
            Look::Over { note } => Some(note),
            _ => None,
        });
        // What has a bar of its own is not said twice.
        let part = self.part_of();
        let barred = |name: &Str| part.is_some_and(|(column, whole)| column.field == *name || whole == name);
        let says: Vec<_> = under
            .chain(self.by_role(Role::Note).map(|column| &column.field))
            .filter_map(|name| Some(self.locale.brief(self.feed.field(name)?, &self.value(record, name))).filter(|says| !says.is_empty()))
            .chain(
                self.by_role(Role::Fact)
                    .filter(|column| !barred(&column.field) && !self.feed.field(&column.field).is_some_and(|field| matches!(field.kind, FieldKind::Right(_))))
                    .take(facts)
                    .filter_map(|column| self.fact_of(record, column)),
            )
            .collect();
        (!says.is_empty()).then(|| self.found_in(says.join(" · ").into(), "tv-note"))
    }

    /// A fact away from its head: a number is said with the name of what it counts.
    fn fact_of(&self, record: &Record, column: &Column) -> Option<Str> {
        let field = self.feed.field(&column.field)?;
        let says = self.locale.brief(field, &self.value(record, &column.field));
        match says.is_empty() {
            true => None,
            false if field.kind.is_number() => Some(format!("{} {says}", field.label).into()),
            false => Some(says),
        }
    }

    /// The column that shows a part of a limit, and the field of the limit.
    pub(super) fn part_of(&self) -> Option<(&Column, &Str)> {
        self.by_role(Role::Fact).find_map(|column| match &column.look {
            Look::Of { whole } => Some((column, whole)),
            _ => None,
        })
    }

    /// On a phone the bar of a limit stands under the words.
    fn part_bar(&self, record: &Record) -> Option<Node<Msg>> {
        let (column, whole) = self.part_of()?;
        let (field, limit) = (self.feed.field(&column.field)?, self.feed.field(whole)?);
        let (value, most) = (self.value(record, &column.field), self.value(record, whole));
        let says = self.locale.with("files.of", &[&self.locale.brief(field, &value), &self.locale.brief(limit, &most)]);
        Some(self.bar_of(says.into(), field, &value, most.number()))
    }

    fn states(&self, line: &Line, record: &Record) -> impl Iterator<Item = Node<Msg>> + '_ {
        let mut nodes: Vec<_> = self.by_role(Role::State).filter_map(|column| self.value_of(line, record, column)).collect();
        nodes.extend(self.rights_of(record));
        if record.fixed {
            nodes.push(boxed("tv-lock").child(icon("lock")));
        }
        nodes.into_iter()
    }

    /// How many of the rights the row has: there is no room for a sign of each.
    fn rights_of(&self, record: &Record) -> Option<Node<Msg>> {
        let rights: Vec<_> = self.feed.fields.iter().filter(|field| matches!(field.kind, FieldKind::Right(_))).map(|field| self.value(record, &field.id)).collect();
        let has = rights.iter().filter(|value| !matches!(value.text(), None | Some("none" | "deny"))).count();
        (!rights.is_empty()).then(|| text("tv-quiet", self.locale.with("right.many", &[&has.to_string(), &rights.len().to_string()])))
    }

    fn picture_of(&self, record: &Record) -> Option<Node<Msg>> {
        self.options.icon.as_ref().and_then(|name| self.row_icon(record, name, ""))
    }

    /// The facts that stand beside the title of a list with their widths: as many
    /// as leave enough room for the title.
    fn facts(&self) -> Vec<(&Column, f64)> {
        let around = 120.0 + self.by_role(Role::State).map(|column| column.width).sum::<f64>();
        let mut left = self.body_width() - around - 240.0;
        self.by_role(Role::Fact)
            .take(4)
            .map(|column| (column, column.width.clamp(88.0, 170.0)))
            .take_while(|(_, wide)| {
                left -= wide + 18.0;
                left >= 0.0
            })
            .collect()
    }

    fn listed(&self, card: Node<Msg>, line: &Line, record: &Record) -> Node<Msg> {
        let narrow = self.narrow();
        let facts = boxed("tv-facts").all(self.facts().into_iter().map(|(column, wide)| {
            let label = self.feed.field(&column.field).map_or_else(|| "".into(), |field| field.label.clone());
            boxed("tv-fact").attr("title", label).place(Place::W(wide)).maybe(self.value_of(line, record, column))
        }));
        card.maybe(self.pick_box(line, record).filter(|_| !narrow || self.picked.count(1) > 0))
            .all(if self.draws_branches() { self.branch(line, record) } else { Vec::new() })
            .maybe(self.picture_of(record))
            .child(boxed("tv-words").child(self.name(record)).maybe(self.note(record, if narrow { 2 } else { 0 })).maybe(if narrow { self.part_bar(record) } else { None }))
            .maybe((!narrow).then_some(facts))
            .child(boxed("tv-states").all(self.states(line, record)))
            .maybe(self.has_row_menu().then(|| self.row_menu_button(line.at)))
    }

    fn tile(&self, card: Node<Msg>, line: &Line, record: &Record) -> Node<Msg> {
        let facts = self.by_role(Role::Fact).take(4).filter_map(|column| {
            let field = self.feed.field(&column.field)?;
            let value = self.value(record, &column.field);
            Some(boxed("tv-pair").child(text("tv-pair__name", field.label.clone())).child(boxed("tv-pair__value").child(self.drawn(line, record, column, field, &value))))
        });
        card.child(
            boxed("tv-tile-top")
                .maybe(self.picture_of(record))
                .maybe(self.pick_box(line, record))
                .child(boxed("tv-words").child(self.name(record)).all(self.states(line, record)))
                .maybe(self.has_row_menu().then(|| self.row_menu_button(line.at))),
        )
        .maybe(self.note(record, 0))
        .child(boxed("tv-pairs").all(facts))
    }

    fn leaf(&self, card: Node<Msg>, line: &Line, record: &Record) -> Node<Msg> {
        // One fact: how long or how big says by itself what it is.
        let first = self.by_role(Role::Fact).next().and_then(|column| {
            let field = self.feed.field(&column.field)?;
            let plain = matches!(field.kind, FieldKind::Length | FieldKind::Bytes);
            if plain { Some(self.locale.brief(field, &self.value(record, &column.field))).filter(|says| !says.is_empty()) } else { self.fact_of(record, column) }
        });
        card.attr("aria-level", (line.depth + 1).to_string())
            .attr_if(record.has_children, "aria-expanded", if line.open { "true" } else { "false" })
            .maybe(self.options.tops.then(|| self.pick_box(line, record).unwrap_or_else(|| boxed("tv-pick is-part"))))
            .all(self.branch(line, record))
            .maybe(self.options.icon.as_ref().and_then(|name| self.row_icon(record, name, "is-small")))
            .child(self.name(record))
            .child(boxed("tv-space"))
            .all(self.states(line, record))
            .maybe(first.map(|says| text("tv-quiet", says)))
            .maybe(self.has_row_menu().then(|| self.row_menu_button(line.at)))
    }
}

