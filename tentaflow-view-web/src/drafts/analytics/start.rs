// =============================================================================
// File: tentaflow-view-web/src/drafts/analytics/start.rs
// Purpose: A new measurement in one window: where, how long and what. Which
//          things can be measured, with what program and whether the password of
//          the server is needed depends on its system and its cards, so the
//          window asks the server and shows only what is there.
// =============================================================================

use tentaflow_view::busy::Doing;
use tentaflow_view::data::{Choice, Field, FieldKind, Tone, Value};
use tentaflow_view::form::{Form, FormMsg};
use tentaflow_view::node::text;
use tentaflow_view::parts::{self, Button, Weight};
use tentaflow_view::things::{things, Thing};
use tentaflow_view::windows::{Size, Window};
use tentaflow_view::{Control, Cx, Locale, Node, Str};

use super::super::{picked, ANSWER_MS};
use super::numbers::SERVERS;

/// One thing that can be measured on a server.
#[derive(Clone, Copy)]
pub struct Source {
    pub name: &'static str,
    pub says: &'static str,
    pub glyph: &'static str,
    /// The password of the administrator of the server.
    pub password: bool,
    /// The program it needs; what is built into the system is not named.
    pub program: Option<usize>,
    /// It sees only what starts after it, so a service is started again.
    pub restarts: bool,
}

const fn source(name: &'static str, says: &'static str, glyph: &'static str, password: bool, program: Option<usize>, restarts: bool) -> Source {
    Source { name, says, glyph, password, program, restarts }
}

pub struct Machine {
    pub system: &'static str,
    /// Name, what it is for, what the download weighs, and whether it is there.
    pub programs: &'static [(&'static str, &'static str, &'static str, bool)],
    pub sources: &'static [Source],
}

/// In the order of `SERVERS`.
pub const MACHINES: [Machine; 4] = [
    Machine {
        system: "Fedora 43, AMD EPYC 7282, 4 × NVIDIA RTX 3090",
        programs: &[("perf", "Procesor", "9 MB", true), ("nvidia-smi", "Karty NVIDIA", "jest ze sterownikiem", true), ("nsys", "Obliczenia na kartach NVIDIA", "233 MB", false)],
        sources: &[
            source("Funkcje w programach", "Które funkcje zajmują procesor", "flame", true, Some(0), false),
            source("Liczniki procesora", "Pamięć podręczna, takty i prąd", "cpu", true, Some(0), false),
            source("Obliczenia na kartach", "Co karta liczyła i na co czekała", "gpu", false, Some(2), true),
            source("Wnętrze kart", "Jak zajęte są rdzenie, pamięć i złącze", "chip", true, Some(2), false),
        ],
    },
    Machine {
        system: "Ubuntu 26.04, Intel Xeon Gold 6430, 2 × AMD Instinct MI210",
        programs: &[("perf", "Procesor", "11 MB", false), ("rocprofv3", "Obliczenia na kartach AMD", "230 MB", false)],
        sources: &[
            source("Funkcje w programach", "Które funkcje zajmują procesor", "flame", true, Some(0), false),
            source("Liczniki procesora", "Pamięć podręczna, takty i prąd", "cpu", true, Some(0), false),
            source("Obliczenia na kartach", "Co karta liczyła i na co czekała", "gpu", true, Some(1), false),
        ],
    },
    Machine { system: "Windows Server 2025, Intel Arc Pro B60", programs: &[], sources: &[] },
    Machine {
        system: "macOS 27, Apple M4 Pro",
        programs: &[("sample", "Procesor", "jest w systemie", true)],
        sources: &[source("Funkcje w programach", "Które funkcje zajmują procesor", "flame", true, Some(0), false)],
    },
];

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Password {
    Unknown,
    Asked,
    Good,
}

#[derive(Clone, Debug)]
pub enum StartMsg {
    Form(FormMsg),
    Secret(FormMsg),
    Check,
    Checked,
    Turn(usize),
    Install,
    Installs(u8),
    Begin,
    Close,
}

pub struct Start {
    locale: Locale,
    form: Form,
    secret: Form,
    pub server: usize,
    pub on: Vec<bool>,
    password: Password,
    /// Programs that were brought here, and how far it is with the present one.
    has: Vec<bool>,
    installs: Option<u8>,
}

impl Start {
    /// `state` says which server and how much is already answered.
    pub fn new(state: &str, locale: Locale) -> Start {
        let has = |word: &str| state.split(',').any(|own| own == word);
        let server = ["", "amd", "windows", "mac"].iter().position(|word| !word.is_empty() && has(word)).unwrap_or(0);
        let servers: Vec<Choice> = SERVERS.iter().zip(&MACHINES).map(|(one, machine)| Choice::new(one.name, one.name, Tone::Plain).icon("host").about(machine.system)).collect();
        let scopes = [Choice::new("all", "Cały serwer", Tone::Plain), Choice::new("own", "Tylko TentaFlow", Tone::Plain), Choice::new("one", "Jeden program", Tone::Plain)];
        let times = [("30", "30 sekund"), ("60", "1 minuta"), ("300", "5 minut"), ("0", "Aż zatrzymam")].map(|(id, name)| Choice::new(id, name, Tone::Plain));
        let fields = vec![
            Field::new("server", "Serwer", FieldKind::Choice(servers.into())).required(),
            Field::new("name", "Nazwa", FieldKind::Text).hint("na przykład: Po zmianie sterownika"),
            Field::new("scope", "Zakres", FieldKind::Choice(scopes.into())).required().short(),
            Field::new("pid", "Numer programu (PID)", FieldKind::Number { decimals: 0, unit: "".into() }).required(),
            Field::new("time", "Jak długo", FieldKind::Choice(times.into())).required().short(),
        ];
        let text = |says: &str| Value::Text(says.into());
        let mut start = Start {
            form: Form::new("run", fields.into(), locale.clone()).with("server", text(SERVERS[server].name)).with("scope", text("all")).with("time", text("60")),
            secret: Form::new("secret", vec![Field::new("password", "Hasło administratora tego serwera", FieldKind::Secret).about("Tylko do tego pomiaru. Nie zapisujemy go.")].into(), locale.clone()),
            server,
            on: Vec::new(),
            password: if has("good") || has("ready") { Password::Good } else { Password::Unknown },
            has: Vec::new(),
            installs: has("installs").then_some(1),
            locale,
        };
        start.reads(server);
        if has("ready") {
            start.has.fill(true);
            start.on.fill(true);
        }
        if start.password == Password::Good {
            start.secret = Form::new("secret", start.secret_fields(), start.locale.clone()).with("password", text("przykład"));
        }
        start
    }

    fn secret_fields(&self) -> std::rc::Rc<[Field]> {
        self.secret.field("password").cloned().into_iter().collect::<Vec<_>>().into()
    }

    fn reads(&mut self, server: usize) {
        let machine = &MACHINES[server];
        self.server = server;
        self.has = machine.programs.iter().map(|program| program.3).collect();
        self.on = machine.sources.iter().map(|_| false).collect();
    }

    fn lacks(&self) -> Vec<usize> {
        (0..self.has.len()).filter(|at| !self.has[*at]).collect()
    }

    fn needs_password(&self) -> bool {
        MACHINES[self.server].sources.iter().zip(&self.on).any(|(source, on)| *on && source.password)
    }

    fn fields(&self) -> Vec<Str> {
        let one = picked(&self.form, "scope").is_some_and(|scope| &*scope == "one");
        ["server", "name", "scope", "time", "pid"].into_iter().filter(|id| one || *id != "pid").map(Str::from).collect()
    }

    fn programs(&self) -> Node<StartMsg> {
        let machine = &MACHINES[self.server];
        let lacks = self.lacks();
        let lines = machine.programs.iter().enumerate().map(|(at, (name, about, size, _))| {
            let line = Thing::new(*name, parts::tile("package", if self.has[at] { Tone::Good } else { Tone::Warn }, ""), *name, *about);
            if self.has[at] { line.state(parts::state(Tone::Good, "jest".into())) } else { line.state(parts::state(Tone::Warn, format!("brakuje, {size}").into())) }
        });
        let list = things("Programy na serwerze", lines);
        let does = if let Some(done) = self.installs {
            let name = lacks.first().map_or("", |at| machine.programs[*at].0);
            Some(Doing::new(format!("Instaluje się {name}"), Some(f64::from(done) / 6.0)).says(["Pobieranie", "Pobieranie", "Pobieranie", "Rozpakowywanie", "Sprawdzanie, czy działa", "Gotowe"][usize::from(done.min(5))]).node())
        } else {
            (!lacks.is_empty()).then(|| parts::line([Button::new(if lacks.len() == 1 { "Doinstaluj" } else { "Doinstaluj wszystkie" }).icon("download").small().off(self.password != Password::Good).sends(StartMsg::Install), text("tv-hint", if self.password == Password::Good { "Pobierzemy je ze strony producenta albo z systemu." } else { "Najpierw podaj hasło administratora." })]))
        };
        parts::stack([list].into_iter().chain(does))
    }

    fn view_sources(&self) -> Node<StartMsg> {
        let machine = &MACHINES[self.server];
        let base = Thing::new("base", parts::tile("activity", Tone::Accent, ""), "Podstawy", "Procesor, pamięć, dyski, sieć i karty").does([text("tv-hint", "zawsze")]);
        let lines = machine.sources.iter().enumerate().map(|(at, source)| {
            let there = source.program.is_none_or(|program| self.has[program]);
            let line = Thing::new(source.name, parts::tile(source.glyph, if there { Tone::Accent } else { Tone::Plain }, ""), source.name, source.says);
            match source.program {
                Some(program) if !there => line.does([text("tv-hint", format!("brakuje {}", machine.programs[program].0))]),
                _ if source.password && self.password != Password::Good => line.does([text("tv-hint", "trzeba hasła")]),
                _ => line.does([parts::toggle(self.on[at], source.name, StartMsg::Turn(at))]),
            }
        });
        things("Co zmierzyć", std::iter::once(base).chain(lines))
    }
}

impl Control for Start {
    type Msg = StartMsg;

    fn view(&self) -> Node<StartMsg> {
        let machine = &MACHINES[self.server];
        let fields = self.fields();
        let deeper = !machine.sources.is_empty();
        let checked = match self.password {
            Password::Good => Some(parts::state(Tone::Good, "hasło działa".into())),
            _ => Some(Button::new("Sprawdź hasło").small().busy(self.password == Password::Asked).off(picked(&self.secret, "password").is_none_or(|own| own.is_empty())).sends(StartMsg::Check)),
        };
        let restarts = machine.sources.iter().zip(&self.on).any(|(source, on)| *on && source.restarts);
        Window::new("run", "Nowy pomiar")
            .icon("gauge")
            .size(Size::Wide)
            .child(parts::beside(320, [
                parts::stack([self.form.view(Some(&fields)).map(StartMsg::Form)].into_iter().chain(deeper.then(|| self.secret.view(None).map(StartMsg::Secret))).chain(deeper.then(|| parts::line(checked)))),
                parts::stack(
                    [parts::part("Co zmierzyć", if deeper { "" } else { "Na tym systemie mierzymy na razie tylko podstawy." }, self.view_sources())]
                        .into_iter()
                        .chain(deeper.then(|| parts::part("Programy na serwerze", "", self.programs()))),
                ),
            ]))
            .maybe(restarts.then(|| parts::note(Tone::Warn, "Qwen3 32B uruchomi się ponownie".into(), "Obliczenia na kartach NVIDIA widać tylko w serwisie uruchomionym w czasie pomiaru. Przez około minutę nie będzie odpowiadał.".into(), None)))
            .foot([Button::new("Anuluj").weight(Weight::Quiet).sends(StartMsg::Close), Button::new("Zacznij").icon("play").weight(Weight::Main).off(self.installs.is_some()).sends(StartMsg::Begin)])
            .keeps(self.form.touched() || self.installs.is_some())
            .node(&self.locale, StartMsg::Close)
    }

    fn update(&mut self, message: StartMsg, cx: &mut Cx<StartMsg>) {
        match message {
            StartMsg::Form(message) => {
                cx.inside(StartMsg::Form, |cx| self.form.update(message, cx));
                let chosen = picked(&self.form, "server").and_then(|name| SERVERS.iter().position(|one| one.name == &*name));
                if let Some(server) = chosen.filter(|server| *server != self.server) {
                    self.reads(server);
                    self.password = Password::Unknown;
                    self.secret = Form::new("secret", self.secret_fields(), self.locale.clone());
                }
            }
            StartMsg::Secret(message) => {
                cx.inside(StartMsg::Secret, |cx| self.secret.update(message, cx));
                if self.password == Password::Good && picked(&self.secret, "password").is_none_or(|own| own.is_empty()) {
                    self.password = Password::Unknown;
                }
            }
            StartMsg::Check => {
                self.password = Password::Asked;
                cx.after(ANSWER_MS, StartMsg::Checked);
            }
            StartMsg::Checked => self.password = Password::Good,
            StartMsg::Turn(at) => self.on[at] = !self.on[at],
            StartMsg::Install => {
                self.installs = Some(0);
                cx.after(500, StartMsg::Installs(1));
            }
            StartMsg::Installs(done) if done < 6 => {
                self.installs = Some(done);
                cx.after(500, StartMsg::Installs(done + 1));
            }
            StartMsg::Installs(_) => {
                if let Some(at) = self.lacks().first() {
                    self.has[*at] = true;
                }
                self.installs = (!self.lacks().is_empty()).then_some(0);
                if self.installs.is_some() {
                    cx.after(500, StartMsg::Installs(1));
                }
            }
            StartMsg::Begin => {
                let fields = self.fields();
                if self.form.read(Some(&fields), cx).is_none() {
                    return;
                }
                if self.needs_password() && self.password != Password::Good {
                    return self.secret.refuse("password", "Podaj hasło, bo wybrany pomiar go wymaga".into());
                }
                let name = picked(&self.form, "name").filter(|name| !name.is_empty()).unwrap_or_else(|| format!("Pomiar {}", SERVERS[self.server].name).into());
                let long = picked(&self.form, "time").and_then(|time| time.parse::<f64>().ok()).unwrap_or(0.0);
                cx.emit("begin", vec![("name".into(), Value::Text(name)), ("server".into(), Value::Text(SERVERS[self.server].name.into())), ("seconds".into(), Value::Number(long))]);
            }
            StartMsg::Close => cx.emit("close", Vec::new()),
        }
    }
}
