// =============================================================================
// File: tentaflow-view-web/src/drafts/structure/roles.rs
// Purpose: The words the structure is made of: roles of posts and sorts of units.
//          Each is changed in a window, and one in use is replaced by another
//          before it goes away.
// =============================================================================

use tentaflow_view::data::{Field, FieldKind, Tone, Value};
use tentaflow_view::form::{Form, FormMsg};
use tentaflow_view::node::{boxed, text};
use tentaflow_view::parts::{self, Button, Weight};
use tentaflow_view::things::{things, Thing};
use tentaflow_view::windows::{Size, Window};
use tentaflow_view::{Control, Cx, Locale, Node, Say, Str};

use super::data::{Firm, ROLES, SORTS};
use super::one_of;

const SEES: [&str; 5] = ["cała organizacja", "swój dział", "swój zespół", "przydzielone sprawy", "tylko swoje"];
const LANGUAGES: [(&str, &str); 4] = [("en", "Po angielsku"), ("de", "Po niemiecku"), ("fr", "Po francusku"), ("es", "Po hiszpańsku")];

#[derive(Clone, Copy, Debug, PartialEq)]
enum Open {
    Nothing,
    Role(Option<usize>),
    Sort(Option<usize>),
    /// One in use goes away; another takes its place.
    Out(bool, usize),
}

#[derive(Clone, Debug)]
pub enum RolesMsg {
    Role(Option<usize>),
    Sort(Option<usize>),
    /// Wider or narrower than its neighbour.
    Move(usize, bool),
    Form(FormMsg),
    Names,
    Out,
    Close,
    Save,
}

pub struct Roles {
    locale: Locale,
    /// How many posts have each role, and how many units are of each sort.
    many: Vec<usize>,
    sorts: Vec<(&'static str, &'static str, usize)>,
    open: Open,
    form: Form,
    names: bool,
}

impl Roles {
    pub fn new(firm: &Firm, state: &str, locale: Locale) -> Roles {
        let many = ROLES.iter().map(|(name, ..)| firm.seats.iter().filter(|seat| *seat.role == **name).count()).collect();
        let sorts = SORTS.iter().map(|(name, glyph)| (*name, *glyph, firm.units.iter().filter(|unit| *unit.sort == **name).count())).collect();
        let mut roles = Roles { many, sorts, open: Open::Nothing, form: Form::new("role", Vec::new().into(), locale.clone()), names: false, locale };
        let has = |word: &str| state.split(',').any(|own| own == word);
        if has("roles") && has("one") {
            roles.opens(Open::Role(Some(1)));
            roles.names = true;
        } else if has("sort") {
            roles.opens(Open::Sort(Some(2)));
        } else if has("out") {
            roles.opens(Open::Out(false, 2));
        }
        roles
    }

    fn opens(&mut self, open: Open) {
        let word = |says: &str| Value::Text(says.into());
        let l = self.locale.clone();
        self.names = false;
        self.form = match open {
            Open::Nothing => return self.open = open,
            Open::Role(at) => {
                let own = at.map(|at| ROLES[at]);
                let fields = [
                    Field::new("name", "Nazwa", FieldKind::Text).required(),
                    Field::new("about", "Za co odpowiada", FieldKind::Long),
                    Field::new("leads", "Kieruje innymi", FieldKind::Bool).about("Sprawy do zatwierdzenia trafiają do osoby z taką rolą."),
                    Field::new("sees", "Co proponować przy nadawaniu uprawnień", one_of(SEES)).required().about("To tylko podpowiedź, sama nie daje dostępu."),
                    Field::new("on", "Można ją wybierać", FieldKind::Bool).about("Wyłączona znika z list, w historii zostaje."),
                ];
                let fields = fields.into_iter().chain(LANGUAGES.map(|(id, name)| Field::new(id, name, FieldKind::Text).short()));
                let form = Form::new("role", fields.collect(), l).with("sees", word(own.map_or("tylko swoje", |(_, sees, _)| sees))).with("leads", Value::Bool(own.is_some_and(|(.., leads)| leads))).with("on", Value::Bool(true));
                match own {
                    Some((name, ..)) => form.with("name", word(name)).with("about", word("Prowadzi zakład, pracownię albo dział i zatwierdza sprawy swojego zespołu.")).with("en", word("Head")),
                    None => form,
                }
            }
            Open::Sort(at) => {
                let own = at.map(|at| self.sorts[at]);
                let pictures = ["Budynek", "Warstwy", "Siatka", "Dom", "Teczka", "Probówka", "Osoby"];
                let form = Form::new("sort", vec![Field::new("name", "Nazwa", FieldKind::Text).required().hint("Klinika"), Field::new("picture", "Obrazek", one_of(pictures)).required()].into(), l);
                match own {
                    Some((name, ..)) => form.with("name", word(name)).with("picture", word(pictures[at.unwrap_or(0)])),
                    None => form.with("picture", word(pictures[6])),
                }
            }
            Open::Out(role, at) => {
                let others: Vec<&str> = if role { ROLES.iter().map(|(name, ..)| *name).collect() } else { self.sorts.iter().map(|(name, ..)| *name).collect() };
                let others: Vec<&str> = others.into_iter().enumerate().filter(|(other, _)| *other != at).map(|(_, name)| name).collect();
                Form::new("out", vec![Field::new("instead", "Zamień na", one_of(&others)).required()].into(), l).with("instead", word(others[others.len().min(5) - 1]))
            }
        };
        self.open = open;
    }

    fn window(&self) -> Option<Node<RolesMsg>> {
        let cancel = Button::new("Anuluj").weight(Weight::Quiet).sends(RolesMsg::Close);
        let save = |new: bool| Button::new(if new { "Dodaj" } else { "Zapisz" }).weight(Weight::Main).sends(RolesMsg::Save);
        let out = || Button::new("Usuń").icon("trash").weight(Weight::Quiet).sends(RolesMsg::Out);
        let form = |ids: &[&str]| self.form.view(Some(&ids.iter().map(|id| Str::from(*id)).collect::<Vec<_>>())).map(RolesMsg::Form);
        let window = match self.open {
            Open::Nothing => return None,
            Open::Role(at) => {
                let names = LANGUAGES.map(|(id, _)| id);
                Window::new("role", if at.is_some() { "Rola" } else { "Nowa rola" })
                    .icon("tag")
                    .child(form(&["name", "about", "leads", "sees", "on"]))
                    .child(parts::fold("Nazwy w innych językach".into(), if at.is_some() { "1 z 4".into() } else { "".into() }, self.names, RolesMsg::Names, form(&names)))
                    .foot(at.map(|_| out()).into_iter().chain([boxed("tv-space"), cancel, save(at.is_none())]))
            }
            Open::Sort(at) => Window::new("sort", if at.is_some() { "Rodzaj jednostki" } else { "Nowy rodzaj jednostki" }).icon("layers").size(Size::Small).child(form(&["name", "picture"])).foot(at.map(|_| out()).into_iter().chain([boxed("tv-space"), cancel, save(at.is_none())])),
            Open::Out(role, at) => {
                let (name, many) = if role { (ROLES[at].0, self.locale.count_of("stanowisko|stanowiska|stanowisk", self.many[at])) } else { (self.sorts[at].0, self.locale.count_of("jednostka|jednostki|jednostek", self.sorts[at].2)) };
                Window::new("out", format!("Usunąć: {name}?")).icon("trash").size(Size::Small).child(text("", if role { format!("Tę rolę ma dziś {many}. Wybierz, co ma być zamiast niej.") } else { format!("Ten rodzaj ma dziś {many}. Wybierz, co ma być zamiast niego.") })).child(form(&["instead"])).foot([cancel, Button::new("Zamień i usuń").weight(Weight::Final).sends(RolesMsg::Save)])
            }
        };
        Some(window.keeps(self.form.touched()).node(&self.locale, RolesMsg::Close))
    }
}

impl Control for Roles {
    type Msg = RolesMsg;

    fn view(&self) -> Node<RolesMsg> {
        let l = &self.locale;
        let roles = ROLES.into_iter().enumerate().map(|(at, (name, sees, leads))| {
            let line = Thing::new(name, parts::tile("tag", if leads { Tone::Accent } else { Tone::Plain }, ""), name, format!("{} · widzi: {sees}", l.count_of("stanowisko|stanowiska|stanowisk", self.many[at]))).opens(RolesMsg::Role(Some(at)));
            if leads { line.state(parts::tag(Tone::Accent, "kieruje".into())) } else { line }
        });
        let last = self.sorts.len() - 1;
        let sorts = self.sorts.iter().enumerate().map(|(at, (name, glyph, many))| {
            let step = |glyph, says: &str, up, off| Button::new(format!("{says}: {name}")).icon(glyph).bare().small().weight(Weight::Quiet).off(off).sends(RolesMsg::Move(at, up));
            Thing::new(*name, parts::tile(glyph, Tone::Plain, ""), *name, l.count_of("jednostka|jednostki|jednostek", *many)).opens(RolesMsg::Sort(Some(at))).does([step("arrow-up", "Wyżej", true, at == 0), step("arrow-down", "Niżej", false, at == last)])
        });
        parts::split(
            true,
            parts::card("Role stanowisk".into(), None).child(things("Role stanowisk", roles)),
            parts::card("Rodzaje jednostek".into(), Some(Button::new("Nowy rodzaj").icon("plus").small().sends(RolesMsg::Sort(None)))).child(things("Rodzaje jednostek", sorts)).child(text("tv-hint", "Kolejność od największej do najmniejszej. Dzięki niej proces może wskazać „najbliższy pion nad tą osobą”.")),
        )
        .maybe(self.window())
    }

    fn update(&mut self, message: RolesMsg, cx: &mut Cx<RolesMsg>) {
        match message {
            RolesMsg::Role(at) => self.opens(Open::Role(at)),
            RolesMsg::Sort(at) => self.opens(Open::Sort(at)),
            RolesMsg::Move(at, up) => self.sorts.swap(at, if up { at - 1 } else { at + 1 }),
            RolesMsg::Form(message) => cx.inside(RolesMsg::Form, |cx| self.form.update(message, cx)),
            RolesMsg::Names => self.names = !self.names,
            RolesMsg::Out => match self.open {
                Open::Role(Some(at)) => self.opens(Open::Out(true, at)),
                Open::Sort(Some(at)) => self.opens(Open::Out(false, at)),
                _ => {}
            },
            RolesMsg::Close => self.open = Open::Nothing,
            RolesMsg::Save => {
                if self.form.read(None, cx).is_some() {
                    cx.say(Say::good(if matches!(self.open, Open::Out(..)) { "Zamieniono i usunięto" } else { "Zapisano" }));
                    self.open = Open::Nothing;
                }
            }
        }
    }
}
