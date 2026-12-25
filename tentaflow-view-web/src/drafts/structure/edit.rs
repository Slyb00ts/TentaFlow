// =============================================================================
// File: tentaflow-view-web/src/drafts/structure/edit.rs
// Purpose: The structure laid out anew as a draft nobody else sees: cards are
//          carried, units and posts added, changed and taken away; every step can
//          be taken back, and all of it is saved at once, now or for a later day.
// =============================================================================

use tentaflow_view::data::{Field, FieldKind, Tone, Value};
use tentaflow_view::form::{Form, FormMsg};
use tentaflow_view::frame::Family;
use tentaflow_view::head::{page, trail, Head};
use tentaflow_view::node::{boxed, text, On};
use tentaflow_view::org::{Act, Org, OrgMsg, Post};
use tentaflow_view::parts::{self, Button, Weight};
use tentaflow_view::things::{things, Thing};
use tentaflow_view::windows::{menu, question, Window};
use tentaflow_view::{Control, Cx, Locale, Nested, Node, Say, Str};

use super::super::picked;
use super::begin::{Begin, BeginMsg, From};
use super::data::{Firm, Is, Seat, Unit, ROLES, SORTS, WITHOUT};
use super::plans::{changes, planned, Change};
use super::{chart, everybody, one_of, TURNS};

const VACANT: &str = "Wakat";
const NOBODY: &str = "Nikt";
const PLACES: [(&str, Is); 4] = [("W zespole", Is::Member), ("Kieruje jednostką", Is::Lead), ("Zastępuje kierownika", Is::Deputy), ("Obok: sekretariat, doradca", Is::Help)];

#[derive(Clone, Debug, PartialEq)]
pub enum Open {
    Nothing,
    Add,
    Changes,
    Save,
    Leave,
    /// A new one under this one, or a change of it.
    Unit { new: bool, id: Str },
    Seat { new: bool, id: Str },
    Outside,
    Without,
    /// A unit with people in it goes away.
    Remove(Str),
    Shut(Str),
}

#[derive(Clone, Debug)]
pub enum EditMsg {
    Open(Open),
    Org(OrgMsg),
    Form(FormMsg),
    Begin(BeginMsg),
    From(From),
    Undo,
    Redo,
    /// The change with this number is taken back, alone.
    Drop(usize),
    /// What happens to those in a unit that goes away: one level up, or their posts are closed.
    Up(bool),
    Later(bool),
    Fits,
    Save,
    Keep,
    Leave,
}

type Moment = (Firm, Vec<Change>);

pub struct Edit {
    locale: Locale,
    today: i64,
    firm: Firm,
    made: Vec<Change>,
    past: Vec<Moment>,
    next: Vec<Moment>,
    persons: bool,
    org: Nested<Org>,
    open: Open,
    form: Form,
    begin: Option<Nested<Begin>>,
    later: bool,
    up: bool,
}

impl Edit {
    pub fn new(state: &str, today: i64, locale: Locale) -> Edit {
        let has = |word: &str| state.split(',').any(|own| own == word);
        let begun = has("draft");
        let mut edit = Edit {
            today,
            firm: if begun { Firm::planned() } else { Firm::new() },
            made: if begun { planned() } else { Vec::new() },
            past: if begun { vec![(Firm::new(), Vec::new())] } else { Vec::new() },
            next: Vec::new(),
            persons: has("persons"),
            org: Nested::new("org", Org::new(locale.clone(), "")),
            open: Open::Nothing,
            form: Form::new("form", Vec::new().into(), locale.clone()),
            begin: None,
            later: has("later"),
            up: true,
            locale,
        };
        edit.lays();
        let id = |id: &str| Str::from(id);
        let open = [
            ("add", Open::Add),
            ("changes", Open::Changes),
            ("save", Open::Save),
            ("leave", Open::Leave),
            ("unit-new", Open::Unit { new: true, id: id("med") }),
            ("unit-edit", Open::Unit { new: false, id: id("tk") }),
            ("seat-new", Open::Seat { new: true, id: id("tk") }),
            ("seat-edit", Open::Seat { new: false, id: id("p8") }),
            ("outside", Open::Outside),
            ("without", Open::Without),
            ("remove", Open::Remove(id("mr"))),
            ("shut", Open::Shut(id("p10"))),
        ];
        if let Some((_, open)) = open.into_iter().find(|(word, _)| has(word)) {
            edit.opens(open);
        }
        let from = [("template", From::Template), ("paste", From::Paste), ("import", From::Import)];
        if let Some((_, from)) = from.into_iter().find(|(word, _)| has(word)) {
            edit.begin = Some(Nested::new("begin", Begin::new(from, state, edit.locale.clone())));
        }
        edit
    }

    pub fn begins(&mut self, from: From) {
        if from == From::Nothing {
            self.opens(Open::Unit { new: true, id: "szp".into() });
        } else {
            self.begin = Some(Nested::new("begin", Begin::new(from, "", self.locale.clone())));
        }
    }

    fn lays(&mut self) {
        let can = |post: &Post| {
            if post.people.is_some() {
                vec![Act::new("unit", "Dodaj jednostkę", "plus"), Act::new("seat", "Dodaj stanowisko", "user-plus"), Act::new("twin", "Powiel z wakatami", "copy"), Act::new("remove", "Usuń jednostkę", "trash")]
            } else {
                vec![Act::new("seat", "Dodaj podwładnego", "user-plus"), Act::new("twin", "Powiel jako wakat", "copy"), Act::new("shut", "Zamknij stanowisko", "x")]
            }
        };
        let org = Org::new(self.locale.clone(), "Szkic struktury").changes().can(can).turns(&TURNS, usize::from(self.persons)).rule(|_, to| if to.helps { Err("Stanowisko obok linii nie ma podwładnych".into()) } else { Ok(()) });
        self.org = Nested::new("org", org.with(&chart(&self.firm, self.persons, &self.locale, self.today)));
    }

    /// The same chart with what has changed on it; nothing else moves.
    fn redraws(&mut self, cx: &mut Cx<EditMsg>) {
        let posts = chart(&self.firm, self.persons, &self.locale, self.today);
        self.org.update(OrgMsg::Set(posts), cx, EditMsg::Org);
    }

    /// One step: what it does to the structure and how it is told.
    fn does(&mut self, change: Change, step: impl FnOnce(&mut Firm), cx: &mut Cx<EditMsg>) {
        self.past.push((self.firm.clone(), self.made.clone()));
        self.next.clear();
        step(&mut self.firm);
        cx.say(Say::good(change.what.clone()).does("Cofnij", EditMsg::Undo));
        self.made.push(change);
        self.open = Open::Nothing;
        self.redraws(cx);
    }

    fn goes(&mut self, back: bool, cx: &mut Cx<EditMsg>) {
        let (from, to) = if back { (&mut self.past, &mut self.next) } else { (&mut self.next, &mut self.past) };
        if let Some((firm, made)) = from.pop() {
            to.push((std::mem::replace(&mut self.firm, firm), std::mem::replace(&mut self.made, made)));
            self.redraws(cx);
        }
    }

    // ---- windows --------------------------------------------------------------

    fn opens(&mut self, open: Open) {
        let word = |says: &str| Value::Text(says.into());
        let l = self.locale.clone();
        let units: Vec<Str> = self.firm.units.iter().map(|unit| unit.name.clone()).collect();
        let people: Vec<Str> = everybody(&self.firm, &l, self.today).into_iter().map(|who| who.name).collect();
        let with = |first: &str| one_of([Str::from(first)].into_iter().chain(people.iter().cloned()));
        let form = match &open {
            Open::Unit { new, id } => {
                let fields = vec![
                    Field::new("name", "Nazwa", FieldKind::Text).required().hint("Zakład Rehabilitacji"),
                    Field::new("sort", "Rodzaj", one_of(SORTS.map(|(name, _)| name))).required().short(),
                    Field::new("over", "Należy do", one_of(&units)).required().short(),
                    Field::new("lead", "Kto kieruje", with(VACANT)).required().short(),
                    Field::new("deputy", "Kto zastępuje kierownika", with(NOBODY)).required().short(),
                    Field::new("short", "Krótka nazwa", FieldKind::Text).about("Na małe karty. Puste: pełna nazwa.").short(),
                    Field::new("code", "Kod", FieldKind::Text).about("Do plików i raportów.").short(),
                ];
                let form = Form::new("unit", fields.into(), l);
                let own = self.firm.unit(id);
                match own.filter(|_| !new) {
                    Some(unit) => {
                        let who = |is: Is, none: &str| self.firm.within(id).find(|seat| seat.is == is && !seat.who.is_empty()).map_or(word(none), |seat| Value::Text(seat.who.clone()));
                        let over = unit.over.as_ref().and_then(|over| self.firm.unit(over)).map_or(Value::Missing, |over| Value::Text(over.name.clone()));
                        form.with("name", Value::Text(unit.name.clone())).with("sort", Value::Text(unit.sort.clone())).with("over", over).with("lead", who(Is::Lead, VACANT)).with("deputy", who(Is::Deputy, NOBODY)).with("code", Value::Text(id.to_uppercase().into()))
                    }
                    None => form.with("sort", word("Zakład")).with("over", own.map_or(Value::Missing, |unit| Value::Text(unit.name.clone()))).with("lead", word(VACANT)).with("deputy", word(NOBODY)),
                }
            }
            Open::Seat { new, id } => {
                let fields = vec![
                    Field::new("title", "Nazwa stanowiska", FieldKind::Text).required().hint("Starszy technik"),
                    Field::new("who", "Kto", with(VACANT)).required().short(),
                    Field::new("role", "Rola", one_of(ROLES.map(|(name, ..)| name))).required().short(),
                    Field::new("unit", "Jednostka", one_of(&units)).required().short(),
                    Field::new("is", "Miejsce", one_of(PLACES.map(|(name, _)| name))).required().short(),
                    Field::new("boss", "Przełożony", with("Kierownik jednostki")).required().short(),
                    Field::new("also", "Pracuje też z", with(NOBODY)).required().short().about("Nie zmienia przełożonego."),
                    Field::new("share", "Etat", one_of(["Cały", "3/4", "1/2", "1/4"])).required().short(),
                    Field::new("kind", "Na jakiej zasadzie", one_of(["Na stałe", "Pełni obowiązki", "Zastępstwo"])).required().short(),
                ];
                let form = Form::new("seat", fields.into(), l).with("share", word("Cały")).with("kind", word("Na stałe")).with("boss", word("Kierownik jednostki")).with("also", word(NOBODY));
                let seat = self.firm.seat(id);
                let unit = seat.map_or(id, |seat| &seat.unit);
                let form = form.with("unit", self.firm.unit(unit).map_or(Value::Missing, |unit| Value::Text(unit.name.clone())));
                match seat.filter(|_| !new) {
                    Some(seat) => {
                        let place = PLACES.iter().find(|(_, is)| *is == seat.is).map_or("", |(name, _)| name);
                        form.with("title", Value::Text(seat.title.clone())).with("who", if seat.who.is_empty() { word(VACANT) } else { Value::Text(seat.who.clone()) }).with("role", Value::Text(seat.role.clone())).with("is", word(place)).with("also", word(if &*seat.who == "Anna Kowalska" { "Olga Mazur" } else { NOBODY }))
                    }
                    None => form.with("who", word(VACANT)).with("role", word("Technik")).with("is", word("W zespole")),
                }
            }
            Open::Outside => Form::new("outside", vec![Field::new("name", "Imię i nazwisko", FieldKind::Text).required(), Field::new("mail", "E-mail", FieldKind::Text).short(), Field::new("firm", "Firma albo umowa", FieldKind::Text).short(), Field::new("unit", "Jednostka", one_of(&units)).required().short()].into(), l).with("unit", word("Dział Informatyki")),
            Open::Save => {
                let tomorrow = l.midnight(self.today + 7);
                Form::new("save", vec![Field::new("day", "Od dnia", FieldKind::Time { clock: false }).required().short(), Field::new("name", "Nazwa planu", FieldKind::Text).required().short(), Field::new("why", "Dlaczego", FieldKind::Long)].into(), l).with("day", Value::Time(tomorrow)).with("name", word("Zespół Badań Klinicznych"))
            }
            _ => Form::new("none", Vec::new().into(), l),
        };
        (self.form, self.open, self.up) = (form, open, true);
    }

    fn window(&self) -> Option<Node<EditMsg>> {
        let l = &self.locale;
        let close = || EditMsg::Open(Open::Nothing);
        let cancel = || Button::new("Anuluj").weight(Weight::Quiet).sends(close());
        let form = || self.form.view(None).map(EditMsg::Form);
        let fits = |says: &str| Button::new(says).weight(Weight::Main).sends(EditMsg::Fits);
        let window = match &self.open {
            Open::Nothing => return None,
            Open::Add => {
                let own = |glyph, says: &str, message| parts::item(Some(glyph), says, "").sends(On::Press, message);
                return Some(
                    menu("add", "Dodaj", close())
                        .child(own("sitemap", "Jednostka…", EditMsg::Open(Open::Unit { new: true, id: "szp".into() })))
                        .child(own("user-plus", "Stanowisko…", EditMsg::Open(Open::Seat { new: true, id: "szp".into() })))
                        .child(own("users", "Osoby bez stanowiska (2)…", EditMsg::Open(Open::Without)))
                        .child(own("person", "Osoba bez konta…", EditMsg::Open(Open::Outside)))
                        .child(own("list", "Wklej listę…", EditMsg::From(From::Paste)))
                        .child(own("upload", "Wczytaj plik…", EditMsg::From(From::Import)))
                        .child(own("layers", "Gotowy układ…", EditMsg::From(From::Template))),
                );
            }
            Open::Changes => Window::new("changes", "Zmiany w szkicu").icon("list").child(if self.made.is_empty() { parts::nothing("edit", "Nic się jeszcze nie zmieniło".into(), "".into(), None) } else { changes(&self.made, Some(EditMsg::Drop)) }),
            Open::Save => {
                let when = parts::beside(
                    220,
                    [
                        parts::pick(!self.later, parts::tile("bolt", Tone::Data(1), ""), "Od razu", "Struktura zmienia się teraz. Wcześniejszy stan zostaje w historii.", EditMsg::Later(false), []),
                        parts::pick(self.later, parts::tile("calendar", Tone::Data(2), ""), "Od wybranego dnia", "Powstaje plan. Do tego dnia nic się nie zmienia.", EditMsg::Later(true), []),
                    ],
                );
                Window::new("save", "Zapisz zmiany")
                    .icon("save")
                    .child(changes(&self.made, Some(EditMsg::Drop)))
                    .child(parts::note(Tone::Warn, "Zostanie 1 wakat".into(), "Koordynator badań w nowym zespole. Zapisać i tak można.".into(), None))
                    .child(when)
                    .maybe(self.later.then(form))
                    .maybe(self.later.then(|| text("tv-hint", "Plan zatwierdza drugi administrator.")))
                    .foot([
                        Button::new("Zostaw jako szkic").weight(Weight::Quiet).sends(EditMsg::Keep),
                        boxed("tv-space"),
                        cancel(),
                        Button::new(if self.later { "Wyślij do zatwierdzenia" } else { "Zapisz" }).weight(Weight::Main).off(self.made.is_empty()).sends(EditMsg::Save),
                    ])
            }
            Open::Leave => {
                let many = l.count_of("zmianę|zmiany|zmian", self.made.len());
                return Some(question(l, "Odrzucić szkic?", format!("Stracisz {many}. Obowiązująca struktura zostaje bez zmian."), "Odrzuć szkic", true, EditMsg::Leave, close()));
            }
            Open::Unit { new, id } => {
                let remove = (!new).then(|| Button::new("Usuń").icon("trash").weight(Weight::Quiet).sends(EditMsg::Open(Open::Remove(id.clone()))));
                Window::new("unit", if *new { "Nowa jednostka" } else { "Jednostka" }).icon("sitemap").child(form()).foot(remove.into_iter().chain([boxed("tv-space"), cancel(), fits(if *new { "Dodaj" } else { "Gotowe" })]))
            }
            Open::Seat { new, id } => {
                let shut = (!new).then(|| Button::new("Zamknij stanowisko").weight(Weight::Quiet).sends(EditMsg::Open(Open::Shut(id.clone()))));
                Window::new("seat", if *new { "Nowe stanowisko" } else { "Stanowisko" }).icon("person").child(form()).foot(shut.into_iter().chain([boxed("tv-space"), cancel(), fits(if *new { "Dodaj" } else { "Gotowe" })]))
            }
            Open::Outside => Window::new("outside", "Osoba bez konta").icon("person").child(text("tv-hint", "Będzie widoczna w strukturze, ale nie zaloguje się i nie dostanie spraw do zatwierdzenia.")).child(form()).foot([cancel(), fits("Dodaj")]),
            Open::Without => Window::new("without", "Bez stanowiska").icon("users").child(things("Bez stanowiska", WITHOUT.map(|(who, about)| {
                Thing::new(who, parts::sized(parts::face(who), 30), who, about).does([Button::new("Przypisz").small().sends(EditMsg::Open(Open::Seat { new: true, id: "szp".into() }))])
            }))),
            Open::Remove(id) => {
                let unit = self.firm.unit(id)?;
                let (many, _) = self.firm.many(id);
                let above = unit.over.as_ref().and_then(|over| self.firm.unit(over)).map_or("".into(), |over| over.name.clone());
                Window::new("remove", format!("Usunąć: {}?", unit.name))
                    .icon("trash")
                    .child(text("", format!("Jest w niej {}. Co z nimi zrobić?", l.count_of("osoba|osoby|osób", many))))
                    .child(parts::beside(
                        220,
                        [
                            parts::pick(self.up, parts::tile("arrow-up", Tone::Data(1), ""), "Przenieś poziom wyżej", format!("Trafią do: {above}."), EditMsg::Up(true), []),
                            parts::pick(!self.up, parts::tile("x", Tone::Data(4), ""), "Zamknij ich stanowiska", "Zostaną bez stanowiska. Ich konta się nie zmienią.", EditMsg::Up(false), []),
                        ],
                    ))
                    .foot([cancel(), Button::new("Usuń jednostkę").weight(Weight::Final).sends(EditMsg::Fits)])
            }
            Open::Shut(id) => {
                let seat = self.firm.seat(id)?;
                let says = if seat.who.is_empty() { "To wakat, nikt nie straci miejsca.".into() } else { format!("{} zostanie bez stanowiska. Konto się nie zmieni.", seat.who) };
                return Some(question(l, format!("Zamknąć stanowisko: {}?", seat.title), says, "Zamknij stanowisko", true, EditMsg::Fits, close()));
            }
        };
        Some(window.keeps(self.form.touched()).node(l, close()))
    }

    /// What the open window was filled in with becomes a step of the draft.
    fn fits(&mut self, cx: &mut Cx<EditMsg>) {
        let open = self.open.clone();
        if !matches!(open, Open::Remove(_) | Open::Shut(_)) && self.form.read(None, cx).is_none() {
            return;
        }
        let says = |id: &str| picked(&self.form, id).unwrap_or_default();
        let unit_of = |firm: &Firm, name: &str| firm.units.iter().find(|unit| *unit.name == *name).map(|unit| unit.id.clone());
        let next: Str = format!("x{}", self.past.len()).into();
        match open {
            Open::Unit { new, id } => {
                let (name, sort, over, lead) = (says("name"), says("sort"), unit_of(&self.firm, &says("over")), says("lead"));
                let change = if new { Change::new("users", format!("Nowa jednostka: {name}"), says("over")) } else { Change::new("edit", format!("Zmieniona jednostka: {name}"), says("over")) };
                self.does(change, move |firm| {
                    if new {
                        let who = if *lead == *VACANT { "".into() } else { lead };
                        firm.units.push(Unit { id: next.clone(), over, sort, name, changed: true });
                        firm.seats.push(Seat { id: format!("{next}-lead").into(), unit: next, title: "Kierownik".into(), who, role: "Kierownik".into(), is: Is::Lead, changed: true });
                    } else if let Some(unit) = firm.units.iter_mut().find(|unit| unit.id == id) {
                        (unit.name, unit.sort, unit.over, unit.changed) = (name, sort, over.filter(|over| *over != unit.id), true);
                    }
                }, cx);
            }
            Open::Seat { new, id } => {
                let who = says("who");
                let seat = Seat {
                    id: if new { next } else { id.clone() },
                    unit: unit_of(&self.firm, &says("unit")).unwrap_or_default(),
                    title: says("title"),
                    who: if *who == *VACANT { "".into() } else { who.clone() },
                    role: says("role"),
                    is: PLACES.iter().find(|(name, _)| **name == *says("is")).map_or(Is::Member, |(_, is)| *is),
                    changed: true,
                };
                let change = Change::new(if new { "plus" } else { "person" }, format!("{}: {}", if new { "Nowe stanowisko" } else { "Zmienione stanowisko" }, seat.title), format!("{}, {}", says("unit"), who));
                self.does(change, move |firm| match firm.seats.iter_mut().find(|own| own.id == seat.id) {
                    Some(own) => *own = seat,
                    None => firm.seats.push(seat),
                }, cx);
            }
            Open::Outside => {
                let (who, unit) = (says("name"), unit_of(&self.firm, &says("unit")).unwrap_or_default());
                let change = Change::new("person", format!("Osoba bez konta: {who}"), says("unit"));
                self.does(change, move |firm| firm.seats.push(Seat { id: next, unit, title: "Osoba z zewnątrz".into(), who, role: "Specjalista".into(), is: Is::Member, changed: true }), cx);
            }
            Open::Remove(id) => {
                let up = self.up;
                let name = self.firm.unit(&id).map_or("".into(), |unit| unit.name.clone());
                self.does(Change::new("trash", format!("Usunięta jednostka: {name}"), if up { "Osoby przeszły poziom wyżej" } else { "Osoby zostały bez stanowiska" }), move |firm| {
                    let over = firm.unit(&id).and_then(|unit| unit.over.clone());
                    firm.units.retain(|unit| unit.id != id);
                    for unit in firm.units.iter_mut().filter(|unit| unit.over.as_ref() == Some(&id)) {
                        unit.over = over.clone();
                    }
                    if up {
                        for seat in firm.seats.iter_mut().filter(|seat| seat.unit == id) {
                            (seat.unit, seat.is, seat.changed) = (over.clone().unwrap_or_default(), Is::Member, true);
                        }
                    } else {
                        firm.seats.retain(|seat| seat.unit != id);
                    }
                }, cx);
            }
            Open::Shut(id) => {
                let (title, who) = self.firm.seat(&id).map_or(Default::default(), |seat| (seat.title.clone(), seat.who.clone()));
                self.does(Change::new("x", format!("Zamknięte stanowisko: {title}"), who), move |firm| firm.seats.retain(|seat| seat.id != id), cx);
            }
            _ => {}
        }
    }

    fn acts(&mut self, id: Str, what: &str, cx: &mut Cx<EditMsg>) {
        match what {
            "unit" => self.opens(Open::Unit { new: true, id }),
            "seat" => self.opens(Open::Seat { new: true, id }),
            "remove" => self.opens(Open::Remove(id)),
            "shut" => self.opens(Open::Shut(id)),
            _ => {
                let next = self.past.len();
                if let Some(seat) = self.firm.seat(&id).cloned() {
                    let change = Change::new("copy", format!("Nowe stanowisko: {}", seat.title), "Wakat");
                    self.does(change, |firm| firm.seats.push(Seat { id: format!("x{next}").into(), who: "".into(), is: if seat.is == Is::Lead { Is::Member } else { seat.is }, changed: true, ..seat }), cx);
                } else if let Some(unit) = self.firm.unit(&id).cloned() {
                    let change = Change::new("copy", format!("Nowa jednostka: {} (kopia)", unit.name), "Te same stanowiska, wszystkie wolne");
                    self.does(change, |firm| {
                        let own: Str = format!("x{next}").into();
                        let seats: Vec<Seat> = firm.within(&unit.id).enumerate().map(|(at, seat)| Seat { id: format!("x{next}-{at}").into(), unit: own.clone(), who: "".into(), changed: true, ..seat.clone() }).collect();
                        firm.seats.extend(seats);
                        firm.units.push(Unit { id: own, name: format!("{} (kopia)", unit.name).into(), changed: true, ..unit });
                    }, cx);
                }
            }
        }
    }

    /// A card was carried to somebody else.
    fn moved(&mut self, id: Str, under: Str, cx: &mut Cx<EditMsg>) {
        if self.persons {
            let Some((seat, boss)) = self.firm.seat(&id).cloned().zip(self.firm.seat(&under).cloned()) else { return };
            let name = if seat.who.is_empty() { seat.title.clone() } else { seat.who.clone() };
            let change = Change::new("move", format!("{name}: nowy przełożony"), if boss.who.is_empty() { boss.title.clone() } else { boss.who.clone() });
            self.does(change, move |firm| {
                if let Some(seat) = firm.seats.iter_mut().find(|own| own.id == id) {
                    (seat.unit, seat.is, seat.changed) = (boss.unit, if seat.is == Is::Lead { Is::Member } else { seat.is }, true);
                }
            }, cx);
        } else {
            let name = |firm: &Firm, id: &str| firm.unit(id).map_or("".into(), |unit| unit.name.clone());
            let change = Change::new("move", format!("Przeniesione: {}", name(&self.firm, &id)), format!("Teraz należy do: {}", name(&self.firm, &under)));
            self.does(change, move |firm| {
                if let Some(unit) = firm.units.iter_mut().find(|unit| unit.id == id) {
                    (unit.over, unit.changed) = (Some(under), true);
                }
            }, cx);
        }
    }

    fn done(&self, says: &str, cx: &mut Cx<EditMsg>) {
        cx.emit("saved", vec![("says".into(), Value::Text(says.into()))]);
    }
}

impl Control for Edit {
    type Msg = EditMsg;

    fn view(&self) -> Node<EditMsg> {
        let step = |glyph, says: &str, message, off| Button::new(says).icon(glyph).bare().weight(Weight::Quiet).off(off).sends(message);
        let head = Head::new("Zmiana struktury")
            .icon("edit", Family::Work)
            .trail(trail("Droga", &[("Struktura organizacyjna".into(), if self.made.is_empty() { EditMsg::Leave } else { EditMsg::Open(Open::Leave) })], "Zmiana struktury".into()))
            .state(parts::state(Tone::Accent, "szkic, widzisz go tylko Ty".into()))
            .does([
                step("undo", "Cofnij", EditMsg::Undo, self.past.is_empty()),
                step("redo", "Ponów", EditMsg::Redo, self.next.is_empty()),
                Button::new(self.locale.count_of("zmiana|zmiany|zmian", self.made.len())).icon("list").brief().off(self.made.is_empty()).sends(EditMsg::Open(Open::Changes)),
                Button::new("Dodaj").icon("plus").after("chevron-down").sends(EditMsg::Open(Open::Add)).key("add").attr("aria-haspopup", "menu"),
                Button::new("Zapisz…").weight(Weight::Main).off(self.made.is_empty()).sends(EditMsg::Open(Open::Save)),
            ])
            .tall();
        let above = self.begin.as_ref().map(|begin| begin.view(EditMsg::Begin)).or_else(|| self.window());
        boxed("").child(page(head, [self.org.view(EditMsg::Org)])).maybe(above)
    }

    fn update(&mut self, message: EditMsg, cx: &mut Cx<EditMsg>) {
        match message {
            EditMsg::Open(open) => self.opens(open),
            EditMsg::Org(message) => {
                for (name, data) in self.org.update(message, cx, EditMsg::Org) {
                    let says = |at: usize| -> Str { data.get(at).and_then(|(_, value)| value.text()).unwrap_or("").into() };
                    match name {
                        "turn" => {
                            self.persons = &*says(0) == "people";
                            self.lays();
                        }
                        "open" => self.opens(if self.persons { Open::Seat { new: false, id: says(0) } } else { Open::Unit { new: false, id: says(0) } }),
                        "act" => self.acts(says(0), &says(1), cx),
                        "move" => self.moved(says(0), says(1), cx),
                        _ => {}
                    }
                }
            }
            EditMsg::Form(message) => cx.inside(EditMsg::Form, |cx| self.form.update(message, cx)),
            EditMsg::Begin(message) => {
                let Some(begin) = &mut self.begin else { return };
                for (name, data) in begin.update(message, cx, EditMsg::Begin) {
                    match name {
                        "close" => self.begin = None,
                        "done" => {
                            self.begin = None;
                            let says: Str = data.first().and_then(|(_, value)| value.text()).unwrap_or("").into();
                            return self.does(Change::new("layers", says, "Szpital"), |_| (), cx);
                        }
                        _ => {}
                    }
                }
            }
            EditMsg::From(from) => {
                self.open = Open::Nothing;
                self.begins(from);
            }
            EditMsg::Undo => self.goes(true, cx),
            EditMsg::Redo => self.goes(false, cx),
            EditMsg::Drop(at) => {
                self.past.push((self.firm.clone(), self.made.clone()));
                self.made.remove(at);
                if self.made.is_empty() {
                    (self.firm, self.open) = (Firm::new(), Open::Nothing);
                    self.redraws(cx);
                }
            }
            EditMsg::Up(up) => self.up = up,
            EditMsg::Later(later) => self.later = later,
            EditMsg::Fits => self.fits(cx),
            EditMsg::Save if self.later => {
                if self.form.read(None, cx).is_some() {
                    self.done("Plan czeka na zatwierdzenie przez drugiego administratora", cx);
                }
            }
            EditMsg::Save => self.done("Zapisano. Nowa struktura już obowiązuje", cx),
            EditMsg::Keep => self.done("Szkic czeka w zakładce „Zmiany”", cx),
            EditMsg::Leave => cx.emit("back", Vec::new()),
        }
    }
}
