// =============================================================================
// File: tentaflow-view-web/src/drafts/settings/room.rs
// Purpose: Where the program keeps what: the disks and how full they are, the
//          folder of every kind of data, and moving one of them elsewhere.
// =============================================================================

use tentaflow_view::busy::{self, Doing};
use tentaflow_view::data::{Choice, Field, FieldKind, Tone, Value};
use tentaflow_view::form::{Form, FormMsg};
use tentaflow_view::parts::{self, Button, Weight};
use tentaflow_view::things::{things, Thing};
use tentaflow_view::windows::Window;
use tentaflow_view::{Control, Cx, Locale, Nested, Node, Say, Str};

use super::super::picked;
use super::folders::{Folders, FoldersMsg};
use super::{Part, ANSWER_MS, HERE};

const STEPS: [&str; 4] = ["Przerwa", "Przenoszenie", "Kontrola", "Wznowienie"];

struct Kind {
    id: &'static str,
    name: &'static str,
    icon: &'static str,
    about: &'static str,
    path: Str,
    size: f64,
    /// Its files are open all the time, so it moves when the program starts.
    at_start: bool,
    /// Where it goes at the next start.
    next: Option<Str>,
}

#[derive(Clone, Debug)]
pub enum RoomMsg {
    Open(usize),
    Folders(FoldersMsg),
    Way(FormMsg),
    Move,
    Step,
    Hide,
    Back(usize),
    Close,
}

pub struct Room {
    locale: Locale,
    all: Vec<Kind>,
    one: Option<usize>,
    folders: Nested<Folders>,
    way: Form,
    /// Which one moves, how far it is and whether its window is closed.
    moves: Option<(usize, u32, bool)>,
    full: bool,
}

fn way(locale: &Locale) -> Form {
    let ways = [
        Choice::new("move", "Przenieś", Tone::Plain).icon("move").about("Dane trafią do nowego katalogu, a stary zostanie pusty."),
        Choice::new("switch", "Zacznij od pustego", Tone::Plain).icon("folder").about("Dane zostaną w starym katalogu i program ich nie zobaczy."),
    ];
    Form::new("way", vec![Field::new("way", "Co z danymi, które już są", FieldKind::Choice(ways.into())).required()].into(), locale.clone()).with("way", Value::Text("move".into()))
}

impl Room {
    pub fn new(locale: Locale, has: &dyn Fn(&str) -> bool) -> Room {
        let kind = |id, name, icon, about, path: &str, size, at_start| Kind { id, name, icon, about, path: path.into(), size, at_start, next: None };
        let mut all = vec![
            kind("recordings", "Nagrania kamer", "cameras", "obraz i zdjęcia z kamer", "/mnt/nagrania/kamery", 2.1e12, false),
            kind("models", "Modele", "model", "wszystkie pobrane i wgrane modele", "/srv/tentaflow/modele", 1.4e12, false),
            kind("cache", "Pamięć podręczna", "bolt", "środowiska usług, można je odtworzyć", "/srv/tentaflow/cache", 212e9, false),
            kind("containers", "Kontenery", "package", "definicje usług w kontenerach", "/srv/tentaflow/kontenery", 96e9, false),
            kind("blobs", "Nagrania rozmów", "mic", "dźwięk i pliki z przepływów i czatu", "/srv/tentaflow/nagrania", 61e9, false),
            kind("data", "Baza danych", "database", "wszystko, co wpisano w programie", "/srv/tentaflow/baza", 38e9, true),
            kind("addons", "Dane dodatków", "puzzle", "bazy, dokumenty i indeksy dodatków", "/srv/tentaflow/dodatki", 18e9, false),
            kind("sync", "Dziennik synchronizacji", "refresh", "co wymieniły ze sobą serwery", "/srv/tentaflow/sync", 4.2e9, true),
            kind("keys", "Klucze", "key", "klucze szyfrujące tego serwera", "/srv/tentaflow/klucze", 24e3, false),
        ];
        if has("waits") {
            all[5].next = Some("/mnt/szybki/tentaflow".into());
        }
        let moves = has("moves").then_some((1, 41, false)).or_else(|| has("hidden").then_some((1, 41, true)));
        let one = if has("pick") { Some(1) } else if has("start") { Some(5) } else { None };
        Room { folders: Nested::new("where", Folders::new("/mnt/szybki/tentaflow", locale.clone())), way: way(&locale), all, one, moves, full: has("full"), locale }
    }

    fn disks(&self) -> Node<RoomMsg> {
        let l = &self.locale;
        let disk = |name: &str, about: &str, used: f64, whole: f64| {
            let share = used / whole;
            let tone = if share > 0.9 { Tone::Bad } else if share > 0.8 { Tone::Warn } else { Tone::Accent };
            Doing::new(format!("{name}, {about}"), Some(share)).tone(tone).says(format!("wolne {} z {}", l.bytes(whole - used), l.bytes(whole))).node()
        };
        let full = self.full.then(|| parts::note(Tone::Bad, "Na dysku /srv kończy się miejsce".into(), "Zostało 210 GB. Gdy braknie, usługi staną. Najwięcej zajmują tam modele.".into(), Some(Button::new("Przenieś modele").small().sends(RoomMsg::Open(1)))));
        parts::card("Dyski".into(), None).maybe(full).child(parts::stack([
            disk("/srv", "dysk systemu", if self.full { 3.39e12 } else { 2.5e12 }, 3.6e12),
            disk("/mnt/nagrania", "macierz na nagrania", 2.8e12, 8e12),
        ]))
    }

    fn line(&self, at: usize) -> Thing<RoomMsg> {
        let one = &self.all[at];
        let line = Thing::new(one.id, parts::tile(one.icon, Tone::Data((at % 5) as u8 + 1), ""), one.name, one.path.clone());
        match (&one.next, self.moves) {
            (_, Some((moved, share, _))) if moved == at => line.state(parts::state(Tone::Accent, format!("przenoszenie {share}%").into())).opens(RoomMsg::Hide),
            (Some(next), _) => line.state(parts::state(Tone::Warn, format!("przy starcie do {next}").into())).does([Button::new("Cofnij").small().sends(RoomMsg::Back(at))]),
            _ => line.state(tentaflow_view::node::text("tv-hint", self.locale.bytes(one.size))).opens(RoomMsg::Open(at)),
        }
    }

    fn window(&self) -> Option<Node<RoomMsg>> {
        let l = &self.locale;
        if let Some((at, share, false)) = self.moves {
            let one = &self.all[at];
            let step = if share < 5 { 0 } else if share < 95 { 1 } else if share < 100 { 2 } else { 3 };
            let left = f64::from(100 - share.min(100)) / 100.0;
            return Some(
                Window::new("moves", format!("{}: przenoszenie", one.name))
                    .icon("move")
                    .child(busy::steps(l, STEPS.map(Str::from), step, |_| None))
                    .child(Doing::new(format!("{} do {}", l.bytes(one.size * f64::from(share) / 100.0), self.folders.here()), Some(f64::from(share) / 100.0)).says(format!("zostało około {} min", (left * 38.0).ceil())).node())
                    .child(tentaflow_view::node::text("tv-hint", "Usługi z modelami czekają i ruszą same. Możesz zamknąć to okno, przenoszenie potrwa dalej."))
                    .foot([Button::new("Ukryj").sends(RoomMsg::Hide)])
                    .node(l, RoomMsg::Hide),
            );
        }
        let one = &self.all[self.one?];
        let moves = picked(&self.way, "way").as_deref() == Some("move");
        let does = if moves { format!("Przenieś {}", l.bytes(one.size)) } else { "Zmień katalog".into() };
        let start = one.at_start.then(|| parts::note(Tone::Info, "Przeniesie się przy następnym uruchomieniu".into(), format!("Te pliki są otwarte przez cały czas, gdy {HERE} działa.").into(), None));
        Some(
            Window::new("room", one.name)
                .icon(one.icon)
                .child(parts::facts([
                    ("Co to jest".into(), tentaflow_view::node::text("", one.about)),
                    ("Teraz".into(), tentaflow_view::node::text("", format!("{}, {}", one.path, l.bytes(one.size)))),
                ]))
                .child(parts::part("Nowe miejsce", "", self.folders.view(RoomMsg::Folders)))
                .child(self.way.view(None).map(RoomMsg::Way))
                .maybe(start)
                .foot([Button::new("Anuluj").weight(Weight::Quiet).sends(RoomMsg::Close), Button::new(does).weight(Weight::Main).off(*self.folders.here() == one.path).sends(RoomMsg::Move)])
                .node(l, RoomMsg::Close),
        )
    }
}

impl Part for Room {
    fn state(&self) -> (Tone, Str) {
        match (self.moves, self.all.iter().any(|one| one.next.is_some())) {
            (Some((at, share, _)), _) => (Tone::Accent, format!("{}: przenoszenie {share}%", self.all[at].name).into()),
            _ if self.full => (Tone::Bad, "kończy się miejsce".into()),
            (_, true) => (Tone::Warn, "czeka na ponowne uruchomienie".into()),
            _ => (Tone::Plain, "wolne 1,1 TB".into()),
        }
    }

    fn also(&self) -> &'static [&'static str] {
        &["Katalog modeli", "Katalog bazy danych", "Katalog nagrań", "Dyski i wolne miejsce"]
    }
}

impl Control for Room {
    type Msg = RoomMsg;

    fn view(&self) -> Node<RoomMsg> {
        let kinds = parts::card("Co gdzie leży".into(), None).child(things("Co gdzie leży", (0..self.all.len()).map(|at| self.line(at))));
        parts::stack([self.disks(), kinds]).maybe(self.window())
    }

    fn update(&mut self, message: RoomMsg, cx: &mut Cx<RoomMsg>) {
        match message {
            RoomMsg::Open(at) => {
                self.way = way(&self.locale);
                self.folders = Nested::new("where", Folders::new(&self.all[at].path, self.locale.clone()));
                self.one = Some(at);
            }
            RoomMsg::Folders(message) => drop(self.folders.update(message, cx, RoomMsg::Folders)),
            RoomMsg::Way(message) => cx.inside(RoomMsg::Way, |cx| self.way.update(message, cx)),
            RoomMsg::Move => {
                let Some(at) = self.one.take() else { return };
                let here = self.folders.here().clone();
                if self.all[at].at_start {
                    self.all[at].next = Some(here);
                    cx.say(Say::good("Zapisano").says("Dane przeniosą się przy następnym uruchomieniu."));
                } else if picked(&self.way, "way").as_deref() == Some("move") {
                    self.moves = Some((at, 0, false));
                    cx.after(ANSWER_MS, RoomMsg::Step);
                } else {
                    self.all[at].path = here;
                    cx.say(Say::good("Katalog zmieniony"));
                }
            }
            RoomMsg::Step => {
                let Some((at, share, hidden)) = self.moves else { return };
                if share < 100 {
                    self.moves = Some((at, (share + 9).min(100), hidden));
                    cx.after(ANSWER_MS / 3, RoomMsg::Step);
                } else {
                    self.moves = None;
                    self.all[at].path = self.folders.here().clone();
                    cx.say(Say::good(format!("{}: przeniesione", self.all[at].name)).says("Usługi działają dalej."));
                }
            }
            RoomMsg::Hide => {
                if let Some((_, _, hidden)) = &mut self.moves {
                    *hidden = !*hidden;
                }
            }
            RoomMsg::Back(at) => self.all[at].next = None,
            RoomMsg::Close => self.one = None,
        }
    }
}
