// =============================================================================
// File: tentaflow-view-web/src/drafts/addons/add.rs
// Purpose: Adding an addon: from the catalogue or from a file, and what has to be
//          known before it starts. One company has one addon, so its data are
//          typed once for the calendar, the mail, the talks and the files.
// =============================================================================

use std::rc::Rc;

use tentaflow_view::data::{Choice, Field, FieldKind, Memory, Tone, Value, Wants};
use tentaflow_view::files::{Files, FilesMsg};
use tentaflow_view::parts::{self, Button};
use tentaflow_view::things::{things, Thing};
use tentaflow_view::windows::{Size, Window};
use tentaflow_view::wizard::{Step, Wizard, WizardMsg};
use tentaflow_view::{Control, Cx, Locale, Nested, Node, Str};

use super::super::{reach_fields, Reach, GOOGLE, MICROSOFT};
use super::{google, office, plain, Addon, Sort};

#[derive(Clone, Debug)]
pub enum AddMsg {
    Search(Str),
    Take(usize),
    Files(FilesMsg),
    Close,
    Wizard(WizardMsg),
}

pub struct Add {
    locale: Locale,
    all: Vec<Addon>,
    had: Vec<Str>,
    search: Str,
    files: Files,
    chosen: Option<usize>,
    wizard: Option<Nested<Wizard>>,
}

/// Whose account an addon works on.
pub fn whose() -> Field {
    let ways = [
        Choice::new("own", "Każdy swoim kontem", Tone::Plain).icon("user").about("Każdy łączy konto w „Moje konto” i widzi tylko swoje dane."),
        Choice::new("shared", "Jedno wspólne konto", Tone::Plain).icon("users").about("Łączysz je Ty. Wszyscy widzą to samo, na przykład kalendarz sal."),
    ];
    Field::new("whose", "Kto się loguje", FieldKind::Choice(ways.into())).required()
}

/// What the other company gives when the program is registered there.
pub fn registration(microsoft: bool) -> Vec<Field> {
    let tenant = Field::new("tenant", "Identyfikator katalogu (tenant)", FieldKind::Text).required().hint("00000000-0000-0000-0000-000000000000");
    let mut fields = vec![Field::new("back", "Adres zwrotny", FieldKind::Text).given().about("Wklej go tam jako „Redirect URI”, typ „Web”.")];
    fields.extend(microsoft.then_some(tenant));
    fields.extend([
        Field::new("client", "Identyfikator aplikacji (client)", FieldKind::Text).required(),
        Field::new("key", "Klucz tajny", FieldKind::Secret).required(),
        Field::new("until", "Klucz ważny do", FieldKind::Time { clock: false }).about("Przypomnimy 30 dni wcześniej."),
    ]);
    fields
}

pub fn back_address(name: &str) -> Value {
    Value::Text(format!("https://tentaflow.szpital.example/oauth/{}", if name.starts_with("Microsoft") { "microsoft" } else { "google" }).into())
}

fn seen() -> Field {
    Field::new("who", "Kto ma go widzieć", FieldKind::Tags).hint("Wszyscy. Wpisz grupę, żeby zawęzić")
}

fn wizard(one: &Addon, locale: &Locale) -> Wizard {
    let last = Step::new("Podsumowanie", "Sprawdź i dodaj", &[]);
    if one.sort != Sort::Suite {
        let steps = vec![Step::new("Dostęp", "Kto z niego skorzysta?", &["name", "who"]).about(one.about), last];
        return Wizard::new(Rc::new(Memory::new(vec![Field::new("name", "Nazwa", FieldKind::Text).required(), seen()])), &format!("Dodaj {}", one.name), "Dodaj", steps, locale.clone())
            .icon(one.icon)
            .with("name", Value::Text(one.name.clone()));
    }
    let microsoft = one.name.starts_with("Microsoft");
    let (reach, place): (&[Reach], _) = if microsoft { (&MICROSOFT, "Microsoft Entra") } else { (&GOOGLE, "Google Cloud") };
    let mut fields = vec![whose()];
    fields.extend(registration(microsoft));
    let data: Vec<Str> = fields[1..].iter().map(|field| field.id.clone()).collect();
    let data: Vec<&str> = data.iter().map(|id| &**id).collect();
    fields.push(seen());
    fields.extend(reach_fields(reach));
    let access: Vec<&str> = std::iter::once("who").chain(reach.iter().map(|(id, ..)| *id)).collect();
    let steps = vec![
        Step::new("Logowanie", "Na czyim koncie ma pracować?", &["whose"]),
        Step::new("Rejestracja", &format!("Zarejestruj TentaFlow w {place}"), &data).about("Załóż tam nową aplikację i przepisz jej dane. Robi się to raz."),
        Step::new("Dostęp", "Kto i do czego?", &access).about("To górna granica. Każdy może u siebie pozwolić na mniej. „Brak” wyłącza usługę."),
        last,
    ];
    let wizard = Wizard::new(Rc::new(Memory::new(fields)), &format!("Dodaj {}", one.name), "Dodaj", steps, locale.clone()).icon(one.icon).with("whose", Value::Text("own".into())).with("back", back_address(&one.name));
    reach.iter().fold(wizard, |wizard, (id, _, right)| wizard.with(id, Value::Text((*right).into())))
}

impl Add {
    pub fn new(had: Vec<Str>, locale: Locale) -> Add {
        let all = vec![
            office(),
            google(),
            plain("CRM", "briefcase", Tone::Data(3), "Klienci, oferty i umowy"),
            plain("Pamięć", "brain", Tone::Data(4), "Zapamiętuje ustalenia z rozmów"),
            plain("Serwery MCP", "terminal", Tone::Data(2), "Narzędzia z serwerów MCP dla agentów"),
            plain("Kontakty", "users", Tone::Data(2), "Osoby i firmy, z którymi pracujecie"),
            plain("Notatki", "notebook", Tone::Data(3), "Wspólne notatki i dyktowanie"),
            plain("TentaVision", "cameras", Tone::Data(4), "Kamery i zdarzenia na obrazie"),
        ];
        let files = Files::new(Wants::ends(&["zip"]).most(200e6), locale.clone()).label("Dodaj z pliku ZIP");
        Add { all, had, search: "".into(), files, chosen: None, wizard: None, locale }
    }

    pub fn chosen(&self) -> Option<Addon> {
        self.chosen.map(|at| self.all[at].clone())
    }
}

impl Control for Add {
    type Msg = AddMsg;

    fn view(&self) -> Node<AddMsg> {
        if let Some(wizard) = &self.wizard {
            return wizard.view(AddMsg::Wizard);
        }
        let sought = self.search.to_lowercase();
        let search = parts::Field::new("Szukaj w katalogu", self.search.clone()).hint("Szukaj w katalogu").icon("search").node(Some("catalogue"), |typed| AddMsg::Search(typed.to_owned().into()), Some(AddMsg::Search("".into())));
        let mut all: Vec<usize> = (0..self.all.len()).filter(|&at| self.all[at].name.to_lowercase().contains(&sought)).collect();
        let has = |at: &usize| self.had.contains(&self.all[*at].name);
        all.sort_by_key(|at| has(at));
        let lines = all.into_iter().map(|at| {
            let one = &self.all[at];
            let line = Thing::new(one.name.clone(), parts::tile(one.icon, one.tone, ""), one.name.clone(), one.about);
            if has(&at) { line.state(parts::state(Tone::Good, "już jest".into())) } else { line.does([Button::new("Dodaj").small().sends(AddMsg::Take(at))]) }
        });
        Window::new("catalogue", "Dodaj addon")
            .icon("puzzle")
            .size(Size::Plain)
            .child(search)
            .child(things("Katalog", lines))
            .child(self.files.view().map(AddMsg::Files))
            .node(&self.locale, AddMsg::Close)
    }

    fn update(&mut self, message: AddMsg, cx: &mut Cx<AddMsg>) {
        match message {
            AddMsg::Search(text) => self.search = text,
            AddMsg::Take(at) => {
                self.chosen = Some(at);
                self.wizard = Some(Nested::new("wizard", wizard(&self.all[at], &self.locale)));
            }
            AddMsg::Files(message) => cx.inside(AddMsg::Files, |cx| self.files.update(message, cx)),
            AddMsg::Close => cx.emit("close", Vec::new()),
            AddMsg::Wizard(message) => {
                let Some(wizard) = &mut self.wizard else { return };
                for (name, _) in wizard.update(message, cx, AddMsg::Wizard) {
                    match name {
                        "done" => return cx.emit("added", Vec::new()),
                        // Back to the catalogue, where the addon was taken from.
                        "close" => {
                            self.wizard = None;
                            return;
                        }
                        _ => {}
                    }
                }
            }
        }
    }
}
