// =============================================================================
// File: tentaflow-view-web/src/drafts/structure/begin.rs
// Purpose: The structure from somewhere else: a ready one, a pasted list, a file;
//          and the way out, as a page to print, a picture or a table.
// =============================================================================

use tentaflow_view::cards::{figures, Figure};
use tentaflow_view::data::{Choice, Field, FieldKind, Tone, Value, Wants};
use tentaflow_view::files::{Files, FilesMsg};
use tentaflow_view::form::{Form, FormMsg};
use tentaflow_view::node::{boxed, text, Place};
use tentaflow_view::org::{Org, OrgMsg, Post};
use tentaflow_view::parts::{self, Button, Weight};
use tentaflow_view::things::{things, Thing};
use tentaflow_view::windows::{Size, Window};
use tentaflow_view::{Control, Cx, Locale, Nested, Node, Str};

use super::super::picked;
use super::data::Firm;
use super::one_of;

#[derive(Clone, Debug, PartialEq)]
pub enum From {
    Nothing,
    Template,
    Paste,
    Import,
    /// All of it, or one unit.
    Export(Option<Str>),
}

#[derive(Clone, Debug)]
pub enum BeginMsg {
    Pick(usize),
    Form(FormMsg),
    Files(FilesMsg),
    Org(OrgMsg),
    /// What to do with a row of the file nobody understands.
    Solve(usize, usize),
    Read,
    Close,
    Done,
}

pub struct Begin {
    locale: Locale,
    from: From,
    pick: usize,
    form: Form,
    files: Files,
    /// How the pasted list will look.
    org: Nested<Org>,
    read: bool,
    solved: [Option<usize>; 2],
}

const PASTED: &str = "Szpital: Halina Wrzos\n  Pion medyczny: Adam Górski\n    Zakład Radiologii: Tomasz Zieliński\n      Lekarz opisujący: Jan Wójcik\n      Koordynator badań\n    Oddział Chirurgii: Beata Sarna\n  Pion administracyjny: Paweł Jawor\n    Rejestracja: Zofia Baran";
const TEMPLATES: [(&str, &str, &str); 3] = [("Szpital", "building", "Dyrekcja, trzy piony, oddziały i zakłady"), ("Przychodnia", "home", "Kierownik, poradnie i rejestracja"), ("Firma z działami", "briefcase", "Zarząd i działy ze stanowiskami")];
const KINDS: [(&str, &str, &str); 5] = [("PDF", "file-text", "Do druku"), ("PNG", "image", "Obraz"), ("SVG", "graph", "Rysunek"), ("Excel", "table", "Tabela"), ("CSV", "file", "Dane")];
/// Rows of the file with a question: what is wrong and what can be done.
const ASKS: [(&str, &str, [&str; 2]); 2] = [
    ("Wiersz 14: nie ma konta „k.mazur2”", "Najbliżej jest Katarzyna Mazur.", ["To Katarzyna Mazur", "Zostaw wakat"]),
    ("Wiersz 31: nie ma jednostki „Apteka”", "Jednostki nadrzędnej nie ma ani w pliku, ani w strukturze.", ["Załóż Aptekę", "Pomiń wiersz"]),
];

/// The tree of a pasted list: a line is a unit or a post, two spaces mean under.
fn tree(text: &str) -> Vec<Post> {
    let mut way: Vec<(usize, String)> = Vec::new();
    let mut all = Vec::new();
    for (at, line) in text.lines().enumerate().filter(|(_, line)| !line.trim().is_empty()) {
        let deep = line.len() - line.trim_start().len();
        way.retain(|(own, _)| *own < deep);
        let (title, who) = line.trim().split_once(':').unwrap_or((line.trim(), ""));
        let id = at.to_string();
        all.push(Post::new(id.clone(), way.last().map(|(_, id)| &**id), who.trim(), title.trim(), ""));
        way.push((deep, id));
    }
    all
}

impl Begin {
    pub fn new(from: From, state: &str, locale: Locale) -> Begin {
        let units = || Firm::new().units.into_iter().map(|unit| unit.name);
        let fields = match &from {
            From::Template => vec![Field::new("mode", "Co z tym, co już jest", one_of(["Dołóż obok", "Zastąp wszystko"])).required()],
            From::Paste => vec![Field::new("list", "Lista", FieldKind::Long).required(), Field::new("under", "Wstaw do", one_of(units())).required()],
            From::Import => vec![Field::new("mode", "Co zrobić", FieldKind::Choice([Choice::new("add", "Uzupełnij i popraw", Tone::Plain), Choice::new("replace", "Plik zastępuje wszystko", Tone::Plain)].into())).required()],
            _ => vec![
                Field::new("part", "Co", one_of(units())).required(),
                Field::new("look", "Jak narysować", one_of(["Jednostki z twarzami zespołu", "Osoby i ich przełożeni", "Same nazwy jednostek"])).required(),
                Field::new("paper", "Papier", one_of(["A4 poziomo", "A3 poziomo", "A2 poziomo", "Jedna długa strona"])).required().short(),
                Field::new("ground", "Tło", one_of(["Jasne", "Ciemne"])).required().short(),
                Field::new("names", "Nazwiska", FieldKind::Bool).about("Bez nich zostają same stanowiska."),
            ],
        };
        let part = if let From::Export(Some(unit)) = &from { unit.clone() } else { "Szpital".into() };
        let word = |says: &str| Value::Text(says.into());
        let form = Form::new("begin", fields.into(), locale.clone());
        let form = match &from {
            From::Template => form.with("mode", word("Dołóż obok")),
            From::Paste => form.with("list", word(PASTED)).with("under", word("Szpital")),
            From::Import => form.with("mode", word("add")),
            _ => form.with("part", Value::Text(part)).with("look", word("Jednostki z twarzami zespołu")).with("paper", word("A3 poziomo")).with("ground", word("Jasne")).with("names", Value::Bool(true)),
        };
        let files = Files::new(Wants::ends(&["csv", "xlsx"]).most(900e3), locale.clone()).label("Plik CSV albo Excel").about("Najprościej wziąć eksport, poprawić go w Excelu i wczytać z powrotem.");
        let org = Org::new(locale.clone(), "Podgląd").with(&tree(PASTED));
        Begin { from, pick: 0, form, files, org: Nested::new("shows", org), read: state.split(',').any(|word| word == "read"), solved: [None; 2], locale }
    }

    fn template(&self) -> Vec<Node<BeginMsg>> {
        vec![parts::beside(170, TEMPLATES.into_iter().enumerate().map(|(at, (name, glyph, says))| parts::pick(at == self.pick, parts::tile(glyph, Tone::Data(at as u8 + 1), ""), name, says, BeginMsg::Pick(at), []))), self.fields(&["mode"]), text("tv-hint", "Powstaną jednostki i puste stanowiska. Osoby przypiszesz potem.")]
    }

    fn fields(&self, ids: &[&str]) -> Node<BeginMsg> {
        self.form.view(Some(&ids.iter().map(|id| Str::from(*id)).collect::<Vec<_>>())).map(BeginMsg::Form)
    }

    fn import(&self) -> Vec<Node<BeginMsg>> {
        if !self.read {
            return vec![self.files.view().map(BeginMsg::Files), self.fields(&["mode"])];
        }
        let figure = |name: &'static str, says: &'static str| Figure::new(name, says).node();
        let asks = ASKS.into_iter().enumerate().map(|(at, (what, says, ways))| {
            Thing::new(what, parts::tile("alert", if self.solved[at].is_some() { Tone::Good } else { Tone::Warn }, ""), what, says)
                .does(ways.into_iter().enumerate().map(|(way, says)| Button::new(says).small().on(self.solved[at] == Some(way)).sends(BeginMsg::Solve(at, way))))
        });
        vec![
            parts::hero(parts::tile("table", Tone::Good, ""), "kadry-grudzien.xlsx", "52 wiersze", Some(Button::new("Inny plik").small().sends(BeginMsg::Read))),
            figures([figure("Dodane", "3"), figure("Zmienione", "5"), figure("Bez zmian", "42"), figure("Do rozstrzygnięcia", if self.solved.iter().all(Option::is_some) { "0" } else { "2" })]),
            parts::part("Do rozstrzygnięcia", "", things("Do rozstrzygnięcia", asks)),
            self.fields(&["mode"]),
        ]
    }
}

impl Control for Begin {
    type Msg = BeginMsg;

    fn view(&self) -> Node<BeginMsg> {
        let cancel = Button::new("Anuluj").weight(Weight::Quiet).sends(BeginMsg::Close);
        let foot = |says: &str, off| [cancel, Button::new(says).weight(Weight::Main).off(off).sends(BeginMsg::Done)];
        let window = |title: &str, icon, size, body: Vec<Node<BeginMsg>>| body.into_iter().fold(Window::new("begin", title).icon(icon).size(size), Window::child);
        let window = match &self.from {
            From::Template => window("Gotowy układ", "layers", Size::Plain, self.template()).foot(foot("Wstaw do szkicu", false)),
            From::Paste => {
                let shows = parts::labelled("Tak będzie wyglądać", "", boxed("").place(Place::H(330.0)).child(self.org.view(BeginMsg::Org)));
                window("Wklej listę", "list", Size::Wide, vec![text("tv-hint", "Każdy wiersz to jednostka albo stanowisko. Wcięcie znaczy „pod spodem”, po dwukropku wpisz osobę."), parts::beside(300, [self.fields(&["list", "under"]), boxed("tv-form").child(shows)])]).foot(foot("Wstaw do szkicu", false))
            }
            From::Import => window("Wczytaj plik", "upload", if self.read { Size::Wide } else { Size::Plain }, self.import()).foot(foot("Wczytaj do szkicu", !self.read || self.solved.iter().any(Option::is_none))),
            _ => {
                let kinds = parts::beside(84, KINDS.into_iter().enumerate().map(|(at, (name, glyph, says))| parts::pick(at == self.pick, parts::tile(glyph, Tone::Data(at as u8 + 1), ""), name, says, BeginMsg::Pick(at), [])));
                let fields: &[&str] = match self.pick {
                    0 => &["part", "look", "paper", "ground", "names"],
                    1 | 2 => &["part", "look", "ground", "names"],
                    _ => &["part"],
                };
                window("Eksport struktury", "download", Size::Plain, vec![kinds, self.fields(fields)]).foot(foot(if self.pick == 0 { "Zapisz PDF" } else { "Pobierz" }, false))
            }
        };
        window.keeps(self.form.touched()).node(&self.locale, BeginMsg::Close)
    }

    fn update(&mut self, message: BeginMsg, cx: &mut Cx<BeginMsg>) {
        match message {
            BeginMsg::Pick(at) => self.pick = at,
            BeginMsg::Form(message) => {
                cx.inside(BeginMsg::Form, |cx| self.form.update(message, cx));
                if self.from == From::Paste {
                    let posts = tree(&picked(&self.form, "list").unwrap_or_default());
                    self.org.update(OrgMsg::Set(posts.into()), cx, BeginMsg::Org);
                }
            }
            BeginMsg::Files(message) => {
                cx.inside(BeginMsg::Files, |cx| self.files.update(message, cx));
                self.read |= !self.files.is_empty();
            }
            BeginMsg::Org(message) => drop(self.org.update(message, cx, BeginMsg::Org)),
            BeginMsg::Solve(at, way) => self.solved[at] = Some(way),
            BeginMsg::Read => self.read = false,
            BeginMsg::Close => cx.emit("close", Vec::new()),
            BeginMsg::Done => {
                let says = match (&self.from, self.pick) {
                    (From::Template, at) => format!("Wstawiono układ: {}", TEMPLATES[at].0),
                    (From::Paste, _) => "Wstawiono listę".into(),
                    (From::Import, _) => "Wczytano plik".into(),
                    (_, 0) => "Zapisano PDF".into(),
                    (_, at) => format!("Pobrano plik {}", KINDS[at].0),
                };
                cx.emit("done", vec![("says".into(), Value::Text(says.into()))]);
            }
        }
    }
}
