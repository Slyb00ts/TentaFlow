// =============================================================================
// File: tentaflow-view/src/grid/mod.rs
// Purpose: The grid. One source of rows shown as a table, a list, tiles or a
//          tree, with only the functions its owner turned on. This file keeps
//          its state and answers its messages; view.rs, cells.rs, cards.rs and
//          menus.rs describe how it looks.
// =============================================================================

mod cards;
mod cells;
mod menus;
#[cfg(test)]
mod tests;
mod view;
mod window;

use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use crate::data::{Answer, Change, Done, Facets, Feed, Field, FieldKind, Filter, Id, Line, Record, Sort, Source, Test, Ticket, Tone, Value};
use crate::form::{Form, FormMsg};
use crate::locale::Locale;
use crate::node::{Event, Key, Node, Phase, Str};
use crate::run::{Control, Cx, Effect};
use window::{around, Holder, Slots, Window};

/// Under this width the grid is on a phone, or in a panel as narrow as one.
const NARROW: f64 = 640.0;
const TILE_GAP: f64 = 10.0;
/// Room around the tiles for the line that shows the keyboard.
const MARGIN: f64 = 2.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum View {
    Table,
    List,
    Tiles,
    /// Names alone, with the branches; the facts of the row stay quiet beside it.
    Tree,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Select {
    #[default]
    None,
    One,
    Many,
}

/// How the values of a column are drawn.
#[derive(Clone, Debug, Default, PartialEq)]
pub enum Look {
    /// From the kind of the field.
    #[default]
    Auto,
    Mono,
    /// Length of a bar next to the number, compared with the biggest value.
    Bar,
    /// The same bar for a limit: `whole` names the field with what may be used.
    Of { whole: Str },
    /// When it began and how long it took, inside the time of its top row, or
    /// inside `whole` counted from 0. `from` names the field with the beginning.
    Span { from: Str, whole: Option<f64> },
    /// A moment as people say it, `dziś 13:57`; inside a branch the hour with its
    /// seconds.
    When,
    /// The same with its day in every branch: when a thing changed, not when it ran.
    Moment,
    /// The value with another field, small, under it.
    Over { note: Str },
    /// The owner draws the cell.
    Own,
}

/// What a column is for a view that does not have columns.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Role {
    Title,
    /// The line under the title.
    Note,
    State,
    #[default]
    Fact,
    /// Only in the table.
    Extra,
}

#[derive(Clone, Debug)]
pub struct Column {
    pub field: Str,
    pub width: f64,
    pub least: f64,
    /// Share in the width that is left over. 0 keeps `width`.
    pub grow: f64,
    pub pinned: bool,
    pub shown: bool,
    pub look: Look,
    pub role: Role,
    /// Says nothing where there is no value.
    pub blank: bool,
    /// Steps aside while there is no room for all.
    pub aside: bool,
}

impl Column {
    pub fn new(field: &str, width: f64) -> Column {
        Column { field: field.into(), width, least: 64.0, grow: 0.0, pinned: false, shown: true, look: Look::Auto, role: Role::Fact, blank: false, aside: false }
    }

    pub fn grow(mut self, share: f64) -> Column {
        self.grow = share;
        self
    }

    pub fn pinned(mut self) -> Column {
        self.pinned = true;
        self
    }

    pub fn hidden(mut self) -> Column {
        self.shown = false;
        self
    }

    pub fn look(mut self, look: Look) -> Column {
        self.look = look;
        self
    }

    pub fn role(mut self, role: Role) -> Column {
        self.role = role;
        self
    }

    pub fn blank(mut self) -> Column {
        self.blank = true;
        self
    }

    pub fn aside(mut self) -> Column {
        self.aside = true;
        self
    }
}

/// Something a person can do with a row, beside what the grid does itself.
#[derive(Clone, Debug)]
pub struct Action {
    pub id: Str,
    pub label: Str,
    pub icon: &'static str,
    pub danger: bool,
    pub on: Rows,
}

/// How many rows an action takes. One row has it in its menu, chosen rows have it
/// in the bar that appears with them.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Rows {
    #[default]
    One,
    /// One, or as many as were chosen.
    Any,
    /// Only that many together: two of them are compared.
    Just(usize),
}

impl Action {
    pub fn new(id: &str, label: &str, icon: &'static str) -> Action {
        Action { id: id.into(), label: label.into(), icon, danger: false, on: Rows::One }
    }

    pub fn danger(mut self) -> Action {
        self.danger = true;
        self
    }

    pub fn on(mut self, on: Rows) -> Action {
        self.on = on;
        self
    }
}

/// Every function is on only when the owner asks for it.
#[derive(Clone, Debug)]
pub struct Options {
    /// Name read out by a screen reader.
    pub label: Str,
    /// The first is shown at the start; a switch appears when there are more.
    pub views: Vec<View>,
    /// The view a phone starts with.
    pub on_phone: Option<View>,
    pub search: bool,
    pub sort: bool,
    pub filter: bool,
    pub resize: bool,
    pub reorder: bool,
    /// A person chooses which columns are shown.
    pub choose: bool,
    pub select: Select,
    pub add: bool,
    pub edit: bool,
    pub remove: bool,
    /// Small pictures of the values in the heads of the columns.
    pub pictures: bool,
    /// A row opens to a place filled by the owner (host slot `detail`).
    pub detail: bool,
    pub dense: bool,
    /// Lines between the columns and every second row a shade lighter.
    pub ruled: bool,
    pub actions: Vec<Action>,
    /// Field whose choice gives the icon next to the title.
    pub icon: Option<Str>,
    /// What the button that adds a row says, `Nowy bucket`; the window has it as its title.
    pub add_says: Option<Str>,
    /// Without a frame of its own: it stands in a card or a window.
    pub bare: bool,
    /// A press on a row that is not in a table opens its window.
    pub press_edits: bool,
    /// The top rows of a tree are names of parts and always open.
    pub sections: bool,
    /// Only top rows are chosen; what is under them are their parts.
    pub tops: bool,
    /// The owner says beside the grid what was chosen and what to do with it.
    pub quiet: bool,
    /// Name of one row in the words of its owner, as forms: `badanie|badania|badań`.
    pub noun: Option<Str>,
    /// How many there are is not said: the top rows are places, and the owner
    /// says at each what is in it.
    pub uncounted: bool,
    /// A switch in front of the search between tables of one kind, with the place
    /// of the present one. The grid emits `turn` with the id; the owner brings the
    /// other table.
    pub turns: (Vec<(Str, Str)>, usize),
}

impl Default for Options {
    fn default() -> Self {
        Options {
            label: "".into(),
            views: vec![View::Table],
            on_phone: None,
            search: false,
            sort: false,
            filter: false,
            resize: false,
            reorder: false,
            choose: false,
            select: Select::None,
            add: false,
            edit: false,
            remove: false,
            pictures: false,
            detail: false,
            dense: false,
            ruled: false,
            actions: Vec::new(),
            icon: None,
            add_says: None,
            bare: false,
            press_edits: false,
            sections: false,
            tops: false,
            quiet: false,
            noun: None,
            uncounted: false,
            turns: (Vec::new(), 0),
        }
    }
}

/// Chosen rows. With `all` the list holds the rows left out.
#[derive(Clone, Debug, Default)]
pub struct Picked {
    all: bool,
    ids: HashSet<Id>,
}

impl Picked {
    pub fn has(&self, id: &Id) -> bool {
        self.all != self.ids.contains(id)
    }

    pub fn count(&self, total: usize) -> usize {
        if self.all { total.saturating_sub(self.ids.len()) } else { self.ids.len() }
    }

    fn set(&mut self, id: &Id, on: bool) {
        if on == self.all {
            self.ids.remove(id);
        } else {
            self.ids.insert(id.clone());
        }
    }

    pub fn ids(&self) -> Option<Vec<Id>> {
        (!self.all).then(|| {
            let mut ids: Vec<Id> = self.ids.iter().cloned().collect();
            ids.sort();
            ids
        })
    }
}

/// The sentence a filter says about a value.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Op {
    Between,
    Same,
    Not,
    Above,
    AtLeast,
    Below,
    AtMost,
    Contains,
    Lacks,
    Starts,
    Ends,
    Missing,
    Present,
}

impl Op {
    fn all(kind: &FieldKind) -> &'static [Op] {
        use Op::*;
        match kind {
            FieldKind::Number { .. } | FieldKind::Length | FieldKind::Bytes => &[Between, Same, Not, Above, AtLeast, Below, AtMost, Missing, Present],
            FieldKind::Time { .. } => &[Between, Same, Below, Above, Missing, Present],
            _ => &[Contains, Lacks, Starts, Ends, Same, Not, Missing, Present],
        }
    }

    /// How many values it needs.
    fn values(self) -> u8 {
        match self {
            Op::Between => 2,
            Op::Missing | Op::Present => 0,
            _ => 1,
        }
    }
}

/// How the filter of a field is being set: by a sentence or from the list.
#[derive(Clone, Debug)]
struct Asking {
    list: bool,
    op: Op,
    /// The choice of the sentence is unfolded.
    choosing: bool,
    /// Years and months opened to what is in them.
    parts: HashSet<Part>,
}

/// A part of the calendar in the list of days. Months are counted from the year 0.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Part {
    Year(i64),
    Month(i64),
}

#[derive(Clone, Debug, PartialEq)]
enum Popup {
    /// Order and filter of one field; `back` returns to the list of fields.
    Field { field: Str, back: bool },
    Fields,
    Columns,
    Row { line: usize, x: f64, y: f64, at_pointer: bool },
    Views,
}

#[derive(Clone, Debug)]
struct Edit {
    id: Id,
    field: Str,
    text: String,
    wrong: Option<Str>,
}

/// The window of a new row, or of one that is there.
#[derive(Clone)]
struct RowForm {
    id: Option<Id>,
    /// What the row was called when the window opened.
    name: Str,
    parent: Option<Id>,
    form: Form,
    refused: Option<Str>,
    saving: bool,
}

#[derive(Clone, Debug)]
struct Refused {
    id: Id,
    field: Str,
    says: Str,
}

#[derive(Clone, Debug)]
struct Undo {
    ids: Vec<Id>,
    serial: u32,
}

/// How many of the chosen rows are in the clipboard.
#[derive(Clone, Debug)]
struct Copied {
    rows: usize,
    of: usize,
    serial: u32,
}

#[derive(Clone, Debug)]
struct Detail {
    id: Id,
    height: f64,
}

/// Rows on their way to new places.
struct Moving {
    serial: u32,
    /// How far from its place a row begins.
    slides: HashMap<Holder, f64>,
    /// Rows that come over the ones that go away or were hidden under them.
    over: HashSet<Holder>,
    /// Rows that are no longer there but still can be seen, and where.
    gone: Vec<(crate::data::Line, f64)>,
    /// What was under the rows that were closed.
    details: Vec<Detail>,
    /// Height of all rows before and after, when the end of them can be seen.
    grow: Option<(f64, f64)>,
}

/// How the rows stood before a change.
struct Was {
    rows: Vec<(crate::data::Line, f64)>,
    details: Vec<Detail>,
    top: f64,
    full: f64,
}

fn holder(line: &crate::data::Line) -> Holder {
    line.record.as_ref().map_or(Holder::Blank(line.at), |record| Holder::Row(record.id.clone()))
}

#[derive(Clone, Debug)]
enum Drag {
    Width { field: Str, width: f64 },
    Head { field: Str, dx: f64, before: Option<Str> },
}

#[derive(Clone, Debug)]
pub enum Msg {
    Sized { width: f64, height: f64 },
    Scrolled { x: f64, y: f64 },
    Data(Ticket, Answer),
    View(View),
    Search(Str),
    SearchNow(u32),
    Sort { field: Str, more: bool },
    SetSort { field: Str, down: Option<bool> },
    Open(OpenPopup),
    Close,
    Narrow { field: Str, filter: Option<Filter> },
    /// Sentence or list.
    AskList(bool),
    AskOp(Op),
    AskOpen,
    AskPart(Part),
    /// Text of a filter, used a moment after the last letter.
    Typed { field: Str, slot: u8, text: String },
    TypedNow(u32),
    Widen,
    Resize { field: Str, event: Rc<Event> },
    Fit(Str),
    Move { field: Str, event: Rc<Event> },
    Show { field: Str, on: bool },
    Pin(Str),
    Press { line: usize, column: Option<usize>, shift: bool, command: bool },
    Check { line: usize, shift: bool },
    CheckAll,
    Unpick,
    Double { line: usize, column: Option<usize> },
    Turn(usize),
    CloseAll,
    Key(Rc<Event>),
    EditText(String),
    EditEnd { save: bool, step: Option<(i32, i32)> },
    Put { line: usize, field: Str, value: Value },
    NewRow { under: Option<Id> },
    EditRow(usize),
    Form(FormMsg),
    FormSave,
    FormClose,
    Remove(Vec<Id>),
    RemovePicked,
    Copy,
    CopiedGone(u32),
    Undo,
    UndoGone(u32),
    Settled(u32),
    /// The same with every chosen row.
    ActPicked(Str),
    /// Another table of the same kind.
    Other(Str),
    Act { action: Str, line: usize },
    DetailSized { id: Id, height: f64 },
    /// Nothing was scrolled for a while.
    Rested(u32),
    ForgetRefused,
    /// Asks once more for the rows that could not be read.
    Retry,
}

#[derive(Clone, Debug)]
pub enum OpenPopup {
    Field { field: Str, back: bool },
    Fields,
    Columns,
    Row { line: usize, x: f64, y: f64, at_pointer: bool },
    Views,
}

pub struct Grid {
    pub locale: Locale,
    pub options: Options,
    pub columns: Vec<Column>,
    feed: Feed,
    view: View,
    /// The person chose the view, so the width of the screen no longer does.
    view_chosen: bool,
    width: f64,
    height: f64,
    left: f64,
    window: Window,
    lines: Vec<crate::data::Line>,
    slots: Slots,
    /// The rows move to new places; for a moment they glide.
    moving: Option<Moving>,
    /// Where the lines stand, and how high all rows are.
    places: Vec<f64>,
    full: f64,
    still: bool,
    rolled: u32,
    /// Cell the keyboard stands on. The column is one of the shown ones.
    active: Option<(usize, usize)>,
    by_keys: bool,
    picked: Picked,
    stands: Option<Id>,
    anchor: Option<usize>,
    /// On the way to a row that is to be shown: what is above it and the row. A
    /// branch is only read when it comes to the screen, one after another.
    sought: Vec<Id>,
    popup: Option<Popup>,
    typed: HashMap<(Str, u8), String>,
    asking: HashMap<Str, Asking>,
    edit: Option<Edit>,
    form: Option<RowForm>,
    pending: HashSet<(Id, Str)>,
    refused: Option<Refused>,
    fresh: Option<Id>,
    undo: Option<Undo>,
    /// What was put in the clipboard a moment ago, for the bar to say so.
    copied: Option<Copied>,
    details: Vec<Detail>,
    /// Lines with the names of parts.
    parts: Vec<usize>,
    drag: Option<Drag>,
    serial: u32,
}

impl Grid {
    pub fn new(source: Rc<dyn Source>, columns: Vec<Column>, options: Options, locale: Locale) -> Grid {
        let view = options.views.first().copied().unwrap_or(View::Table);
        let mut feed = Feed::new(source);
        if options.sections {
            feed.keep_open();
        }
        Grid {
            feed,
            locale,
            columns,
            view,
            options,
            view_chosen: false,
            width: 0.0,
            height: 0.0,
            left: 0.0,
            window: Window::default(),
            lines: Vec::new(),
            slots: Slots::default(),
            moving: None,
            places: Vec::new(),
            full: 0.0,
            still: false,
            rolled: 0,
            active: None,
            by_keys: false,
            picked: Picked::default(),
            stands: None,
            anchor: None,
            sought: Vec::new(),
            popup: None,
            typed: HashMap::new(),
            asking: HashMap::new(),
            edit: None,
            form: None,
            pending: HashSet::new(),
            refused: None,
            fresh: None,
            undo: None,
            copied: None,
            details: Vec::new(),
            parts: Vec::new(),
            drag: None,
            serial: 0,
        }
    }

    pub fn feed(&mut self) -> &mut Feed {
        &mut self.feed
    }

    /// The view a person finds, whatever the width.
    pub fn start_with(&mut self, view: View) {
        self.view = view;
        self.view_chosen = true;
    }

    /// The row the owner tells about beside the grid, chosen or not.
    pub fn stands(&mut self, id: Option<Id>) {
        self.stands = id;
    }

    pub fn choose(&mut self, id: &Id) {
        self.picked = Picked::default();
        self.picked.set(id, true);
    }

    pub fn choose_all(&mut self) {
        self.picked = Picked { all: true, ids: HashSet::new() };
    }

    /// Opens what is `above` a row, from the nearest up, chooses the row and
    /// brings it to the screen, at once or as soon as its branch is read.
    pub fn show(&mut self, above: impl IntoIterator<Item = Id>, id: &Id, cx: &mut Cx<Msg>) {
        let was = self.was();
        self.show_at_first(above, id);
        self.glide(was, cx);
        self.seek(cx);
    }

    /// The same for a grid that is not on the screen yet: it begins at that row.
    pub fn show_at_first(&mut self, above: impl IntoIterator<Item = Id>, id: &Id) {
        self.choose(id);
        self.sought = std::iter::once(id.clone()).chain(above).collect();
        self.sought.reverse();
        self.feed.open_at_first(self.sought[..self.sought.len() - 1].iter().cloned());
    }

    fn seek(&mut self, cx: &mut Cx<Msg>) {
        // Before its rows are drawn the grid is only as high as its heads.
        if self.seen() < self.full.min(2.0 * self.row_height()) || self.height <= 0.0 {
            return;
        }
        while let Some((at, line)) = self.sought.iter().enumerate().rev().find_map(|(at, id)| Some((at, self.feed.line_of(id)?))) {
            self.sought.drain(..=at);
            self.active = Some((line, 0));
            self.reveal(line, None, cx);
            self.arrange();
        }
    }

    pub fn picked(&self) -> &Picked {
        &self.picked
    }

    // ---- geometry -------------------------------------------------------------

    fn narrow(&self) -> bool {
        self.width > 0.0 && self.width < NARROW
    }

    fn row_height(&self) -> f64 {
        match (self.view, self.narrow(), self.options.dense) {
            (View::Table, true, _) => 44.0,
            (View::Table, ..) if self.columns.iter().any(|column| column.shown && matches!(column.look, Look::Over { .. })) => 48.0,
            (View::Table, false, true) => 30.0,
            (View::Table, false, false) => 36.0,
            (View::List, true, _) => if self.part_of().is_some() { 82.0 } else { 62.0 },
            (View::List, false, _) => 54.0,
            (View::Tree, narrow, _) => if narrow { 42.0 } else { 30.0 },
            (View::Tiles, ..) => self.tile_height() + TILE_GAP,
        }
    }

    fn tile_height(&self) -> f64 {
        let facts = self.by_role(Role::Fact).count().min(4).div_ceil(2) as f64;
        let note = self.by_role(Role::Note).next().is_some();
        62.0 + if note { 24.0 } else { 0.0 } + if facts > 0.0 { 8.0 + facts * 38.0 } else { 0.0 }
    }

    fn tiles_in_row(&self) -> usize {
        if self.view != View::Tiles {
            return 1;
        }
        (((self.body_width() + TILE_GAP) / (260.0 + TILE_GAP)) as usize).max(1)
    }

    fn head_height(&self) -> f64 {
        match (self.view, self.options.pictures && !self.narrow()) {
            (View::Table, true) => 66.0,
            (View::Table, false) => 34.0,
            _ => 0.0,
        }
    }

    /// Height taken by open details above `line`.
    fn opened_above(&self, line: usize) -> f64 {
        self.uneven().filter(|(at, _)| *at < line).map(|(_, more)| more).sum()
    }

    /// Lines that are not as high as the others: how much is under an opened row,
    /// how much less the name of a part takes.
    fn uneven(&self) -> impl Iterator<Item = (usize, f64)> + '_ {
        let less = self.section_height() - self.row_height();
        let opened = self.details.iter().filter_map(|detail| Some((self.feed.line_of(&detail.id)?, detail.height)));
        opened.chain(self.parts.iter().map(move |line| (*line, less)))
    }

    fn section_height(&self) -> f64 {
        if self.narrow() { 38.0 } else { 34.0 }
    }

    fn y_of(&self, line: usize) -> f64 {
        (line / self.tiles_in_row()) as f64 * self.row_height() + self.opened_above(line)
    }

    fn full_height(&self) -> f64 {
        let lines = self.feed.len();
        lines.div_ceil(self.tiles_in_row()) as f64 * self.row_height() + self.opened_above(lines) + if self.view == View::Tiles { MARGIN } else { 0.0 }
    }

    fn seen(&self) -> f64 {
        (self.height - self.head_height()).max(1.0)
    }

    fn line_at(&self, y: f64) -> usize {
        let row = self.row_height();
        let mut open: Vec<(usize, f64)> = self.uneven().collect();
        open.sort_by_key(|(line, _)| *line);
        let mut above = 0.0;
        for (line, height) in open {
            let end = (line + 1) as f64 * row + above;
            if y < end.min(end + height) {
                break;
            }
            if y < end + height {
                return line;
            }
            above += height;
        }
        ((y - above) / row).max(0.0) as usize * self.tiles_in_row()
    }

    pub(crate) fn shown(&self) -> Vec<usize> {
        let mut shown: Vec<usize> = (0..self.columns.len()).filter(|at| self.columns[*at].shown).collect();
        // Pinned columns stand first; on a phone only the title stays in place.
        if !self.narrow() {
            shown.sort_by_key(|at| !self.columns[*at].pinned);
        }
        // Without room for all, the last ones that may step aside do.
        let least = |column: &Column| if column.grow > 0.0 { column.width * 0.8 } else { column.width };
        let mut over = shown.iter().map(|at| least(&self.columns[*at])).sum::<f64>() + self.lead_width() + self.tail_width() - self.width;
        while over > 0.0 && self.width > 0.0 {
            let Some(place) = shown.iter().rposition(|at| self.columns[*at].aside) else { break };
            over -= least(&self.columns[shown.remove(place)]);
        }
        shown
    }

    /// Widths on the screen: what is left over goes to the columns that grow.
    fn widths(&self) -> Vec<f64> {
        let shown = self.shown();
        // The arrow that opens the row stands in the first column.
        let own = |place: usize| self.columns[shown[place]].width + if place == 0 && self.options.detail { 24.0 } else { 0.0 };
        let grows = |place: usize| self.columns[shown[place]].grow;
        let places = 0..shown.len();
        let share: f64 = places.clone().map(grows).sum();
        let left = self.width - self.lead_width() - self.tail_width() - places.clone().map(own).sum::<f64>();
        // A column that grows also gives way, when that is enough for all to fit.
        let gives: f64 = places.clone().filter(|place| grows(*place) > 0.0).map(|place| own(place) * 0.4).sum();
        places
            .map(|place| {
                let wide = own(place);
                let more = match grows(place) {
                    grow if grow > 0.0 && left >= 0.0 => left * grow / share,
                    grow if grow > 0.0 && -left <= gives => left * wide * 0.4 / gives,
                    _ => 0.0,
                };
                // The column that stays in place leaves room for the others.
                let most = if place == 0 && self.narrow() && shown.len() > 1 { self.width * 0.5 } else { f64::INFINITY };
                (wide + more).max(self.columns[shown[place]].least).min(most).round()
            })
            .collect()
    }

    /// Room for the boxes that choose rows.
    fn lead_width(&self) -> f64 {
        if self.options.select == Select::Many { if self.narrow() { 44.0 } else { 38.0 } } else { 0.0 }
    }

    fn tail_width(&self) -> f64 {
        if self.has_row_menu() { if self.narrow() { 44.0 } else { 40.0 } } else { 0.0 }
    }

    fn has_row_menu(&self) -> bool {
        self.options.actions.iter().any(|action| !matches!(action.on, Rows::Just(_))) || self.may_remove() || (self.may_edit() && !self.options.press_edits)
    }

    fn may_add(&self) -> bool {
        self.options.add && self.feed.can().add
    }

    fn may_edit(&self) -> bool {
        self.options.edit && self.feed.can().set
    }

    fn may_remove(&self) -> bool {
        self.options.remove && self.feed.can().remove
    }

    fn by_role(&self, role: Role) -> impl Iterator<Item = &Column> {
        self.columns.iter().filter(move |column| column.role == role)
    }

    // ---- rows -----------------------------------------------------------------

    /// Reads and settles what is on the screen; called after every change.
    fn arrange(&mut self) {
        self.details.retain(|detail| self.feed.line_of(&detail.id).is_some());
        let mut range = 0..0;
        for _ in 0..3 {
            let step = self.tiles_in_row();
            let first = self.line_at(self.window.top);
            let last = self.line_at(self.window.top + self.seen()) + step - 1;
            range = around(first, last, 6 * step, self.feed.len().max(1));
            range.start -= range.start % step;
            self.feed.want(range.start, range.end);
            let parts = if self.options.sections { (0..self.feed.len()).filter(|at| self.feed.line(*at).is_some_and(|line| line.depth == 0)).collect() } else { Vec::new() };
            let same = std::mem::replace(&mut self.parts, parts).len() == self.parts.len();
            // The first answer tells how many rows there are.
            if same && range.end <= self.feed.len() && range.end.saturating_sub(range.start) >= (last - first).min(self.feed.len()) {
                break;
            }
        }
        self.lines = self.feed.lines(range.start, range.end);
        self.places = self.lines.iter().map(|line| self.y_of(line.at)).collect();
        self.full = self.full_height();
        if self.options.pictures && self.view == View::Table && !self.narrow() {
            let near = self.feed.can().near;
            for at in self.shown() {
                let field = self.columns[at].field.clone();
                // Texts have no picture; far away they are counted when their list is opened.
                let pictured = self.feed.field(&field).is_some_and(|own| !matches!(own.kind, FieldKind::Text | FieldKind::Long | FieldKind::Person | FieldKind::Tags | FieldKind::Secret | FieldKind::File(_)));
                if near || pictured {
                    self.feed.facets(&field);
                }
            }
        }
        // A bar is as long as its share in the greatest value.
        for at in 0..self.columns.len() {
            if matches!(self.columns[at].look, Look::Bar | Look::Of { .. }) {
                let field = self.columns[at].field.clone();
                self.feed.facets(&field);
            }
        }
        if let Some(Popup::Field { field, .. }) = &self.popup {
            let field = field.clone();
            self.feed.facets(&field);
        }
    }

    /// Every row on the screen gets a drawn one.
    fn settle(&mut self) {
        let mut holders: Vec<Holder> = self.lines.iter().map(holder).collect();
        if let Some(moving) = &mut self.moving {
            moving.gone.retain(|(line, _)| !holders.contains(&holder(line)));
            holders.extend(moving.gone.iter().map(|(line, _)| holder(line)));
        }
        self.slots.settle(&holders, self.moving.is_some());
    }

    fn was(&self) -> Was {
        let gone = self.moving.iter().flat_map(|moving| moving.gone.iter().cloned());
        Was { rows: self.lines.iter().cloned().zip(self.places.iter().copied()).chain(gone).collect(), details: self.details.clone(), top: self.window.top, full: self.full }
    }

    /// After a change of the rows: the ones that stay on the screen glide to
    /// their new places.
    fn glide(&mut self, was: Was, cx: &mut Cx<Msg>) {
        self.arrange();
        let (full, seen, had) = (self.full, self.seen(), self.window.top);
        let y = self.window.go(had, full, seen);
        if self.window.top != had || Window::canvas(full) < full {
            cx.effects.push(Effect::Scroll { key: "rows".into(), x: None, y: Some(y) });
            self.arrange();
        }
        self.slide(was, cx);
    }

    fn slide(&mut self, was: Was, cx: &mut Cx<Msg>) {
        // Further than this a row is off the screen, whatever the screen is.
        let most = self.seen().max(1400.0);
        let old: HashMap<Holder, f64> = was.rows.iter().map(|(line, y)| (holder(line), *y)).collect();
        let stays = self.lines.iter().filter(|line| old.contains_key(&holder(line))).count();
        // Other rows altogether: they change in place, all at once.
        if stays * 2 < self.lines.len().min(old.len()) || old.is_empty() {
            self.moving = None;
            self.hold_still(cx);
            return;
        }
        let shift = self.window.top - was.top;
        let longer = self.full - was.full;
        let (mut slides, mut over) = (HashMap::new(), HashSet::new());
        // Under which rows that are gone the next one was.
        let hidden = |feed: &Feed, line: &crate::data::Line| line.record.as_ref().is_none_or(|record| feed.line_of(&record.id).is_none());
        let after: HashMap<Holder, bool> = was.rows.windows(2).map(|two| (holder(&two[0].0), hidden(&self.feed, &two[1].0))).collect();
        let mut last = shift;
        let mut under = false;
        for (line, y) in self.lines.iter().zip(&self.places) {
            let own = holder(line);
            last = match old.get(&own) {
                Some(before) => {
                    under = after.get(&own).copied().unwrap_or(false);
                    (before - y).clamp(-most, most) + shift
                }
                // It comes from below the ones that were closed.
                None if under && longer < 0.0 => (-longer).min(most) + shift,
                None => last,
            };
            if last.abs() > 0.5 {
                slides.insert(own.clone(), last);
            }
            if (last - shift).abs() > 0.5 {
                over.insert(own);
            }
        }
        let now: HashMap<Holder, f64> = self.lines.iter().map(holder).zip(self.places.iter().copied()).collect();
        let mut gone = Vec::new();
        let (mut moved, mut slid) = (0.0, shift);
        for (line, y) in was.rows {
            let own = holder(&line);
            if let Some(new) = now.get(&own) {
                (moved, slid) = (new - y, slides.get(&own).copied().unwrap_or(0.0));
                continue;
            }
            let Some(record) = &line.record else { continue };
            let (place, slide) = match self.feed.line_of(&record.id) {
                // Pushed out of the screen.
                Some(at) => {
                    let way = (self.y_of(at) - y).clamp(-most, most);
                    over.insert(own.clone());
                    (y + way, shift - way)
                }
                None => (y + moved, slid),
            };
            if slide.abs() > 0.5 {
                slides.insert(own, slide);
            }
            gone.push((line, place));
        }
        self.serial += 1;
        // Only when the end of the rows is seen, the grid is as high as they are.
        let seen = self.seen().min(was.full);
        let grow = (longer.abs() > 0.5 && (was.full <= self.seen() + 1.0 || self.full < seen)).then(|| (seen, self.full.min(seen + most)));
        let details = was.details.into_iter().filter(|old| !self.details.iter().any(|own| own.id == old.id)).collect();
        self.moving = Some(Moving { serial: self.serial, slides, over, gone, details, grow });
        cx.after(280, Msg::Settled(self.serial));
    }

    /// Drawn rows are given to other lines, which must not look like a change of
    /// the lines themselves: until it is over nothing in them moves or lights up.
    fn hold_still(&mut self, cx: &mut Cx<Msg>) {
        self.rolled = self.rolled.wrapping_add(1);
        if !self.still {
            self.still = true;
            cx.after(140, Msg::Rested(self.rolled));
        }
    }

    fn line(&self, at: usize) -> Option<&crate::data::Line> {
        self.lines.iter().find(|line| line.at == at)
    }

    fn record(&self, at: usize) -> Option<Rc<Record>> {
        self.line(at)
            .and_then(|line| line.record.clone())
            .or_else(|| self.feed.line(at).and_then(|line| line.record))
    }

    /// The row of a line that can be chosen.
    fn choice(&self, at: usize) -> Option<Rc<Record>> {
        let line = self.feed.line(at)?;
        if self.options.tops && line.depth > 0 { None } else { line.record }
    }

    fn is_picked(&self, line: &Line, record: &Record) -> bool {
        self.options.select != Select::None && !(self.options.tops && line.depth > 0) && self.picked.has(&record.id)
    }

    fn value(&self, record: &Record, field: &str) -> Value {
        self.feed.column(field).and_then(|at| record.values.get(at).cloned()).unwrap_or_default()
    }

    /// What a person calls the row: the text of its title.
    fn title(&self, record: &Record) -> Str {
        let column = self.by_role(Role::Title).next().or(self.columns.first());
        match column.and_then(|column| self.feed.field(&column.field).map(|field| (column, field))) {
            Some((column, field)) => self.locale.show(field, &self.value(record, &column.field)),
            None => "".into(),
        }
    }

    fn top_of_rows(&mut self, cx: &mut Cx<Msg>) {
        self.window = Window::default();
        cx.effects.push(Effect::Scroll { key: "rows".into(), x: None, y: Some(0.0) });
        self.active = None;
        self.anchor = None;
    }

    /// Scrolls just far enough to show the line, and the column in a table.
    fn reveal(&mut self, line: usize, column: Option<usize>, cx: &mut Cx<Msg>) {
        let (y, row, seen, full) = (self.y_of(line), self.row_height(), self.seen(), self.full_height());
        let top = if y < self.window.top {
            Some(y)
        } else if y + row > self.window.top + seen {
            Some(y + row - seen)
        } else {
            None
        };
        let y = top.map(|top| self.window.go(top, full, seen));
        let mut x = None;
        if let (View::Table, Some(column)) = (self.view, column) {
            let (widths, shown) = (self.widths(), self.shown());
            let pinned = |at: usize| self.is_pinned(shown[at], at);
            if column < shown.len() && !pinned(column) {
                let start: f64 = self.lead_width() + widths[..column].iter().sum::<f64>();
                let kept: f64 = self.lead_width() + (0..column).filter(|at| pinned(*at)).map(|at| widths[at]).sum::<f64>();
                let end = start + widths[column] + self.tail_width();
                if start < self.left + kept {
                    x = Some(start - kept);
                } else if end > self.left + self.width {
                    x = Some(end - self.width);
                }
            }
        }
        if let Some(x) = x {
            self.left = x.max(0.0);
        }
        if x.is_some() || y.is_some() {
            cx.effects.push(Effect::Scroll { key: "rows".into(), x, y });
        }
    }

    /// Stays in place while the rest is scrolled sideways.
    fn is_pinned(&self, column: usize, place: usize) -> bool {
        if self.narrow() { place == 0 } else { self.columns[column].pinned }
    }

    // ---- changes --------------------------------------------------------------

    fn change(&mut self, change: Change, cx: &mut Cx<Msg>) {
        if let Change::Set { id, field, .. } = &change {
            self.pending.insert((id.clone(), field.clone()));
        }
        if let Some(done) = self.feed.apply(change) {
            self.done(done, cx);
        }
    }

    fn done(&mut self, done: Done, cx: &mut Cx<Msg>) {
        let was = self.was();
        match done {
            Done::Saved(change, records) => {
                match &change {
                    // A grid does not put rows into places, and saves its fields one by one.
                    Change::Put { .. } | Change::Edit { .. } => {}
                    Change::Add { .. } => {
                        self.form = None;
                        self.fresh = records.first().map(|record| record.id.clone());
                        self.arrange();
                        if let Some(line) = self.fresh.as_ref().and_then(|id| self.feed.line_of(id)) {
                            self.reveal(line, None, cx);
                            self.active = Some((line, 0));
                        }
                        self.glide(was, cx);
                    }
                    Change::Set { id, field, .. } => {
                        self.pending.remove(&(id.clone(), field.clone()));
                        self.refused = None;
                        if self.pending.is_empty() {
                            self.form = None;
                        }
                    }
                    Change::Remove { ids } => {
                        self.serial += 1;
                        self.undo = Some(Undo { ids: ids.clone(), serial: self.serial });
                        cx.after(8000, Msg::UndoGone(self.serial));
                        self.picked = Picked::default();
                        self.glide(was, cx);
                    }
                    Change::Restore { ids } => {
                        self.undo = None;
                        self.fresh = ids.first().cloned();
                        self.glide(was, cx);
                    }
                }
                cx.emit("changed", vec![("kind".into(), Value::Text(change_name(&change).into()))]);
            }
            Done::Refused(change, says) => {
                let field = match &change {
                    Change::Set { field, .. } => self.feed.field(field),
                    _ => None,
                };
                let says = self.locale.refused(field, &says);
                match change {
                    Change::Set { id, field, .. } => {
                        self.pending.remove(&(id.clone(), field.clone()));
                        if let Some(form) = &mut self.form {
                            form.saving = false;
                            form.form.refuse(&field, says);
                        } else {
                            self.refused = Some(Refused { id, field, says });
                        }
                    }
                    Change::Add { .. } => {
                        if let Some(form) = &mut self.form {
                            form.saving = false;
                            form.refused = Some(says);
                        }
                    }
                    _ => cx.emit("refused", vec![("says".into(), Value::Text(says))]),
                }
            }
        }
    }

    fn tell_picked(&self, cx: &mut Cx<Msg>) {
        let ids = self.picked.ids().unwrap_or_default().iter().map(|id| Str::from(id.to_string())).collect();
        cx.emit("pick", vec![
            ("count".into(), Value::Number(self.picked.count(self.feed.total().unwrap_or(0)) as f64)),
            ("all".into(), Value::Bool(self.picked.all)),
            ("ids".into(), Value::Many(ids)),
        ]);
    }

    fn check(&mut self, line: usize, shift: bool) {
        let Some(record) = self.choice(line) else { return };
        let on = !self.picked.has(&record.id);
        let from = self.anchor.filter(|_| shift).unwrap_or(line);
        for at in from.min(line)..=from.max(line) {
            if let Some(record) = self.choice(at) {
                self.picked.set(&record.id, on || shift);
            }
        }
        self.anchor = Some(line);
    }

    // ---- editing --------------------------------------------------------------

    fn start_edit(&mut self, line: usize, column: usize, first: Option<String>, cx: &mut Cx<Msg>) -> bool {
        let shown = self.shown();
        let Some(at) = shown.get(column).copied() else { return false };
        let name = self.columns[at].field.clone();
        let (Some(field), Some(record)) = (self.feed.field(&name).cloned(), self.record(line)) else { return false };
        if !self.may_edit() || !field.editable || record.fixed || self.view != View::Table {
            return false;
        }
        let value = self.value(&record, &name);
        self.active = Some((line, column));
        self.refused = None;
        if field.kind == FieldKind::Bool {
            self.change(Change::Set { id: record.id.clone(), field: name, value: Value::Bool(value != Value::Bool(true)) }, cx);
            return true;
        }
        let select = first.is_none();
        self.edit = Some(Edit { id: record.id.clone(), field: name, text: first.unwrap_or_else(|| self.locale.typed(&field, &value)), wrong: None });
        self.reveal(line, Some(column), cx);
        cx.effects.push(Effect::Focus { key: "edit".into(), select });
        true
    }

    fn end_edit(&mut self, save: bool, step: Option<(i32, i32)>, cx: &mut Cx<Msg>) {
        let Some(edit) = self.edit.take() else { return };
        if save {
            let Some(field) = self.feed.field(&edit.field).cloned() else { return };
            match self.locale.read(&field, &edit.text) {
                Err(key) => {
                    let wrong = Some(self.locale.refused(Some(&field), key));
                    self.edit = Some(Edit { wrong, ..edit });
                    return;
                }
                Ok(value) => {
                    let line = self.feed.line_of(&edit.id);
                    let old = line.and_then(|line| self.record(line)).map(|record| self.value(&record, &edit.field));
                    if old.as_ref() != Some(&value) {
                        self.change(Change::Set { id: edit.id, field: edit.field, value }, cx);
                    }
                }
            }
        }
        if let (Some((down, right)), Some((line, column))) = (step, self.active) {
            self.go(line as i64 + i64::from(down), column as i64 + i64::from(right), cx);
        }
        cx.focus("rows");
    }

    fn go(&mut self, line: i64, column: i64, cx: &mut Cx<Msg>) {
        let (lines, columns) = (self.feed.len() as i64, self.shown().len() as i64);
        if lines == 0 {
            return;
        }
        let line = line.clamp(0, lines - 1) as usize;
        let column = column.clamp(0, (columns - 1).max(0)) as usize;
        self.active = Some((line, column));
        self.reveal(line, Some(column), cx);
        self.arrange();
    }

    fn open_form(&mut self, id: Option<Id>, parent: Option<Id>, cx: &mut Cx<Msg>) {
        let record = id.as_ref().and_then(|id| self.feed.line_of(id)).and_then(|line| self.record(line));
        let name = record.as_ref().map_or_else(|| "".into(), |record| self.title(record));
        let mut form = Form::new("row", self.feed.fields.clone(), self.locale.clone());
        if let Some(record) = record {
            for field in self.feed.fields.iter().filter(|field| field.editable) {
                form = form.with(&field.id, self.value(&record, &field.id));
            }
        }
        if let Some(first) = self.feed.fields.iter().find(|field| field.editable) {
            cx.focus(form.key(&first.id));
        }
        self.popup = None;
        self.form = Some(RowForm { id, name, parent, form, refused: None, saving: false });
    }

    fn save_form(&mut self, cx: &mut Cx<Msg>) {
        let Some(own) = &mut self.form else { return };
        own.refused = None;
        let Some(values) = own.form.read(None, cx) else { return };
        own.saving = true;
        let (id, parent) = (own.id.clone(), own.parent.clone());
        match id {
            None => {
                if let Some(parent) = &parent {
                    self.feed.open_at_first([parent.clone()]);
                }
                self.change(Change::Add { parent, values }, cx);
            }
            Some(id) => {
                let record = self.feed.line_of(&id).and_then(|line| self.record(line));
                // A secret that was not typed again stays as it was.
                let secret = |field: &str| self.feed.field(field).is_some_and(|field| field.kind == FieldKind::Secret);
                let changed: Vec<(Str, Value)> = values
                    .into_iter()
                    .filter(|(field, value)| record.as_ref().is_none_or(|record| self.value(record, field) != *value))
                    .filter(|(field, value)| !(secret(field) && value.is_missing()))
                    .collect();
                if changed.is_empty() {
                    self.form = None;
                }
                for (field, value) in changed {
                    self.change(Change::Set { id: id.clone(), field, value }, cx);
                }
            }
        }
    }

    // ---- filters --------------------------------------------------------------

    fn asked(&self, field: &Field) -> Asking {
        self.asking.get(&field.id).cloned().unwrap_or_else(|| {
            // A text whose values repeat is chosen from a list, as in a spreadsheet.
            let repeats = matches!(self.feed.known_facets(&field.id), Some(Facets::Choices { counts, .. }) if counts.first().is_some_and(|(_, count)| *count > 1));
            Asking { list: repeats, op: Op::all(&field.kind)[0], choosing: false, parts: HashSet::new() }
        })
    }

    fn ask(&mut self, change: impl FnOnce(&mut Asking)) {
        let Some(Popup::Field { field, .. }) = &self.popup else { return };
        let Some(own) = self.feed.field(field).cloned() else { return };
        let mut asking = self.asked(&own);
        change(&mut asking);
        self.asking.insert(own.id, asking);
    }

    /// The filter the sentence and the typed values make together.
    fn typed_filter(&self, name: &str) -> Option<Filter> {
        let field = self.feed.field(name)?;
        let typed = |slot| self.typed.get(&(name.into(), slot)).map_or("", |text| text.trim());
        let op = self.asked(field).op;
        let word = || (!typed(0).is_empty()).then(|| Str::from(typed(0)));
        let test = match (op, &field.kind) {
            (Op::Missing, _) => Test::Missing,
            (Op::Present, _) => Test::Present,
            (_, FieldKind::Time { .. }) => {
                const DAY: f64 = 86_400_000.0 - 1.0;
                let start = |text: &str| self.locale.read_time(text).map(|ms| ms as f64);
                // A day without an hour is the whole day.
                let end = |text: &str| start(text).map(|ms| ms + if text.contains(':') { 59_999.0 } else { DAY });
                match op {
                    Op::Same => Test::Between { from: Some(start(typed(0))?), to: end(typed(0)) },
                    Op::Below => Test::Below(start(typed(0))?),
                    Op::Above => Test::Above(end(typed(0))?),
                    _ => {
                        let (from, to) = (start(typed(0)), end(typed(1)));
                        (from.is_some() || to.is_some()).then_some(Test::Between { from, to })?
                    }
                }
            }
            (_, kind) if kind.is_number() => {
                let read = |slot| self.locale.read_number(typed(slot));
                match op {
                    Op::Same => Test::Same(Value::Number(read(0)?)),
                    Op::Not => Test::Not(Value::Number(read(0)?)),
                    Op::Above => Test::Above(read(0)?),
                    Op::Below => Test::Below(read(0)?),
                    Op::AtLeast => Test::Between { from: Some(read(0)?), to: None },
                    Op::AtMost => Test::Between { from: None, to: Some(read(0)?) },
                    _ => (read(0).is_some() || read(1).is_some()).then(|| Test::Between { from: read(0), to: read(1) })?,
                }
            }
            _ => match op {
                Op::Lacks => Test::Lacks(word()?),
                Op::Starts => Test::Starts(word()?),
                Op::Ends => Test::Ends(word()?),
                Op::Same => Test::Same(Value::Text(word()?)),
                Op::Not => Test::Not(Value::Text(word()?)),
                _ => Test::Contains(word()?),
            },
        };
        Some(Filter { field: name.into(), test })
    }

    /// The fields and the sentence show the filter that is set.
    fn fill_typed(&mut self, name: &Str) {
        let Some(field) = self.feed.field(name).cloned() else { return };
        let day = matches!(field.kind, FieldKind::Time { .. });
        let number = |n: f64| if day { self.locale.time(n as i64, false) } else { self.locale.typed(&field, &Value::Number(n)) };
        let shown = |n: &Option<f64>| n.map(number).unwrap_or_default();
        let whole = |value: &Value| value.text().map_or_else(|| shown(&value.number()), str::to_owned);
        let (list, op, first, second) = match self.feed.filter(name).map(|filter| &filter.test) {
            None => (None, None, String::new(), String::new()),
            Some(test) => match test {
                Test::Contains(text) => (Some(false), Some(Op::Contains), text.to_string(), String::new()),
                Test::Lacks(text) => (Some(false), Some(Op::Lacks), text.to_string(), String::new()),
                Test::Starts(text) => (Some(false), Some(Op::Starts), text.to_string(), String::new()),
                Test::Ends(text) => (Some(false), Some(Op::Ends), text.to_string(), String::new()),
                Test::Same(value) => (Some(false), Some(Op::Same), whole(value), String::new()),
                Test::Not(value) => (Some(false), Some(Op::Not), whole(value), String::new()),
                Test::Above(n) => (Some(false), Some(Op::Above), number(*n), String::new()),
                Test::Below(n) => (Some(false), Some(Op::Below), number(*n), String::new()),
                Test::Between { from, to } => {
                    let known = self.asking.get(name).map(|asking| asking.op);
                    match known {
                        Some(Op::Same) if day => (Some(false), known, shown(from), String::new()),
                        Some(Op::AtLeast) if to.is_none() => (Some(false), known, shown(from), String::new()),
                        Some(Op::AtMost) if from.is_none() => (Some(false), known, shown(to), String::new()),
                        _ => (Some(false), Some(Op::Between), shown(from), shown(to)),
                    }
                }
                Test::Missing => (Some(false), Some(Op::Missing), String::new(), String::new()),
                Test::Present => (Some(false), Some(Op::Present), String::new(), String::new()),
                Test::OneOf(_) | Test::NoneOf(_) | Test::Within { .. } | Test::Without { .. } => (Some(true), None, String::new(), String::new()),
                Test::Is(_) => (None, None, String::new(), String::new()),
            },
        };
        self.typed.insert((name.clone(), 0), first);
        self.typed.insert((name.clone(), 1), second);
        if list.is_some() || op.is_some() {
            let mut asking = self.asked(&field);
            asking.list = list.unwrap_or(asking.list);
            asking.op = op.unwrap_or(asking.op);
            self.asking.insert(name.clone(), asking);
        }
    }

    fn question_changed(&mut self, cx: &mut Cx<Msg>) {
        self.edit = None;
        let was = self.was();
        self.top_of_rows(cx);
        self.glide(was, cx);
        cx.emit("asked", vec![("filters".into(), Value::Number(self.feed.filters().len() as f64))]);
    }

    // ---- keyboard -------------------------------------------------------------

    fn key(&mut self, event: &Event, cx: &mut Cx<Msg>) {
        let (line, column) = self.active.map_or((-1, 0), |(line, column)| (line as i64, column as i64));
        let step = self.tiles_in_row() as i64;
        let page = ((self.seen() / self.row_height()) as i64 - 1).max(1) * step;
        let table = self.view == View::Table;
        self.by_keys = true;
        let before = self.active;
        match event.text.as_str() {
            "ArrowDown" => self.go(line + step, column, cx),
            "ArrowUp" => self.go((line - step).max(0), column, cx),
            "ArrowRight" | "ArrowLeft" => {
                let right = event.text == "ArrowRight";
                let branch = self.feed.can().tree && (!table || column == 0) && self.view != View::Tiles;
                let at = self.active.and_then(|(line, _)| self.line(line).cloned());
                match at {
                    Some(at) if branch && right && at.record.as_ref().is_some_and(|r| r.has_children) && !at.open => self.turn(at.at, Some(true), cx),
                    Some(at) if branch && !right && at.open => self.turn(at.at, Some(false), cx),
                    Some(at) if branch && !right && at.depth > 0 => {
                        if let Some(up) = at.path.last().and_then(|record| self.feed.line_of(&record.id)) {
                            self.go(up as i64, 0, cx);
                        }
                    }
                    _ if table => self.go(line.max(0), column + if right { 1 } else { -1 }, cx),
                    _ if self.view == View::Tiles => self.go(line + if right { 1 } else { -1 }, column, cx),
                    _ => {}
                }
            }
            "Home" if table && !event.command => self.go(line.max(0), 0, cx),
            "End" if table && !event.command => self.go(line.max(0), i64::MAX / 2, cx),
            "Home" => self.go(0, column, cx),
            "End" => self.go(i64::MAX / 2, column, cx),
            "PageDown" => self.go(line.max(0) + page, column, cx),
            "PageUp" => self.go(line - page, column, cx),
            " " if self.options.select != Select::None && line >= 0 => {
                self.pick(line as usize, event.shift, true);
                self.tell_picked(cx);
            }
            "a" if event.command && self.options.select == Select::Many => {
                self.choose_all();
                self.tell_picked(cx);
            }
            "c" if event.command && (line >= 0 || self.picked.count(self.feed.len()) > 0) => self.copy(cx),
            "Escape" => {
                if self.picked.count(self.feed.len()) > 0 {
                    self.picked = Picked::default();
                    self.tell_picked(cx);
                } else {
                    self.active = None;
                }
            }
            "Enter" | "F2" if line >= 0 => {
                if !self.start_edit(line as usize, column as usize, None, cx) {
                    self.open_row(line as usize, cx);
                }
            }
            "Delete" | "Backspace" if self.may_remove() => {
                if self.picked.count(self.feed.len()) > 0 {
                    self.remove_picked(cx);
                }
            }
            text if text.chars().count() == 1 && !event.command && !event.alt && line >= 0 => {
                self.start_edit(line as usize, column as usize, Some(text.to_owned()), cx);
            }
            _ => {}
        }
        // Shift and an arrow choose the way from the first row to this one.
        if event.shift && event.text.starts_with("Arrow") && self.options.select == Select::Many && before != self.active {
            if let (Some((from, _)), Some((to, _))) = (before, self.active) {
                let anchor = *self.anchor.get_or_insert(from);
                self.picked = Picked::default();
                for at in anchor.min(to)..=anchor.max(to) {
                    if let Some(record) = self.choice(at) {
                        self.picked.set(&record.id, true);
                    }
                }
                self.tell_picked(cx);
            }
        }
    }

    /// The chosen rows as a spreadsheet takes them, or the one value the
    /// keyboard stands on.
    fn copy(&mut self, cx: &mut Cx<Msg>) {
        let shown = self.shown();
        let count = self.picked.count(self.feed.len());
        if count == 0 {
            let Some((line, column)) = self.active else { return };
            let Some(record) = self.record(line) else { return };
            let Some(field) = shown.get(column).and_then(|at| self.feed.field(&self.columns[*at].field)) else { return };
            cx.effects.push(Effect::Copy(self.locale.cell(field, &self.value(&record, &field.id))));
            return;
        }
        let rows: Vec<Rc<Record>> = match self.feed.every() {
            Some(rows) => rows.into_iter().filter(|record| self.picked.has(&record.id)).collect(),
            None => self.feed.lines(0, self.feed.len()).into_iter().filter_map(|line| line.record).filter(|record| self.picked.has(&record.id)).collect(),
        };
        let fields: Vec<&Field> = shown.iter().filter_map(|at| self.feed.field(&self.columns[*at].field)).collect();
        let mut text = String::new();
        for record in &rows {
            if !text.is_empty() {
                text.push('\n');
            }
            for (at, field) in fields.iter().enumerate() {
                if at > 0 {
                    text.push('\t');
                }
                text.push_str(&self.locale.cell(field, &self.value(record, &field.id)));
            }
        }
        cx.effects.push(Effect::Copy(text));
        self.serial += 1;
        self.copied = Some(Copied { rows: rows.len(), of: count, serial: self.serial });
        cx.after(2400, Msg::CopiedGone(self.serial));
    }

    fn pick(&mut self, line: usize, shift: bool, turn: bool) {
        match self.options.select {
            Select::None => {}
            Select::One => {
                if let Some(record) = self.record(line) {
                    let had = self.picked.has(&record.id);
                    self.picked = Picked::default();
                    self.picked.set(&record.id, !(had && turn));
                }
            }
            Select::Many => self.check(line, shift),
        }
    }

    fn remove_picked(&mut self, cx: &mut Cx<Msg>) {
        match self.picked.ids() {
            Some(ids) => self.change(Change::Remove { ids }, cx),
            // Every row of a long list: the owner decides, the grid does not have them.
            None => cx.emit("remove-all", Vec::new()),
        }
    }

    fn open_row(&mut self, line: usize, cx: &mut Cx<Msg>) {
        if let Some(record) = self.record(line) {
            if self.options.detail {
                self.turn_detail(&record.id, cx);
            } else {
                cx.emit("open", vec![("id".into(), Value::Text(record.id.to_string().into())), ("title".into(), Value::Text(self.title(&record)))]);
            }
        }
    }

    fn turn_detail(&mut self, id: &Id, cx: &mut Cx<Msg>) {
        let was = self.was();
        match self.details.iter().position(|detail| detail.id == *id) {
            Some(at) => {
                self.details.remove(at);
            }
            None => self.details.push(Detail { id: id.clone(), height: 96.0 }),
        }
        self.glide(was, cx);
    }

    fn turn(&mut self, line: usize, open: Option<bool>, cx: &mut Cx<Msg>) {
        let was = self.was();
        if self.feed.turn(line, open) {
            self.glide(was, cx);
        }
    }

    // ---- columns --------------------------------------------------------------

    fn column_mut(&mut self, field: &str) -> Option<&mut Column> {
        self.columns.iter_mut().find(|column| &*column.field == field)
    }

    /// The width the longest value on the screen needs.
    fn fit(&mut self, field: &Str) {
        let Some(own) = self.feed.field(field).cloned() else { return };
        let mono = matches!(own.kind, FieldKind::Time { .. });
        let wide = |text: &str| text.chars().count() as f64 * if mono { 7.9 } else { 7.1 };
        let longest = self
            .lines
            .iter()
            .filter_map(|line| line.record.as_ref())
            .map(|record| wide(&self.locale.show(&own, &self.value(record, field))))
            .fold(wide(&own.label) + 34.0, f64::max);
        let extra = if matches!(own.kind, FieldKind::Person) { 58.0 } else if matches!(own.kind, FieldKind::Choice(_)) { 44.0 } else { 28.0 };
        if let Some(column) = self.column_mut(field) {
            column.width = (longest + extra).clamp(column.least, 640.0).round();
            column.grow = 0.0;
        }
    }

    fn drag_width(&mut self, field: Str, event: &Event) {
        match event.phase {
            Phase::Start => {
                let shown = self.shown();
                let at = shown.iter().position(|at| self.columns[*at].field == field);
                if let Some(width) = at.map(|at| self.widths()[at]) {
                    self.drag = Some(Drag::Width { field, width });
                }
            }
            phase => {
                if let Some(Drag::Width { field, width }) = self.drag.clone() {
                    if phase != Phase::Cancel {
                        // The others keep the width they have, only this one follows the hand.
                        let (shown, widths) = (self.shown(), self.widths());
                        for (at, wide) in shown.into_iter().zip(widths) {
                            let column = &mut self.columns[at];
                            (column.width, column.grow, column.aside) = (wide, 0.0, false);
                        }
                    }
                    if let Some(column) = self.column_mut(&field) {
                        column.width = if phase == Phase::Cancel { width } else { (width + event.dx).clamp(column.least, 1200.0).round() };
                    }
                }
                if phase != Phase::Move {
                    self.drag = None;
                }
            }
        }
    }

    fn drag_head(&mut self, field: Str, event: &Event) {
        match event.phase {
            Phase::Start => {}
            Phase::Move if self.drag.is_some() || event.dx.abs() > 6.0 => {
                let (shown, widths) = (self.shown(), self.widths());
                let Some(from) = shown.iter().position(|at| self.columns[*at].field == field) else { return };
                let mut start = widths[..from].iter().sum::<f64>();
                let middle = start + widths[from] / 2.0 + event.dx;
                // The first column whose middle is behind the dragged one.
                start = 0.0;
                let mut before = None;
                for (place, wide) in widths.iter().enumerate() {
                    if place != from && middle < start + wide / 2.0 {
                        before = Some(self.columns[shown[place]].field.clone());
                        break;
                    }
                    start += wide;
                }
                self.drag = Some(Drag::Head { field, dx: event.dx, before });
            }
            Phase::Move => {}
            phase => {
                if let (Phase::End, Some(Drag::Head { field, before, .. })) = (phase, self.drag.clone()) {
                    if let Some(from) = self.columns.iter().position(|column| column.field == field) {
                        let mut moved = self.columns.remove(from);
                        let to = before.and_then(|before| self.columns.iter().position(|column| column.field == before)).unwrap_or(self.columns.len());
                        // Dropped among pinned columns it is pinned, behind them it is not.
                        moved.pinned = self.columns.get(to).is_some_and(|next| next.pinned) || (moved.pinned && to > 0 && self.columns[to - 1].pinned);
                        self.columns.insert(to, moved);
                    }
                }
                self.drag = None;
            }
        }
    }
}

fn change_name(change: &Change) -> &'static str {
    match change {
        Change::Add { .. } => "add",
        Change::Set { .. } => "set",
        Change::Edit { .. } => "edit",
        Change::Put { .. } => "put",
        Change::Remove { .. } => "remove",
        Change::Restore { .. } => "restore",
    }
}

impl Control for Grid {
    type Msg = Msg;

    fn view(&self) -> Node<Msg> {
        self.draw()
    }

    fn update(&mut self, message: Msg, cx: &mut Cx<Msg>) {
        self.take(message, cx);
        self.settle();
    }
}

impl Grid {
    fn take(&mut self, message: Msg, cx: &mut Cx<Msg>) {
        match message {
            Msg::Sized { width, height } => {
                if (width - self.width).abs() < 0.5 && (height - self.height).abs() < 0.5 {
                    cx.draw = false;
                    return;
                }
                let was_narrow = self.narrow();
                let shape = (self.tiles_in_row(), self.row_height());
                let first = self.line_at(self.window.top);
                (self.width, self.height) = (width, height);
                if !self.view_chosen && (was_narrow != self.narrow() || self.lines.is_empty()) {
                    let wide = self.options.views.first().copied().unwrap_or(View::Table);
                    self.view = if self.narrow() { self.options.on_phone.unwrap_or(wide) } else { wide };
                }
                self.arrange();
                let (full, seen) = (self.full_height(), self.seen());
                // The same rows stay on the screen when a tile row gets another length, and
                // with more room no empty place is left under the last one.
                let top = if first > 0 && shape != (self.tiles_in_row(), self.row_height()) { self.y_of(first) } else { self.window.top.min((full - seen).max(0.0)) };
                if top != self.window.top {
                    let y = self.window.go(top, full, seen);
                    cx.effects.push(Effect::Scroll { key: "rows".into(), x: None, y: Some(y) });
                    self.arrange();
                }
                self.seek(cx);
            }
            Msg::Scrolled { x, y } => {
                self.left = x;
                let (full, seen) = (self.full_height(), self.seen());
                self.window.moved(y, full, seen);
                self.hold_still(cx);
                self.arrange();
            }
            Msg::Data(ticket, answer) => {
                let (was, old, long) = (self.was(), self.feed.is_old(), self.feed.len());
                let done = self.feed.answer(ticket, answer);
                if let Some(done) = done {
                    self.done(done, cx);
                    self.arrange();
                    return;
                }
                self.arrange();
                if long > 0 && long != self.feed.len() {
                    self.glide(was, cx);
                } else if old && !self.feed.is_old() {
                    self.hold_still(cx);
                }
                self.seek(cx);
            }
            Msg::View(view) => {
                let first = self.line_at(self.window.top);
                self.popup = None;
                self.edit = None;
                self.view = view;
                self.view_chosen = true;
                self.arrange();
                let (full, seen) = (self.full_height(), self.seen());
                let y = self.window.go(self.y_of(first), full, seen);
                cx.effects.push(Effect::Scroll { key: "rows".into(), x: Some(0.0), y: Some(y) });
                self.arrange();
                cx.emit("view", vec![("view".into(), Value::Text(view_name(view).into()))]);
            }
            Msg::Search(text) => {
                self.typed.insert(("".into(), 0), text.to_string());
                self.serial += 1;
                cx.after(180, Msg::SearchNow(self.serial));
            }
            Msg::SearchNow(serial) => {
                if serial != self.serial {
                    cx.draw = false;
                    return;
                }
                let words: Str = self.typed.get(&("".into(), 0)).map_or("", String::as_str).into();
                if *self.feed.search() != words {
                    self.feed.look_for(words);
                    self.question_changed(cx);
                }
            }
            Msg::Sort { field, more } => {
                let old = self.feed.sort().iter().find(|sort| sort.field == field).map(|sort| sort.down);
                let next = match old {
                    None => Some(false),
                    Some(false) => Some(true),
                    Some(true) => None,
                };
                let mut sort: Vec<Sort> = if more { self.feed.sort().iter().filter(|sort| sort.field != field).cloned().collect() } else { Vec::new() };
                sort.extend(next.map(|down| Sort { field, down }));
                self.feed.order(sort);
                self.question_changed(cx);
            }
            Msg::SetSort { field, down } => {
                self.feed.order(down.map(|down| Sort { field, down }).into_iter().collect());
                self.question_changed(cx);
            }
            Msg::Open(popup) => {
                let popup = match popup {
                    OpenPopup::Field { field, back } => {
                        self.feed.facets(&field);
                        self.typed.remove(&(field.clone(), 2));
                        self.fill_typed(&field);
                        Popup::Field { field, back }
                    }
                    OpenPopup::Fields => Popup::Fields,
                    OpenPopup::Columns => Popup::Columns,
                    OpenPopup::Row { line, x, y, at_pointer } => {
                        self.active = Some((line, self.active.map_or(0, |(_, column)| column)));
                        Popup::Row { line, x, y, at_pointer }
                    }
                    OpenPopup::Views => Popup::Views,
                };
                self.popup = if self.popup.as_ref() == Some(&popup) { None } else { Some(popup) };
                self.arrange();
            }
            Msg::Close => self.popup = None,
            Msg::Narrow { field, filter } => {
                self.feed.narrow(&field, filter);
                self.fill_typed(&field);
                self.question_changed(cx);
            }
            Msg::AskList(list) => {
                self.ask(|asking| {
                    asking.list = list;
                    asking.choosing = false;
                });
                if let Some(Popup::Field { field, .. }) = &self.popup {
                    // The words that looked for a value in the list are not a filter.
                    let field = field.clone();
                    self.typed.remove(&(field.clone(), 2));
                }
            }
            Msg::AskOpen => self.ask(|asking| asking.choosing = !asking.choosing),
            Msg::AskOp(op) => {
                self.ask(|asking| {
                    asking.op = op;
                    asking.choosing = false;
                });
                let Some(Popup::Field { field, .. }) = self.popup.clone() else { return };
                let filter = self.typed_filter(&field);
                if self.feed.filter(&field) != filter.as_ref() {
                    self.feed.narrow(&field, filter);
                    self.question_changed(cx);
                }
            }
            Msg::AskPart(part) => self.ask(|asking| {
                if !asking.parts.remove(&part) {
                    asking.parts.insert(part);
                }
            }),
            // Slot 2 only looks for a value in the list.
            Msg::Typed { field, slot: 2, text } => {
                self.typed.insert((field, 2), text);
            }
            Msg::Typed { field, slot, text } => {
                self.typed.insert((field, slot), text);
                self.serial += 1;
                cx.after(260, Msg::TypedNow(self.serial));
            }
            Msg::TypedNow(serial) => {
                let Some(Popup::Field { field, .. }) = self.popup.clone().filter(|_| serial == self.serial) else {
                    cx.draw = false;
                    return;
                };
                let filter = self.typed_filter(&field);
                if self.feed.filter(&field) != filter.as_ref() {
                    self.feed.narrow(&field, filter);
                    self.question_changed(cx);
                }
            }
            Msg::Widen => {
                self.feed.widen();
                self.typed.clear();
                self.question_changed(cx);
            }
            Msg::Resize { field, event } => self.drag_width(field, &event),
            Msg::Fit(field) => {
                self.fit(&field);
                self.popup = None;
            }
            Msg::Move { field, event } => self.drag_head(field, &event),
            Msg::Show { field, on } => {
                // The last column stays, or there would be nothing left to click.
                if on || self.columns.iter().filter(|column| column.shown).count() > 1 {
                    if let Some(column) = self.column_mut(&field) {
                        // Whoever asks for it sees it, room or not.
                        (column.shown, column.aside) = (on, false);
                    }
                }
                if !on && matches!(self.popup, Some(Popup::Field { .. })) {
                    self.popup = None;
                }
                self.arrange();
            }
            Msg::Pin(field) => {
                if let Some(column) = self.column_mut(&field) {
                    column.pinned = !column.pinned;
                }
                self.popup = None;
            }
            Msg::Press { line, column, shift, command } => {
                self.by_keys = false;
                self.sought.clear();
                self.refused = None;
                self.active = Some((line, column.unwrap_or(0)));
                // A right is chosen from its list; there is nothing to mark in it first.
                let right = column.and_then(|column| self.shown().get(column).copied()).and_then(|at| self.feed.field(&self.columns[at].field)).is_some_and(|field| matches!(field.kind, FieldKind::Right(_)));
                if right && !shift && !command && self.start_edit(line, column.unwrap_or(0), None, cx) {
                    return;
                }
                if self.options.press_edits && self.view != View::Table && self.may_edit() {
                    if let Some(record) = self.record(line).filter(|record| !record.fixed) {
                        self.open_form(Some(record.id.clone()), None, cx);
                    }
                    return;
                }
                if self.options.select == Select::Many && (shift || command) || self.options.select == Select::One {
                    self.pick(line, shift, command);
                    self.tell_picked(cx);
                }
                let leads = self.options.select != Select::One || self.view != View::Table;
                if leads && !shift && !command && !self.may_edit() {
                    self.open_row(line, cx);
                }
                cx.focus("rows");
            }
            Msg::Check { line, shift } => {
                self.popup = None;
                self.check(line, shift);
                self.tell_picked(cx);
            }
            Msg::CheckAll => {
                let some = self.picked.count(self.feed.total().unwrap_or(0)) > 0;
                self.picked = Picked { all: !some, ids: HashSet::new() };
                self.tell_picked(cx);
            }
            Msg::Unpick => {
                self.picked = Picked::default();
                self.tell_picked(cx);
            }
            Msg::Double { line, column } => {
                if !column.is_some_and(|column| self.start_edit(line, column, None, cx)) {
                    self.open_row(line, cx);
                }
            }
            Msg::Turn(line) => {
                if self.options.detail && !self.feed.can().tree {
                    if let Some(record) = self.record(line) {
                        self.turn_detail(&record.id, cx);
                    }
                } else {
                    self.turn(line, None, cx);
                }
            }
            Msg::CloseAll => {
                let was = self.was();
                self.feed.close_all();
                self.glide(was, cx);
            }
            Msg::Key(event) => self.key(&event, cx),
            Msg::EditText(text) => {
                if let Some(edit) = &mut self.edit {
                    edit.text = text;
                    edit.wrong = None;
                }
            }
            Msg::EditEnd { save, step } => self.end_edit(save, step, cx),
            Msg::Put { line, field, value } => {
                self.edit = None;
                if let Some(record) = self.record(line) {
                    if self.value(&record, &field) != value {
                        self.change(Change::Set { id: record.id.clone(), field, value }, cx);
                        self.arrange();
                    }
                }
                cx.focus("rows");
            }
            Msg::NewRow { under } => self.open_form(None, under, cx),
            Msg::EditRow(line) => {
                if let Some(record) = self.record(line) {
                    self.open_form(Some(record.id.clone()), None, cx);
                }
            }
            Msg::Form(message) => {
                if let Some(own) = &mut self.form {
                    cx.inside(Msg::Form, |cx| own.form.update(message, cx));
                }
            }
            Msg::FormSave => {
                self.save_form(cx);
                self.arrange();
            }
            Msg::FormClose => self.form = None,
            Msg::Remove(ids) => {
                self.popup = None;
                self.change(Change::Remove { ids }, cx);
            }
            Msg::RemovePicked => self.remove_picked(cx),
            Msg::Copy => self.copy(cx),
            Msg::CopiedGone(serial) => {
                if self.copied.as_ref().is_some_and(|copied| copied.serial == serial) {
                    self.copied = None;
                } else {
                    cx.draw = false;
                }
            }
            Msg::Undo => {
                if let Some(undo) = self.undo.clone() {
                    self.change(Change::Restore { ids: undo.ids }, cx);
                }
            }
            Msg::UndoGone(serial) => {
                if self.undo.as_ref().is_some_and(|undo| undo.serial == serial) {
                    self.undo = None;
                } else {
                    cx.draw = false;
                }
            }
            Msg::Rested(rolled) => {
                self.still = rolled != self.rolled;
                if self.still {
                    cx.after(140, Msg::Rested(self.rolled));
                    cx.draw = false;
                }
            }
            Msg::ActPicked(action) => {
                let ids = self.picked.ids().unwrap_or_default().iter().map(|id| Str::from(id.to_string())).collect();
                cx.emit("act", vec![("action".into(), Value::Text(action)), ("ids".into(), Value::Many(ids)), ("all".into(), Value::Bool(self.picked.all))]);
            }
            Msg::Other(id) => cx.emit("turn", vec![("id".into(), Value::Text(id))]),
            Msg::Settled(serial) => {
                if self.moving.as_ref().is_some_and(|moving| moving.serial == serial) {
                    self.moving = None;
                    self.fresh = None;
                } else {
                    cx.draw = false;
                }
            }
            Msg::Act { action, line } => {
                self.popup = None;
                if let Some(record) = self.record(line) {
                    cx.emit("act", vec![("action".into(), Value::Text(action)), ("id".into(), Value::Text(record.id.to_string().into()))]);
                }
            }
            Msg::DetailSized { id, height } => {
                let was = self.was();
                match self.details.iter_mut().find(|detail| detail.id == id) {
                    Some(detail) if (detail.height - height).abs() > 0.5 => detail.height = height,
                    _ => {
                        cx.draw = false;
                        return;
                    }
                }
                self.glide(was, cx);
            }
            Msg::ForgetRefused => self.refused = None,
            Msg::Retry => {
                self.feed.retry();
                self.arrange();
            }
        }
    }
}

pub fn view_name(view: View) -> &'static str {
    match view {
        View::Table => "table",
        View::List => "list",
        View::Tiles => "tiles",
        View::Tree => "tree",
    }
}

/// Share of a bucket in the highest one, for the small pictures.
fn heights(facets: &Facets) -> Vec<f64> {
    match facets {
        Facets::Spread { buckets, .. } => {
            let most = buckets.iter().copied().max().unwrap_or(0).max(1) as f64;
            buckets.iter().map(|count| if *count == 0 { 0.0 } else { (*count as f64 / most).max(0.06) }).collect()
        }
        Facets::Choices { .. } => Vec::new(),
    }
}

/// Kinds without a good or a bad one get the colours of the series in turn.
fn tone_of(field: &crate::data::Field, value: &str) -> Tone {
    field.choice(value).map_or(Tone::Plain, |choice| choice.tone)
}

fn key_of(prefix: &str, name: &str) -> Key {
    Key::Name(format!("{prefix}:{name}").into())
}
