// =============================================================================
// File: tentaflow-view-web/src/program.rs
// Purpose: The whole program as the catalogue shows it: the menu, the first
//          screen and two screens made of the grid, on made-up data.
// =============================================================================

use tentaflow_view::apps::{Apps, AppsMsg};
use tentaflow_view::data::{Tone, Value};
use tentaflow_view::frame::{Entry, Family, Frame, FrameMsg, Part};
use tentaflow_view::grid::{self, Grid};
use tentaflow_view::node::{boxed, text};
use tentaflow_view::parts;
use tentaflow_view::{Control, Cx, Locale, Nested, Node, Str, Told};

const HOME: &str = "apps-home";
const LANGUAGES: [(&str, &str); 5] = [("pl", "Polski"), ("en", "English"), ("de", "Deutsch"), ("fr", "Français"), ("es", "Español")];

fn menu() -> Vec<Part> {
    let one = Entry::new;
    vec![
        Part::new("Moje aplikacje", vec![
            one(HOME, "Wszystkie aplikacje", "apps"),
            one("my-work", "Moja praca", "inbox").count(3),
            one("chat", "Chat", "chat"),
            one("notes", "Notatki", "file-text"),
            one("projekty", "Projekty", "briefcase"),
            one("s3", "Magazyn danych", "database"),
            one("tables", "Tabele i zapytania", "table"),
        ]),
        Part::new("Rdzeń", vec![one("dashboard", "Dashboard", "gauge"), one("mesh", "Mesh", "network").count(3), one("clusters", "Clusters", "cluster")]),
        Part::new("Przepływy", vec![
            one("flows", "Flow Builder", "workflow"),
            one("prompts", "Prompty", "prompt"),
            one("scheduler", "Scheduler", "clock"),
            one("rules", "Reguły", "rules"),
            one("documents", "Dokumenty", "file-text"),
        ]),
        Part::new("Agenci AI", vec![one("agents", "Agenci", "brain"), one("skills", "Skills", "sparkle"), one("robots", "Roboty", "cpu"), one("maps", "Mapy", "pin")]),
        Part::new("Zarządzanie", vec![
            one("services", "Serwisy", "services"),
            one("models", "Modele", "model"),
            one("settings", "Ustawienia", "settings"),
            one("addons", "Addons", "puzzle"),
            one("users", "Użytkownicy", "users"),
            one("access", "Dostęp i klucze API", "key"),
            one("events", "Zdarzenia", "list"),
            one("audit", "Dziennik audytu", "shield"),
        ])
        .closed(),
    ]
}

fn apps() -> Vec<Part> {
    let one = |id, name, icon, family, about: &str| Entry::new(id, name, icon).family(family).about(about);
    use Family::{Data, Flows, Thinking, Work};
    vec![
        Part::new("Na co dzień", vec![
            one("my-work", "Moja praca", "inbox", Work, "Zadania dla Ciebie").count(3),
            one("chat", "Chat", "chat", Thinking, "Rozmowa z lokalnym modelem"),
            one("notes", "Notatki", "file-text", Work, "Wspólne notatki i dyktowanie"),
            one("projekty", "Projekty", "briefcase", Work, "Zadania, wiedza i zespół"),
            one("translate", "Tłumacz", "globe", Thinking, "Teksty i dokumenty"),
            one("meeting", "Bot spotkań", "video", Thinking, "Nagranie i streszczenie"),
            one("skin", "Opis zdjęcia skóry", "image", Thinking, "Aplikacja zespołu dermatologii"),
        ]),
        Part::new("Dane", vec![
            one("s3", "Magazyn danych", "database", Data, "Pliki i obrazy, zgodne z S3"),
            one("tables", "Tabele i zapytania", "table", Data, "Dane w tabelach i SQL"),
            one("tentabus", "TentaBus", "bus", Flows, "Zdarzenia na bieżąco"),
            one("tentanas", "TentaNas", "cylinder", Data, "Dyski, pule i udostępnianie"),
        ]),
        Part::new("Modele i badania", vec![
            one("ml-studio", "ML Studio", "flask", Thinking, "Opisywanie i uczenie modeli"),
            one("benchmark", "Benchmark Studio", "gauge", Thinking, "Szybkość i jakość modeli"),
            one("code", "Code Studio", "code", Work, "Kod razem z agentami"),
            one("quant", "TentaQuant", "atom", Thinking, "").off("Wymaga karty graficznej"),
            one("new", "Nowa aplikacja", "plus", Work, "Z przepływu albo z opisu").makes(),
        ]),
    ]
}

#[derive(Clone, Debug)]
pub enum ProgramMsg {
    Frame(FrameMsg),
    Apps(AppsMsg),
    Files(grid::Msg),
    Events(grid::Msg),
}

pub struct Program {
    frame: Nested<Frame>,
    apps: Nested<Apps>,
    files: Nested<Grid>,
    events: Nested<Grid>,
}

impl Program {
    pub fn new(logo: &str, here: &str, language: &str, files: Grid, events: Grid, locale: Locale) -> Program {
        let mut frame = Frame::new(logo, menu(), "Anna Kowalska", "Administrator", locale.clone()).mark("Produkcja", Tone::Bad).languages(&LANGUAGES, language);
        frame.go(if here.is_empty() { HOME } else { here });
        Program { frame: Nested::new("frame", frame), apps: Nested::new("apps", Apps::new(logo, "Anna", apps(), locale)), files: Nested::new("files", files), events: Nested::new("events", events) }
    }

    fn screen(&self) -> Node<ProgramMsg> {
        let here = self.frame.control.here();
        let titled = |title: &str, body| boxed("tv-page").child(text("tv-page__title", title)).child(body);
        let screen = match here {
            HOME => self.apps.view(ProgramMsg::Apps),
            "s3" => titled("Magazyn danych", self.files.view(ProgramMsg::Files)),
            "events" => titled("Zdarzenia", self.events.view(ProgramMsg::Events)),
            _ => parts::nothing("workflow", "Tego ekranu nie ma w podglądzie".into(), "Są: Wszystkie aplikacje, Magazyn danych i Zdarzenia (w Zarządzaniu).".into(), None),
        };
        boxed("tv-screen").key(here).child(screen)
    }

    fn follow(&mut self, told: Vec<Told>, cx: &mut Cx<ProgramMsg>) {
        for (name, data) in told {
            if let (true, Some((_, Value::Text(id)))) = (name == "go", data.first()) {
                self.frame.control.go(id);
            }
            let says: Vec<Str> = data.iter().filter_map(|(_, value)| if let Value::Text(text) = value { Some(text.clone()) } else { None }).collect();
            cx.emit(name, vec![("id".into(), Value::Text(says.join(", ").into()))]);
        }
    }
}

impl Control for Program {
    type Msg = ProgramMsg;

    fn view(&self) -> Node<ProgramMsg> {
        self.frame.around(ProgramMsg::Frame, self.screen())
    }

    fn update(&mut self, message: ProgramMsg, cx: &mut Cx<ProgramMsg>) {
        let told = match message {
            ProgramMsg::Frame(message) => self.frame.update(message, cx, ProgramMsg::Frame),
            ProgramMsg::Apps(message) => self.apps.update(message, cx, ProgramMsg::Apps),
            ProgramMsg::Files(message) => self.files.update(message, cx, ProgramMsg::Files),
            ProgramMsg::Events(message) => self.events.update(message, cx, ProgramMsg::Events),
        };
        self.follow(told, cx);
    }
}
