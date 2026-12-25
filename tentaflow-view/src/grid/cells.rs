// =============================================================================
// File: tentaflow-view/src/grid/cells.rs
// Purpose: One value of one row: how it is drawn, and how it is changed in place.
// =============================================================================

use crate::data::{Facets, Field, FieldKind, Line, Record, Right, Tone, Value};
use crate::form::right_items;
use crate::node::{boxed, icon, text, Kind, Node, On, Place, Str};
use crate::parts;

use super::{tone_of, Column, Grid, Look, Msg, OpenPopup, Role, View};

/// Picture of a field in the head of its column and in the list of fields.
pub(super) fn field_icon(field: &Field) -> &'static str {
    match field.kind {
        FieldKind::Text | FieldKind::Long => "type",
        FieldKind::Secret | FieldKind::Right(_) => "key",
        FieldKind::Number { .. } | FieldKind::Bytes => "hash",
        FieldKind::Time { .. } => "calendar",
        FieldKind::Length => "clock",
        FieldKind::Bool => "check-square",
        FieldKind::Choice(_) | FieldKind::Tags => "tag",
        FieldKind::Person => "user",
        FieldKind::File(_) => "file",
    }
}

pub(super) fn is_right(field: &Field, look: &Look) -> bool {
    field.kind.is_number() && !matches!(look, Look::Span { .. } | Look::Bar | Look::Of { .. })
}

/// A choice that says how things are gets a dot, a kind gets a square.
fn says_state(tone: Tone) -> bool {
    !matches!(tone, Tone::Data(_))
}

impl Grid {
    pub(super) fn cell(&self, line: &Line, record: &Record, column: &Column, place: usize) -> Node<Msg> {
        let Some(field) = self.feed.field(&column.field) else { return boxed("tv-td") };
        let value = self.value(record, &column.field);
        let active = self.active == Some((line.at, place));
        let editing = self.edit.as_ref().is_some_and(|edit| edit.id == record.id && edit.field == column.field);
        let refused = self.refused.as_ref().filter(|refused| refused.id == record.id && refused.field == column.field);
        let waits = self.pending.contains(&(record.id.clone(), column.field.clone()));
        let title = place == 0 && (self.feed.can().tree || self.options.detail || self.options.icon.is_some());

        let mut class = String::from("tv-td");
        for (on, name) in [
            (is_right(field, &column.look), " is-right"),
            (matches!(field.kind, FieldKind::Right(_)), " is-middle"),
            (column.role == Role::Title, " is-title"),
            (active, " is-active"),
            (editing, " is-editing"),
            (waits, " is-waiting"),
            (refused.is_some(), " is-refused"),
            (self.is_pinned(self.shown()[place], place), " is-pinned"),
        ] {
            if on {
                class.push_str(name);
            }
        }
        let (at, id) = (line.at, format!("tv-c{}-{place}", line.at));
        let mut cell = boxed(class)
            .attr("role", if place == 0 { "rowheader" } else { "gridcell" })
            .attr_if(active, "id", id)
            .on(On::Press, move |event| Some(Msg::Press { line: at, column: Some(place), shift: event.shift, command: event.command }))
            .on(On::Double, move |_| Some(Msg::Double { line: at, column: Some(place) }));
        if self.is_pinned(self.shown()[place], place) {
            cell = cell.place(Place::Var("--left", format!("var(--l{place})")));
        }
        if let Some(wide) = (place == 0 && title && !editing).then(|| self.runs_on(record)).flatten() {
            cell = cell.place(Place::Var("--on", format!("{wide}px")));
        }
        if editing {
            return cell.child(self.editor(line, field, &value));
        }
        if title {
            cell = cell.all(self.branch(line, record));
        }
        if let (true, Some(name)) = (place == 0, self.options.icon.clone()) {
            cell = cell.maybe(self.row_icon(record, &name, "is-small"));
        }
        cell = cell.child(self.drawn(line, record, column, field, &value));
        if record.fixed && place == 0 {
            cell = cell.child(boxed("tv-lock").attr("aria-label", self.locale.t("refused.fixed")).attr("title", self.locale.t("refused.fixed")).child(icon("lock")));
        }
        if let Some(refused) = refused {
            cell = cell.child(boxed("tv-says is-wrong").attr("role", "alert").child(icon("alert")).child(text("", refused.says.clone())));
        }
        if waits {
            cell = cell.child(parts::spinner());
        }
        cell
    }

    /// How far a title may go over the column beside, which has nothing to say.
    fn runs_on(&self, record: &Record) -> Option<f64> {
        let next = &self.columns[*self.shown().get(1)?];
        (next.blank && self.value(record, &next.field).is_missing()).then(|| self.widths()[1])
    }

    /// Lines of the tree and the arrow that opens the branch.
    pub(super) fn branch(&self, line: &Line, record: &Record) -> Vec<Node<Msg>> {
        let at = line.at;
        let tree = self.feed.can().tree;
        let mut nodes = Vec::new();
        if self.options.sections {
            return nodes;
        }
        if tree {
            for level in 0..line.depth {
                let last = level + 1 == line.depth;
                let more = line.more.get(level + 1).copied().unwrap_or(false);
                nodes.push(boxed(match (last, more) {
                    (true, true) => "tv-rail is-turn is-on",
                    (true, false) => "tv-rail is-turn",
                    (false, true) => "tv-rail is-on",
                    (false, false) => "tv-rail",
                }));
            }
        }
        let opens = if tree { record.has_children } else { self.options.detail };
        let open = if tree { line.open } else { self.details.iter().any(|detail| detail.id == record.id) };
        if opens {
            let label = self.locale.t(if open { "close" } else { "open" });
            nodes.push(
                Node::new(Kind::Button, if open { "tv-turn is-open" } else { "tv-turn" })
                    .attr("aria-label", label)
                    .attr("tabindex", "-1")
                    .child(icon("chevron-right"))
                    .sends(On::Press, Msg::Turn(at)),
            );
        } else if tree || self.options.detail {
            nodes.push(boxed(if line.depth > 0 { "tv-turn is-leaf is-tied" } else { "tv-turn is-leaf" }));
        }
        nodes
    }

    /// A number and a bar: its part of the greatest number of the column, or of
    /// the `limit`, where being close to it is a warning.
    pub(super) fn bar_of(&self, says: Str, field: &Field, value: &Value, limit: Option<f64>) -> Node<Msg> {
        let most = match self.feed.known_facets(&field.id) {
            Some(Facets::Spread { to, .. }) => *to,
            _ => 0.0,
        };
        let whole = limit.unwrap_or(most);
        let share = if whole > 0.0 { value.number().unwrap_or(0.0) / whole } else { 0.0 };
        let tone = if limit.is_some() && share >= 1.0 { Tone::Bad } else if limit.is_some() && share >= 0.8 { Tone::Warn } else { Tone::Data(1) };
        // Bars of a column begin at one place, however long their numbers are.
        let longest = if self.view == View::Table { self.locale.bare(field, &Value::Number(most)).chars().count() } else { 0 };
        boxed("tv-bar")
            .attr("data-tone", tone.name())
            .place(Place::Var("--says", format!("{longest}ch")))
            .child(text("tv-bar__says", says))
            .child(boxed("tv-bar__way").child(boxed("tv-bar__fill").place(share_of("--share", share.clamp(0.0, 1.0)))))
    }

    pub(super) fn row_icon(&self, record: &Record, name: &str, class: &'static str) -> Option<Node<Msg>> {
        let field = self.feed.field(name)?;
        let value = self.value(record, name);
        let choice = field.choice(value.text()?)?;
        Some(parts::tile(choice.icon?, choice.tone, class))
    }

    pub(super) fn drawn(&self, line: &Line, record: &Record, column: &Column, field: &Field, value: &Value) -> Node<Msg> {
        let table = self.view == View::Table;
        let says = if table { self.locale.bare(field, value) } else { self.locale.brief(field, value) };
        if value.is_missing() && !matches!(field.kind, FieldKind::Right(_)) {
            return text("tv-none", if column.blank { "" } else { self.locale.t("missing") });
        }
        match (&column.look, &field.kind, value) {
            (Look::Own, ..) => Node::new(Kind::Host, "tv-own")
                .attr("slot", "cell")
                .attr("data-field", field.id.clone())
                .attr("data-row", record.id.to_string()),
            (Look::Bar, _, _) => {
                self.bar_of(says, field, value, None)
            }
            (Look::Of { whole }, _, _) => {
                self.bar_of(says, field, value, self.value(record, whole).number())
            }
            (Look::Over { note }, _, _) => {
                let under = self.feed.field(note).map(|field| self.locale.brief(field, &self.value(record, note))).filter(|says| !says.is_empty());
                boxed("tv-words").child(self.found_in(says, "tv-name")).maybe(under.map(|says| self.found_in(says, "tv-note")))
            }
            (Look::Span { from, whole }, _, _) => self.span(line, record, from, *whole, value, says),
            // The picture of the row has its colour already.
            (_, FieldKind::Choice(_), _) if self.options.icon.as_ref() == Some(&field.id) => self.found_in(says, "tv-says-it"),
            (_, FieldKind::Choice(_), Value::Text(name)) => {
                let tone = tone_of(field, name);
                if says_state(tone) { parts::state(tone, says) } else { parts::mark(tone, says) }
            }
            (_, FieldKind::Right(kind), _) => parts::right(*kind, value, self.right_says(*kind, value)),
            (_, FieldKind::Person, _) => boxed("tv-person").child(parts::face(&says)).child(self.found_in(says, "tv-person__name")),
            (_, FieldKind::Tags, Value::Many(tags)) => boxed("tv-tags").all(tags.iter().map(|tag| parts::tag(Tone::Plain, tag.clone()))),
            (_, FieldKind::Bool, Value::Bool(yes)) => {
                boxed(if *yes { "tv-yes is-on" } else { "tv-yes" }).attr("aria-label", says).child(icon(if *yes { "check" } else { "minus" }))
            }
            (Look::Mono, ..) => text("tv-mono", says),
            (Look::Moment, FieldKind::Time { clock }, Value::Time(at)) => text("tv-says-it", self.locale.when(*at, *clock)),
            (Look::When, _, Value::Time(at)) => text("tv-says-it", if line.depth == 0 { self.locale.when(*at, true) } else { self.locale.hour(*at as f64, 1e3) }),
            (_, FieldKind::Time { .. }, _) => text(if table { "tv-mono" } else { "tv-says-it" }, says),
            _ if column.role == Role::Title => self.found_in(says, "tv-name"),
            _ => self.found_in(says, "tv-says-it"),
        }
    }

    /// What the sign of a right means, for the pointer and for a reader.
    fn right_says(&self, _kind: Right, value: &Value) -> Str {
        match (value.text(), value.from()) {
            (Some(right), Some(from)) => self.locale.with("right.from", &[self.locale.right(right), from]).into(),
            (Some(right), None) => self.locale.right(right).into(),
            _ => self.locale.t("right.none").into(),
        }
    }

    /// The words searched for are lit inside the text.
    pub(super) fn found_in(&self, says: Str, class: &'static str) -> Node<Msg> {
        let words = self.feed.search().trim().to_owned();
        let whole = || text(class, says.clone()).attr("title", says.clone());
        if words.is_empty() {
            return whole();
        }
        // The plain form has the same number of letters, so places can be compared.
        let letters: Vec<char> = says.chars().collect();
        let plain: Vec<char> = crate::locale::plain(&says).chars().collect();
        let word: Vec<char> = crate::locale::plain(words.split_whitespace().next().unwrap_or("")).chars().collect();
        if plain.len() != letters.len() || word.is_empty() {
            return whole();
        }
        match plain.windows(word.len()).position(|window| window == word) {
            Some(from) => {
                let part = |a: usize, b: usize| Str::from(letters[a..b].iter().collect::<String>());
                boxed(class)
                    .attr("title", says.clone())
                    .child(text("", part(0, from)))
                    .child(text("tv-found", part(from, from + word.len())))
                    .child(text("", part(from + word.len(), letters.len())))
            }
            None => whole(),
        }
    }

    /// A bar that stands where the thing happened inside its top row, or inside `whole`.
    fn span(&self, line: &Line, record: &Record, from: &str, whole: Option<f64>, value: &Value, says: Str) -> Node<Msg> {
        let top = line.path.first().map_or(record, |top| &**top);
        let length = |record: &Record| {
            let column = self.columns.iter().find(|column| matches!(column.look, Look::Span { .. }));
            column.and_then(|column| self.value(record, &column.field).number()).unwrap_or(0.0)
        };
        let begin = |record: &Record| self.value(record, from).number().unwrap_or(0.0);
        let class = if whole.is_none() && line.depth == 0 { "tv-span is-whole" } else { "tv-span" };
        let zero = if whole.is_some() { 0.0 } else { begin(top) };
        let whole = whole.unwrap_or_else(|| length(top)).max(1.0);
        let start = ((begin(record) - zero) / whole).clamp(0.0, 1.0);
        let share = (value.number().unwrap_or(0.0) / whole).clamp(0.0, 1.0 - start);
        let tone = self.options.icon.as_ref().and_then(|name| {
            let value = self.value(record, name);
            Some(self.feed.field(name)?.choice(value.text()?)?.tone)
        });
        boxed(class)
            .attr("data-tone", tone.unwrap_or(Tone::Data(1)).name())
            .child(text("tv-span__says", says))
            .child(boxed("tv-span__way").child(boxed("tv-span__fill").place(share_of("--from", start)).place(share_of("--share", share))))
    }

    /// The field that takes the place of the value while it is changed.
    fn editor(&self, line: &Line, field: &Field, value: &Value) -> Node<Msg> {
        let Some(edit) = &self.edit else { return boxed("") };
        let at = line.at;
        if let FieldKind::Choice(choices) = &field.kind {
            let menu = Node::new(Kind::Overlay, "tv-pop tv-pop--menu")
                .key("edit")
                .attr("anchor", "edit-at")
                .attr("role", "listbox")
                .attr("aria-label", field.label.clone())
                .sends(On::Dismiss, Msg::EditEnd { save: false, step: None })
                .all(choices.iter().map(|choice| {
                    let on = value.text() == Some(&*choice.value);
                    let (name, picked) = (field.id.clone(), Value::Text(choice.value.clone()));
                    Node::new(Kind::Button, if on { "tv-item is-on" } else { "tv-item" })
                        .attr("role", "option")
                        .attr("aria-selected", if on { "true" } else { "false" })
                        .child(if says_state(choice.tone) { parts::state(choice.tone, choice.label.clone()) } else { parts::mark(choice.tone, choice.label.clone()) })
                        .maybe(on.then(|| icon("check")))
                        .on(On::Press, move |_| Some(Msg::Put { line: at, field: name.clone(), value: picked.clone() }))
                }));
            return boxed("tv-edit is-choice").key("edit-at").child(self.drawn(line, &self.blank(line), &self.plain_column(field), field, value)).child(icon("chevron-down")).child(menu);
        }
        if let FieldKind::Right(kind) = &field.kind {
            let name = field.id.clone();
            let menu = Node::new(Kind::Overlay, "tv-pop tv-pop--menu")
                .key("edit")
                .attr("anchor", "edit-at")
                .attr("role", "listbox")
                .attr("aria-label", field.label.clone())
                .sends(On::Dismiss, Msg::EditEnd { save: false, step: None })
                .all(right_items(&self.locale, *kind, value, true, move |value| Msg::Put { line: at, field: name.clone(), value }));
            return boxed("tv-edit is-right").key("edit-at").child(parts::right(*kind, value, "".into())).child(menu);
        }
        boxed(if edit.wrong.is_some() { "tv-edit is-wrong" } else { "tv-edit" })
            .child(
                Node::new(Kind::Field, "tv-edit__input")
                    .key("edit")
                    .attr("value", edit.text.clone())
                    .attr("aria-label", field.label.clone())
                    .attr_if(field.kind.is_number(), "inputmode", "decimal")
                    .on(On::Input, |event| Some(Msg::EditText(event.text.clone())))
                    .on(On::Blur, |_| Some(Msg::EditEnd { save: true, step: None }))
                    .on(On::Key, |event| {
                        let step = if event.shift { -1 } else { 1 };
                        match event.text.as_str() {
                            "Enter" => Some(Msg::EditEnd { save: true, step: Some((step, 0)) }),
                            "Tab" => Some(Msg::EditEnd { save: true, step: Some((0, step)) }),
                            "Escape" => Some(Msg::EditEnd { save: false, step: Some((0, 0)) }),
                            _ => None,
                        }
                    }),
            )
            .maybe(edit.wrong.clone().map(|says| boxed("tv-says is-wrong").attr("role", "alert").child(icon("alert")).child(text("", says))))
    }

    fn blank(&self, line: &Line) -> Record {
        line.record.as_deref().cloned().unwrap_or_else(|| Record::new(crate::data::Id::Number(0), Vec::new()))
    }

    fn plain_column(&self, field: &Field) -> Column {
        Column::new(&field.id, 0.0)
    }

    pub(super) fn row_menu_button(&self, at: usize) -> Node<Msg> {
        Node::new(Kind::Button, "tv-more")
            .key(super::key_of("m", &at.to_string()))
            .attr("aria-label", self.locale.t("row.menu"))
            .attr("tabindex", "-1")
            .child(icon("more"))
            .on(On::Press, move |event| Some(Msg::Open(OpenPopup::Row { line: at, x: event.x, y: event.y, at_pointer: false })))
    }

    /// Whether the tree lines are drawn in this view.
    pub(super) fn draws_branches(&self) -> bool {
        self.feed.can().tree && self.view != View::Tiles && !self.options.sections
    }

    /// A name of a part, not a row of its own.
    pub(super) fn is_section(&self, line: &Line) -> bool {
        self.options.sections && line.depth == 0
    }
}

pub(super) fn share_of(name: &'static str, share: f64) -> Place {
    Place::Var(name, format!("{:.2}%", share * 100.0))
}
