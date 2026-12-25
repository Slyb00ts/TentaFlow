// =============================================================================
// File: tentaflow-view-web/src/drafts/assets/mod.rs
// Purpose: The data the organisation has, as a tree of the places it is kept in,
//          with what is known about personal data in it. What is chosen stands
//          beside, and what a person has to look at is judged there, one after
//          another, without leaving the list.
// =============================================================================

mod about;
mod data;

use std::rc::Rc;

use tentaflow_view::busy::{bones, failed, Bones};
use tentaflow_view::chart::shares::{Shares, SharesMsg};
use tentaflow_view::data::{Choice, Field, FieldKind, Id, Memory, Taken, Tone, Value, Wants};
use tentaflow_view::form::{Form, FormMsg};
use tentaflow_view::frame::Family;
use tentaflow_view::grid::{self, Column, Grid, Look, Options, Role, Select, View};
use tentaflow_view::head::{page, Head};
use tentaflow_view::node::boxed;
use tentaflow_view::parts::{self, Button};
use tentaflow_view::toasts::{Toasts, ToastsMsg};
use tentaflow_view::windows::beside;
use tentaflow_view::{Control, Cx, Locale, Nested, Node, Say, Str, Told};

use super::{picked, ANSWER_MS, MINUTE};
use data::{File, Place, Said, Version, KINDS, PLACES, PLACES_ALL, STATES};

/// Which part of the data is shown.
const ALL: &str = "all";
const ASKS: &str = "asks";
const PERSONAL: &str = "personal";
const GONE: &str = "gone";

/// The one who looks at this draft.
const ME: &str = "Anna Kowalska";

#[derive(Clone, Copy, Debug, PartialEq)]
enum Chosen {
    Place(u64),
    File(u64),
}

/// What came out of comparing with a file from this computer.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Compared {
    Not,
    Same,
    Other,
}

#[derive(Clone, Debug)]
pub enum AssetsMsg {
    Grid(grid::Msg),
    Sized(f64),
    Unchoose,
    /// Another place or file, one press away.
    To(u64),
    Shares(SharesMsg),
    /// What waits for a person in one place.
    Asks(u64),
    Everywhere,
    Version(usize),
    Judge,
    Judged(FormMsg),
    /// Saves, and goes on to the next one that waits.
    Save(bool),
    Leave,
    Again,
    Read(u64),
    Compare,
    Comparing(FormMsg),
    Close,
    Technical,
    Go(&'static str),
    Try,
    Tried,
    Toasts(ToastsMsg),
}

#[derive(Clone, Copy, PartialEq)]
enum Shown {
    Here,
    Empty,
    Waits,
    Failed,
}

pub struct Assets {
    locale: Locale,
    now: i64,
    files: Vec<File>,
    turn: Str,
    /// Only what is in this place.
    only: Option<u64>,
    shown: Shown,
    /// Not everything came from the other servers yet.
    late: bool,
    /// This person may say what is in a file, not only read what others said.
    judges: bool,
    grid: Nested<Grid>,
    wide: f64,
    chosen: Option<Chosen>,
    /// The version that is looked at; 0 is the present one.
    version: usize,
    shares: Option<Nested<Shares>>,
    judging: Option<Form>,
    /// Somebody else judged it in the meantime.
    overtaken: bool,
    comparing: Option<(Form, Compared)>,
    technical: bool,
    toasts: Toasts<AssetsMsg>,
}

fn place(id: u64) -> Option<&'static Place> {
    PLACES_ALL.iter().find(|own| own.id == id)
}

/// The place and all over it, from the nearest one.
fn over(id: u64) -> impl Iterator<Item = &'static Place> {
    std::iter::successors(place(id), |own| place(own.under))
}

impl Assets {
    /// `state` names what is open: `file-101`, `place-11`, `asks`, `version-1`.
    pub fn new(locale: Locale, now: i64, state: &str) -> Assets {
        let has = |word: &str| state.split(',').any(|own| own == word);
        let number = |of: &str| state.split(',').find_map(|own| own.strip_prefix(of)?.parse::<u64>().ok());
        let turn = [ASKS, PERSONAL, GONE].into_iter().find(|own| has(own)).unwrap_or(ALL);
        let mut assets = Assets {
            files: data::everything(),
            turn: turn.into(),
            only: number("only-"),
            shown: if has("empty") { Shown::Empty } else if has("waits") { Shown::Waits } else if has("failed") { Shown::Failed } else { Shown::Here },
            late: has("late"),
            judges: !has("reader"),
            grid: Nested::new("assets", Grid::new(Rc::new(Memory::new(Vec::new())), Vec::new(), Options::default(), locale.clone())),
            wide: 0.0,
            chosen: None,
            version: 0,
            shares: None,
            judging: None,
            overtaken: has("overtaken"),
            comparing: None,
            technical: has("technical"),
            toasts: Toasts::new(locale.clone()),
            now,
            locale,
        };
        assets.again();
        if let Some(id) = number("file-").or(number("place-")) {
            assets.takes(id);
            assets.shows_at_first(id);
        }
        assets.version = number("version-").unwrap_or(0) as usize;
        if assets.version > 0 {
            assets.judging = None;
        }
        if has("judge") {
            assets.judging = Some(assets.judgement());
        }
        if has("filled") {
            assets.judging = Some(assets.judgement().with("personal", Value::Text("no".into())).with("reason", Value::Text("Zmyślone nazwisko, to wzór do wypełnienia.".into())));
        }
        if has("compare") || has("same") || has("other") {
            let file = Taken { ticket: 1, name: "lista-obecnosci.csv".into(), path: "".into(), size: 48_640.0, kind: "text/csv".into(), picture: None, is_folder: false };
            let form = assets.comparison();
            assets.comparing = Some(match (has("same"), has("other")) {
                (true, _) => (form.with("file", Value::File(Rc::new(file))), Compared::Same),
                (_, true) => (form.with("file", Value::File(Rc::new(file))), Compared::Other),
                _ => (form, Compared::Not),
            });
        }
        assets
    }

    fn file(&self, id: u64) -> Option<&File> {
        self.files.iter().find(|own| own.id == id)
    }

    /// What is in a place and in all places under it.
    fn within(&self, id: u64) -> impl Iterator<Item = &File> + Clone {
        self.files.iter().filter(move |file| file.gone.is_none() && over(file.place).any(|own| own.id == id))
    }

    fn asks(&self) -> usize {
        self.files.iter().filter(|file| file.asks()).count()
    }

    /// The next one that waits for a person, in the order of the tree.
    fn next(&self, after: u64) -> Option<u64> {
        let waits: Vec<u64> = PLACES_ALL.iter().flat_map(|place| self.files.iter().filter(move |file| file.place == place.id)).filter(|file| file.id == after || file.asks()).map(|file| file.id).collect();
        let at = waits.iter().position(|id| *id == after).unwrap_or(0);
        waits.iter().cycle().skip(at + 1).take(waits.len().saturating_sub(1)).copied().next()
    }

    fn judgement(&self) -> Form {
        let personal = [
            Choice::new("yes", "Są w nim dane osobowe", Tone::Info).icon("person").about("Tak oznaczą go zadania AI i nauka modeli."),
            Choice::new("no", "Nie ma w nim danych osobowych", Tone::Good).icon("check").about("Dla tej wersji. Nową sprawdzi od początku."),
        ];
        let fields = vec![
            Field::new("personal", "Co jest w pliku", FieldKind::Choice(personal.into())).required(),
            Field::new("reason", "Dlaczego", FieldKind::Long).required().hint("Zostaje w historii pliku, np. „to wzór, nazwisko jest zmyślone”"),
        ];
        Form::new("judgement", fields.into(), self.locale.clone())
    }

    fn comparison(&self) -> Form {
        Form::new("comparison", vec![Field::new("file", "Plik z tego komputera", FieldKind::File(Wants::any())).required().about("Porówna go przeglądarka. Nic nie jest wysyłane.")].into(), self.locale.clone())
    }

    /// The chosen one stands beside the tree.
    fn takes(&mut self, id: u64) {
        (self.version, self.judging, self.shares) = (0, None, None);
        if place(id).is_some() {
            self.chosen = Some(Chosen::Place(id));
            self.shares = Some(self.spread(id));
        } else if let Some(file) = self.file(id) {
            let asks = file.asks();
            self.chosen = Some(Chosen::File(id));
            // What waits for a person is opened to be judged.
            self.judging = (asks && self.judges).then(|| self.judgement());
        }
    }

    fn above(&self, id: u64) -> Vec<Id> {
        let from = self.file(id).map(|file| file.place).or(place(id).map(|own| own.under)).unwrap_or(0);
        over(from).map(|own| Id::Number(own.id)).collect()
    }

    fn shows_at_first(&mut self, id: u64) {
        let above = self.above(id);
        self.grid.show_at_first(above, &Id::Number(id));
    }

    fn unchoose(&mut self, cx: &mut Cx<AssetsMsg>) {
        self.chosen = None;
        self.grid.update(grid::Msg::Unpick, cx, AssetsMsg::Grid);
    }

    /// The tree of what the present part has.
    fn again(&mut self) {
        let text = |says: &str| if says.is_empty() { Value::Missing } else { Value::Text(says.into()) };
        let kinds: Vec<Choice> = KINDS.iter().enumerate().map(|(at, (id, name, icon))| Choice::new(id, name, if at < PLACES { Tone::Accent } else { Tone::Plain }).icon(icon)).collect();
        let states: Vec<Choice> = STATES.iter().map(|(id, name, tone, _)| Choice::new(id, name, *tone)).collect();
        let mut memory = Memory::new(vec![
            Field::new("name", "Nazwa", FieldKind::Text),
            Field::new("state", "Dane osobowe", FieldKind::Choice(states.into())),
            Field::new("found", "Szczegóły", FieldKind::Text),
            Field::new("kind", "Rodzaj", FieldKind::Choice(kinds.into())),
            Field::new("owner", "Opiekun", FieldKind::Person),
            Field::new("when", "Zmieniono", FieldKind::Time { clock: true }),
        ])
        .tree()
        .read_only();
        let shown = |file: &&File| {
            let ours = match &*self.turn {
                ASKS => file.asks(),
                PERSONAL => file.gone.is_none() && file.personal(),
                GONE => file.gone.is_some(),
                _ => file.gone.is_none(),
            };
            ours && self.only.is_none_or(|only| over(file.place).any(|own| own.id == only))
        };
        let mut opened = Vec::new();
        for own in &PLACES_ALL {
            let inside: Vec<&File> = self.files.iter().filter(shown).filter(|file| over(file.place).any(|above| above.id == own.id)).collect();
            if inside.is_empty() {
                continue;
            }
            let many = |is: fn(&File) -> bool| inside.iter().filter(|file| is(file)).count();
            let (asks, personal) = (many(File::asks), many(File::personal));
            let mut says = self.locale.count_of("pozycja|pozycje|pozycji", inside.len());
            if &*self.turn == ALL {
                if personal > 0 {
                    says += &format!(", {personal} z danymi osobowymi");
                }
            }
            let last = inside.iter().filter_map(|file| file.versions.first()).map(|version| version.ago).min().unwrap_or(0);
            // Only what a person has to look at is said about a place, and not where that is all there is.
            let state = if asks > 0 && &*self.turn == ALL { text("uncertain") } else { Value::Missing };
            let row = vec![text(own.name), state, text(&says), text(own.kind), text(own.owner), Value::Time(self.now - last * MINUTE)];
            let id = Id::Number(own.id);
            if own.under == 0 {
                memory.push(id.clone(), row);
            } else {
                memory.push_under(&Id::Number(own.under), id.clone(), row);
            }
            if own.under == 0 || own.id == 11 || &*self.turn != ALL || self.only.is_some() {
                opened.push(id);
            }
        }
        for place in &PLACES_ALL {
            for file in self.files.iter().filter(shown).filter(|file| file.place == place.id) {
                let found = file.found().join(", ");
                // What waits for a person says why; the word of the program is beside.
                let (state, says) = match file.now().filter(|_| file.asks()) {
                    Some(said) => (if said.state == "failed" { "failed" } else { "uncertain" }, data::reason(&said.reason).map_or("", |(title, _)| title)),
                    None => (file.state(), found.as_str()),
                };
                let when = file.gone.unwrap_or(file.versions[0].ago);
                let row = vec![text(&file.name), text(state), text(says), text(file.kind), text(file.owner), Value::Time(self.now - when * MINUTE)];
                memory.push_under(&Id::Number(place.id), Id::Number(file.id), row);
            }
        }
        self.grid = Nested::new("assets", self.table(memory));
        self.grid.feed().open_at_first(opened);
    }

    fn table(&self, source: Memory) -> Grid {
        let columns = vec![
            Column::new("name", 340.0).grow(1.2).role(Role::Title),
            Column::new("state", 150.0).blank().role(Role::State),
            Column::new("found", 300.0).grow(1.0).blank().aside().role(Role::Note),
            Column::new("kind", 190.0).blank().aside().hidden().role(Role::Extra),
            Column::new("owner", 170.0).blank().aside().role(Role::Extra),
            Column::new("when", 124.0).look(Look::Moment).role(Role::Extra).aside(),
        ];
        let many = |is: &dyn Fn(&File) -> bool| self.files.iter().filter(|file| is(file)).count();
        let personal = many(&|file| file.gone.is_none() && file.personal());
        let turns = [
            (ALL, "Wszystko".to_owned()),
            (ASKS, format!("Do sprawdzenia: {}", self.asks())),
            (PERSONAL, format!("Dane osobowe: {personal}")),
            (GONE, format!("Usunięte: {}", many(&|file| file.gone.is_some()))),
        ];
        let options = Options {
            label: "Katalog danych".into(),
            on_phone: Some(View::Tree),
            search: true,
            sort: true,
            filter: true,
            resize: true,
            choose: true,
            dense: true,
            select: Select::One,
            icon: Some("kind".into()),
            uncounted: true,
            turns: (turns.iter().map(|(id, says)| (Str::from(*id), Str::from(says.as_str()))).collect(), turns.iter().position(|own| *own.0 == *self.turn).unwrap_or(0)),
            ..Options::default()
        };
        Grid::new(Rc::new(source), columns, options, self.locale.clone())
    }

    fn turns(&mut self, turn: &str, only: Option<u64>) {
        (self.turn, self.only, self.chosen, self.judging) = (turn.into(), only, None, None);
        self.again();
    }

    fn save(&mut self, on: bool, cx: &mut Cx<AssetsMsg>) {
        let Some(Chosen::File(id)) = self.chosen else { return };
        let Some(form) = &mut self.judging else { return };
        let Some(values) = form.read(None, cx) else { return };
        let yes = picked(form, "personal").is_some_and(|own| &*own == "yes");
        let reason: Str = values.iter().find(|(name, _)| &**name == "reason").and_then(|(_, value)| value.text()).unwrap_or("").into();
        let next = self.next(id).filter(|_| on);
        if let Some(file) = self.files.iter_mut().find(|own| own.id == id) {
            let found = if yes { Vec::new() } else { file.now().map_or(Vec::new(), |said| said.found.clone()) };
            file.versions[0].said.insert(0, Said { state: if yes { "confirmed" } else { "excluded" }, found, reason, who: ME, ago: 0 });
        }
        self.overtaken = false;
        self.again();
        let left = self.asks();
        let says = if left == 0 { "Nic więcej nie czeka na sprawdzenie.".to_owned() } else { format!("Do sprawdzenia: {left}.") };
        cx.say(Say::good("Zapisano ocenę").says(says));
        // What was judged leaves the list of what waits.
        let stays = next.or((&*self.turn != ASKS).then_some(id));
        self.chosen = None;
        self.judging = None;
        if let Some(id) = stays {
            self.takes(id);
            self.shows_at_first(id);
        }
    }

    fn follow(&mut self, told: Vec<Told>, cx: &mut Cx<AssetsMsg>) {
        for (name, data) in told {
            match name {
                "pick" => {
                    let ids = data.iter().find_map(|(_, value)| if let Value::Many(ids) = value { ids.first().cloned() } else { None });
                    match ids.and_then(|id| id.parse::<u64>().ok()) {
                        Some(id) => self.takes(id),
                        None => self.chosen = None,
                    }
                }
                "turn" => {
                    let turn: Str = data.first().and_then(|(_, value)| value.text()).unwrap_or(ALL).into();
                    let only = self.only;
                    self.turns(&turn, only);
                }
                "go" => cx.emit("go", data),
                _ => {}
            }
        }
    }
}

impl Control for Assets {
    type Msg = AssetsMsg;

    fn view(&self) -> Node<AssetsMsg> {
        let head = Head::new("Katalog danych").icon("catalog", Family::Data).wide().tall();
        match self.shown {
            Shown::Empty => return page(head, [parts::nothing("catalog", "Nie ma tu jeszcze żadnych danych".into(), "Pojawią się same, gdy ktoś doda plik do projektu, Magazynu danych albo rozmowy.".into(), None)]),
            Shown::Waits => return page(head, [parts::framed([bones(&self.locale, Bones::Rows(12))])]),
            Shown::Failed => return page(head, [failed(&self.locale, "Nie udało się wczytać katalogu".into(), "Serwer nie odpowiedział na czas.".into(), AssetsMsg::Try)]),
            Shown::Here => {}
        }
        let late = self.late.then(|| parts::note(Tone::Warn, "Lista może być niepełna".into(), "Serwer „spark-2” nie przysłał jeszcze ostatnich zmian. Uzupełni się sama.".into(), None).key("late"));
        let only = self.only.and_then(place).map(|own| parts::noted(Some("filter"), Tone::Info, format!("Tylko: {}", own.name).into(), "".into(), Some(Button::new("Pokaż wszystko").small().sends(AssetsMsg::Everywhere))).key("only"));
        let list = self.grid.view(AssetsMsg::Grid);
        let (list, over) = beside(&self.locale, self.wide, list, None, self.about(), AssetsMsg::Sized, AssetsMsg::Unchoose);
        boxed("").child(page(head, late.into_iter().chain(only).chain([list]))).maybe(over).maybe(self.compares()).child(self.toasts.view(AssetsMsg::Toasts))
    }

    fn update(&mut self, message: AssetsMsg, cx: &mut Cx<AssetsMsg>) {
        match message {
            AssetsMsg::Grid(message) => {
                let told = self.grid.update(message, cx, AssetsMsg::Grid);
                self.follow(told, cx);
            }
            AssetsMsg::Sized(wide) => {
                cx.draw = wide != self.wide;
                self.wide = wide;
            }
            AssetsMsg::Unchoose => self.unchoose(cx),
            AssetsMsg::To(id) => {
                let above = self.above(id);
                self.takes(id);
                self.grid.change(cx, AssetsMsg::Grid, |grid, cx| grid.show(above, &Id::Number(id), cx));
            }
            AssetsMsg::Shares(message) => {
                if let Some(shares) = &mut self.shares {
                    shares.update(message, cx, AssetsMsg::Shares);
                }
            }
            AssetsMsg::Asks(id) => self.turns(ASKS, Some(id)),
            AssetsMsg::Everywhere => {
                let turn = self.turn.clone();
                self.turns(&turn, None);
            }
            AssetsMsg::Version(at) => {
                self.version = at;
                self.judging = None;
            }
            AssetsMsg::Judge => {
                let form = self.judgement();
                cx.focus(form.key("personal"));
                self.judging = Some(form);
            }
            AssetsMsg::Judged(message) => {
                if let Some(form) = &mut self.judging {
                    cx.inside(AssetsMsg::Judged, |cx| form.update(message, cx));
                }
            }
            AssetsMsg::Save(on) => self.save(on, cx),
            AssetsMsg::Leave => self.judging = None,
            AssetsMsg::Again => {
                let Some(Chosen::File(id)) = self.chosen else { return };
                if let Some(file) = self.files.iter_mut().find(|own| own.id == id) {
                    file.versions.insert(0, Version { ago: 0, holds: "", said: Vec::new() });
                    file.versions.remove(1);
                }
                self.again();
                self.takes(id);
                self.shows_at_first(id);
                cx.after(ANSWER_MS * 3, AssetsMsg::Read(id));
            }
            AssetsMsg::Read(id) => {
                let Some(file) = self.files.iter_mut().find(|own| own.id == id) else { return };
                file.versions[0].said.push(Said { state: "not_detected", found: Vec::new(), reason: "full_text".into(), who: data::PROGRAM, ago: 0 });
                let name = file.name.clone();
                self.again();
                if self.chosen == Some(Chosen::File(id)) {
                    self.takes(id);
                    self.shows_at_first(id);
                }
                cx.say(Say::good("Odczytano plik").says(format!("{name}: nie wykryto danych osobowych.")));
            }
            AssetsMsg::Compare => self.comparing = Some((self.comparison(), Compared::Not)),
            AssetsMsg::Comparing(message) => {
                if let Some((form, compared)) = &mut self.comparing {
                    cx.inside(AssetsMsg::Comparing, |cx| form.update(message, cx));
                    let given = form.field("file").and_then(|field| form.value(field).ok());
                    *compared = match given {
                        Some(Value::File(_)) => Compared::Other,
                        _ => Compared::Not,
                    };
                }
            }
            AssetsMsg::Close => self.comparing = None,
            AssetsMsg::Technical => self.technical = !self.technical,
            AssetsMsg::Go(to) => cx.emit("go", vec![("id".into(), Value::Text(to.into()))]),
            AssetsMsg::Try => {
                self.shown = Shown::Waits;
                cx.after(ANSWER_MS, AssetsMsg::Tried);
            }
            AssetsMsg::Tried => self.shown = Shown::Here,
            AssetsMsg::Toasts(message) => {
                if let Some(message) = self.toasts.update(message, cx, AssetsMsg::Toasts) {
                    self.update(message, cx);
                }
                return;
            }
        }
        self.toasts.gather(cx, AssetsMsg::Toasts);
    }
}
