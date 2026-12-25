// =============================================================================
// File: tentaflow-view-web/src/program.rs
// Purpose: The whole program as the catalogue shows it: the menu, the first
//          screen and the drafts of the others, on made-up data.
// =============================================================================

use tentaflow_view::apps::{Apps, AppsMsg};
use tentaflow_view::data::{Tone, Value};
use tentaflow_view::frame::{Entry, Family, Frame, FrameMsg, Part};
use tentaflow_view::grid::{self, Grid};
use tentaflow_view::node::{boxed, text};
use tentaflow_view::parts;
use tentaflow_view::{Control, Cx, Locale, Nested, Node, Str, Told};

use crate::drafts::account::{AccountMsg, Mine};
use crate::drafts::addons::{Addons, AddonsMsg};
use crate::drafts::analytics::{Analytics, AnalyticsMsg};
use crate::drafts::assets::{Assets, AssetsMsg};
use crate::drafts::events::{Events, EventsMsg};
use crate::drafts::settings::{Settings, SettingsMsg};
use crate::drafts::structure::{Structure, StructureMsg};

const HOME: &str = "apps-home";
/// Opened from the menu under the name of the person.
const MINE: &str = "my-account";
const LANGUAGES: [(&str, &str); 5] = [("pl", "Polski"), ("en", "English"), ("de", "Deutsch"), ("fr", "Français"), ("es", "Español")];

fn menu() -> Vec<Part> {
    let one = Entry::new;
    vec![
        Part::new("Moje aplikacje", vec![
            one(HOME, "Wszystkie aplikacje", "apps"),
            one("my-work", "Moja praca", "inbox").count(3),
            one("chat", "Chat", "chat"),
            one("translate", "Tłumacz", "translate"),
            one("notes", "Notatki", "notebook"),
            one("projekty", "Projekty", "briefcase"),
            one("s3", "Magazyn danych", "database"),
        ]),
        // What does the work for people.
        Part::new("Automatyzacja", vec![
            one("flows", "Flow Builder", "workflow"),
            one("agents", "Agenci", "bot"),
            one("skills", "Skills", "sparkle"),
            one("prompts", "Prompty", "prompt"),
            one("rules", "Reguły", "rules"),
            one("documents", "Dokumenty", "file-text"),
            one("scheduler", "Scheduler", "clock"),
        ])
        .icon("zap")
        .closed(),
        // What it runs on.
        Part::new("Infrastruktura", vec![
            one("models", "Modele", "brain"),
            one("services", "Serwisy", "services"),
            one("mesh", "Mesh", "network").count(3),
            one("clusters", "Clusters", "cluster"),
            one("robots", "Roboty", "robot-arm"),
            one("maps", "Mapy", "map"),
        ])
        .icon("layers")
        .closed(),
        // What happened, how much of it and on what data.
        Part::new("Nadzór", vec![
            one("events", "Zdarzenia", "activity"),
            one("analytics", "Analityka", "trend"),
            one("audit", "Dziennik audytu", "audit"),
            one("governance", "Ochrona danych", "shield"),
            one("assets", "Katalog danych", "catalog"),
        ])
        .icon("eye")
        .closed(),
        // Who is here, what they may, and how the program is set.
        Part::new("Administracja", vec![
            one("users", "Użytkownicy", "users"),
            one("org", "Struktura organizacyjna", "sitemap"),
            one("organizations", "Organizacje", "building"),
            one("access", "Dostęp i klucze API", "key"),
            one("addons", "Addons", "puzzle"),
            one("settings", "Ustawienia", "settings"),
        ])
        .icon("sliders")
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
            one("notes", "Notatki", "notebook", Work, "Wspólne notatki i dyktowanie"),
            one("projekty", "Projekty", "briefcase", Work, "Zadania, wiedza i zespół"),
            one("translate", "Tłumacz", "translate", Thinking, "Teksty i dokumenty"),
            one("meeting", "Bot spotkań", "video", Thinking, "Nagranie i streszczenie"),
            one("skin", "Opis zdjęcia skóry", "image", Thinking, "Aplikacja zespołu dermatologii"),
        ]),
        Part::new("Dane", vec![
            one("s3", "Magazyn danych", "database", Data, "Pliki i obrazy, zgodne z S3"),
            one("tables", "Tabele i zapytania", "table", Data, "Dane w tabelach i SQL"),
            one("tentabus", "TentaBus", "bus", Flows, "Zdarzenia na bieżąco"),
            one("tentanas", "TentaNas", "disks", Data, "Dyski, pule i udostępnianie"),
        ]),
        Part::new("Modele i badania", vec![
            one("ml-studio", "ML Studio", "flask", Thinking, "Opisywanie i uczenie modeli"),
            one("benchmark", "Benchmark Studio", "gauge", Thinking, "Szybkość i jakość modeli"),
            one("code", "Code Studio", "code", Work, "Kod razem z agentami"),
            one("quant", "TentaQuant", "atom", Thinking, "").off("Wymaga karty graficznej"),
        ]),
    ]
}

#[derive(Clone, Debug)]
pub enum ProgramMsg {
    Frame(FrameMsg),
    Apps(AppsMsg),
    Files(grid::Msg),
    Events(EventsMsg),
    Mine(AccountMsg),
    Addons(AddonsMsg),
    Analytics(AnalyticsMsg),
    Assets(AssetsMsg),
    Structure(StructureMsg),
    Settings(SettingsMsg),
}

pub struct Program {
    frame: Nested<Frame>,
    apps: Nested<Apps>,
    files: Nested<Grid>,
    events: Nested<Events>,
    mine: Nested<Mine>,
    addons: Nested<Addons>,
    analytics: Nested<Analytics>,
    assets: Nested<Assets>,
    structure: Nested<Structure>,
    settings: Nested<Settings>,
}

impl Program {
    pub fn new(logo: &str, here: &str, language: &str, files: Grid, locale: Locale, now: i64) -> Program {
        // A draft may be asked for in one of its rarer states: `my-account/links,consent`.
        let (here, state) = here.split_once('/').unwrap_or((here, ""));
        let own = vec![Entry::new(MINE, "Moje konto", "user")];
        let mut frame = Frame::new(logo, menu(), "Anna Kowalska", "Administrator", locale.clone()).mark("Produkcja", Tone::Bad).languages(&LANGUAGES, language).acts(own);
        frame.go(if here.is_empty() { HOME } else { here });
        let events = Nested::new("events", Events::new(locale.clone(), now, state));
        Program { frame: Nested::new("frame", frame), apps: Nested::new("apps", Apps::new(logo, "Anna", apps(), locale.clone())), mine: Nested::new("mine", Mine::new(locale.clone(), now, state)), addons: Nested::new("addons", Addons::new(locale.clone(), now, state)), analytics: Nested::new("analytics", Analytics::new(locale.clone(), now, state)), assets: Nested::new("assets", Assets::new(locale.clone(), now, state)), structure: Nested::new("structure", Structure::new(locale.clone(), now, state)), settings: Nested::new("settings", Settings::new(locale, now, state)), files: Nested::new("files", files), events }
    }

    fn screen(&self) -> Node<ProgramMsg> {
        let here = self.frame.here();
        let titled = |title: &str, body| boxed("tv-page").child(text("tv-page__title", title)).child(body);
        let screen = match here {
            HOME => self.apps.view(ProgramMsg::Apps),
            MINE => self.mine.view(ProgramMsg::Mine),
            "addons" => self.addons.view(ProgramMsg::Addons),
            "analytics" => self.analytics.view(ProgramMsg::Analytics),
            "assets" => self.assets.view(ProgramMsg::Assets),
            "org" => self.structure.view(ProgramMsg::Structure),
            "settings" => self.settings.view(ProgramMsg::Settings),
            "s3" => titled("Magazyn danych", self.files.view(ProgramMsg::Files)),
            "events" => self.events.view(ProgramMsg::Events),
            _ => parts::nothing("workflow", "Tego ekranu nie ma w podglądzie".into(), "Są: Wszystkie aplikacje, Magazyn danych i Zdarzenia (w Zarządzaniu).".into(), None),
        };
        boxed("tv-screen").key(here).child(screen)
    }

    fn follow(&mut self, told: Vec<Told>, cx: &mut Cx<ProgramMsg>) {
        for (name, data) in told {
            if let (true, Some((_, Value::Text(id)))) = (matches!(name, "go" | "act"), data.first()) {
                self.frame.go(id);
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
            ProgramMsg::Mine(message) => self.mine.update(message, cx, ProgramMsg::Mine),
            ProgramMsg::Addons(message) => self.addons.update(message, cx, ProgramMsg::Addons),
            ProgramMsg::Analytics(message) => self.analytics.update(message, cx, ProgramMsg::Analytics),
            ProgramMsg::Assets(message) => self.assets.update(message, cx, ProgramMsg::Assets),
            ProgramMsg::Structure(message) => self.structure.update(message, cx, ProgramMsg::Structure),
            ProgramMsg::Settings(message) => self.settings.update(message, cx, ProgramMsg::Settings),
        };
        self.follow(told, cx);
    }
}
