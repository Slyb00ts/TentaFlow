// =============================================================================
// File: tentaflow-view-web/src/drafts/account/links.rs
// Purpose: The accounts a person works with. Microsoft 365 and Google are here
//          once an administrator added the addon and let everybody sign in as
//          themselves: one sign-in with every service the administrator turned
//          on. The agents that write code have their own.
// =============================================================================

use tentaflow_view::busy;
use tentaflow_view::data::{Choice, Field, FieldKind, Right, Tone, Value};
use tentaflow_view::form::{Form, FormMsg};
use tentaflow_view::node::{boxed, text};
use tentaflow_view::parts::{self, Button, Weight};
use tentaflow_view::things::{things, Thing};
use tentaflow_view::windows::{question, Size, Window};
use tentaflow_view::{Control, Cx, Locale, Node, Say, Str};

use super::{picked, ANSWER_MS, DAY, EMAIL, MINUTE};

/// How long a person needs on the page of Microsoft, here.
const SIGNS_IN_MS: u32 = 2600;

/// What is behind one sign-in: what the program calls it and what it may do
/// there when nobody chose yet.
type Reach = (&'static str, &'static str, &'static str);
const MICROSOFT: [Reach; 4] = [("calendar", "Kalendarz", "write"), ("mail", "Poczta", "read"), ("talks", "Teams", "write"), ("files", "Pliki (OneDrive, SharePoint)", "read")];
const GOOGLE: [Reach; 3] = [("calendar", "Kalendarz", "write"), ("mail", "Gmail", "read"), ("files", "Dysk", "read")];
const CALENDARS: [(&str, &str, bool); 4] = [("own", "Kalendarz", true), ("duty", "Dyżury zakładu", true), ("room", "Sala opisowa 204", false), ("holidays", "Święta w Polsce", true)];

#[derive(Clone, Copy, Debug, PartialEq)]
enum State {
    Free,
    /// The person asked; an administrator of Microsoft has to agree.
    Asked(i64),
    Works,
    /// An administrator turned this service on after the person had signed in.
    Grew(&'static str),
    Expired(i64),
}

struct Link {
    id: &'static str,
    name: &'static str,
    icon: &'static str,
    tone: Tone,
    about: String,
    /// Empty for an agent that writes code.
    reach: &'static [Reach],
    state: State,
    who: &'static str,
    how: &'static str,
    since: i64,
    used: i64,
    sessions: usize,
    rights: Vec<Str>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Step {
    Making,
    Ready,
    Asking,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Open {
    Nothing,
    One(usize),
    /// Which rights to ask for; `goes` while the person is on the other page.
    Suite { at: usize, goes: bool },
    /// The sign-in of an agent; `key` instead of the subscription.
    Agent { at: usize, key: bool, step: Step, seen: bool },
    Leave(usize),
}

#[derive(Clone, Debug)]
pub enum LinksMsg {
    One(usize),
    Close,
    Join(usize),
    Joined,
    Save,
    WithKey(bool),
    Ready,
    Page,
    Send,
    Leave(usize),
    Left(usize),
    TakeBack(usize),
    CopyLink,
    Rights(FormMsg),
    Calendars(FormMsg),
    Word(FormMsg),
}

pub struct Links {
    locale: Locale,
    now: i64,
    /// Microsoft wants the word of its administrator first.
    consent: bool,
    all: Vec<Link>,
    open: Open,
    /// The account was connected a moment ago.
    news: bool,
    rights: Form,
    calendars: Form,
    /// The code or the key of an agent.
    word: Form,
}

/// How much a right lets the program do.
fn level(right: &str) -> usize {
    ["none", "read", "write", "delete"].iter().position(|own| *own == right).unwrap_or(0)
}

fn names(reach: &[Reach]) -> String {
    reach.iter().map(|(_, name, _)| *name).collect::<Vec<_>>().join(", ")
}

fn all(now: i64, has: &dyn Fn(&str) -> bool) -> Vec<Link> {
    // Which services the administrator turned on.
    let microsoft = if has("few") { &MICROSOFT[..2] } else { &MICROSOFT[..] };
    let grew = has("grew").then_some("Teams");
    let suite = |id, name, icon, tone, reach: &'static [Reach]| Link {
        id, name, icon, tone, state: State::Free, who: EMAIL, how: "", since: now, used: now, sessions: 0,
        about: names(reach),
        rights: reach.iter().map(|(_, name, right)| Str::from(if grew == Some(*name) { "none" } else { *right })).collect(),
        reach,
    };
    let agent = |id, name, tone, state| Link { id, name, icon: "terminal", tone, about: "Agent, który pisze i poprawia kod".into(), reach: &[], state, who: EMAIL, how: "Moja subskrypcja", since: now - 41 * DAY, used: now - 12 * MINUTE, sessions: 0, rights: Vec::new() };
    let office = if has("free") || has("consent") { State::Free } else if has("expired") { State::Expired(now - 2 * DAY) } else if let Some(name) = grew { State::Grew(name) } else { State::Works };
    let mut all = vec![
        Link { sessions: 2, ..agent("claude", "Claude Code", Tone::Data(3), State::Works) },
        Link { about: "Teraz na koncie szpitala: Zespół informatyki".into(), ..agent("codex", "Codex", Tone::Data(2), State::Free) },
        agent("grok", "Grok Build", Tone::Data(4), State::Free),
        agent("muse", "Muse Code", Tone::Data(1), State::Free),
    ];
    if !has("no-addon") {
        all.insert(0, suite("google", "Google", "globe", Tone::Data(5), &GOOGLE));
        all.insert(0, Link { state: office, since: now - 118 * DAY, used: now - if has("expired") { 2 * DAY } else { 35 * MINUTE }, ..suite("microsoft", "Microsoft 365", "grid-2x2", Tone::Data(1), microsoft) });
    }
    all
}

impl Links {
    pub fn new(locale: Locale, now: i64, has: &dyn Fn(&str) -> bool) -> Links {
        let none = || Form::new("none", Vec::new().into(), locale.clone());
        let calendars: Vec<Field> = CALENDARS
            .iter()
            .map(|(id, name, _)| Field::new(id, name, FieldKind::Bool))
            .chain([Field::new("new", "Nowe terminy zapisuj w", FieldKind::Choice([("own", "Kalendarz"), ("duty", "Dyżury zakładu")].map(|(id, name)| Choice::new(id, name, Tone::Plain)).into())).required()])
            .collect();
        let calendars = CALENDARS.iter().fold(Form::new("calendars", calendars.into(), locale.clone()), |form, (id, _, on)| form.with(id, Value::Bool(*on))).with("new", Value::Text("own".into()));
        Links { now, consent: has("consent"), all: all(now, has), open: Open::Nothing, news: false, rights: none(), calendars, word: none(), locale }
    }

    /// The form of rights as they are now.
    fn asks(&mut self, at: usize) {
        let one = &self.all[at];
        let fields: Vec<Field> = one.reach.iter().map(|(id, name, _)| Field::new(id, name, FieldKind::Right(Right::Level)).required()).collect();
        let form = Form::new("rights", fields.into(), self.locale.clone());
        self.rights = one.reach.iter().zip(&one.rights).fold(form, |form, ((id, name, asked), right)| {
            let new = one.state == State::Grew(name);
            form.with(id, Value::Text(if new { (*asked).into() } else { right.clone() }))
        });
    }

    fn chosen(&self, at: usize) -> Vec<Str> {
        self.all[at].reach.iter().map(|(id, ..)| picked(&self.rights, id).unwrap_or_else(|| "none".into())).collect()
    }

    /// More than Microsoft has agreed to; the person has to say it there too.
    fn grows(&self, at: usize) -> bool {
        self.chosen(at).iter().zip(&self.all[at].rights).any(|(next, now)| level(next) > level(now))
    }

    fn opens(&mut self, open: Open) {
        self.open = open;
        self.news = false;
    }

    // ---- view -----------------------------------------------------------------

    fn line(&self, at: usize) -> Thing<LinksMsg> {
        let one = &self.all[at];
        let line = |says: String| Thing::new(one.id, parts::tile(one.icon, one.tone, ""), one.name, says);
        let does = |says: &str, weight, message| [Button::new(says).small().weight(weight).sends(message)];
        let who = || {
            let reach: Vec<&str> = one.reach.iter().zip(&one.rights).filter(|(_, right)| ***right != *"none").map(|((_, name, _), _)| name.split(' ').next().unwrap_or("")).collect();
            if reach.is_empty() { one.who.to_owned() } else { format!("{} · {}", one.who, reach.join(", ")) }
        };
        let works = || parts::state(Tone::Good, "działa".into());
        match one.state {
            State::Works => line(who()).state(works()).opens(LinksMsg::One(at)),
            State::Grew(name) => line(who()).state(parts::state(Tone::Warn, format!("nowe: {name}").into())).does(does("Potwierdź", Weight::Main, LinksMsg::One(at))).opens(LinksMsg::One(at)),
            State::Expired(_) => line(who()).state(parts::state(Tone::Warn, "zaloguj się ponownie".into())).does(does("Zaloguj", Weight::Main, LinksMsg::Join(at))).opens(LinksMsg::One(at)),
            State::Asked(_) => line(one.about.clone()).state(parts::state(Tone::Warn, "czeka na zgodę administratora".into())).opens(LinksMsg::One(at)),
            State::Free => line(one.about.clone()).does(does("Połącz", Weight::Plain, LinksMsg::Join(at))),
        }
    }

    fn details(&self, at: usize) -> Node<LinksMsg> {
        let one = &self.all[at];
        let l = &self.locale;
        let said = |says: &str| text("", says.to_owned());
        let facts = |rows: Vec<(&str, String)>| parts::facts(rows.into_iter().map(|(name, says)| (name.into(), text("", says))));
        let window = Window::new("one", one.name).icon(one.icon);
        if let State::Asked(since) = one.state {
            return window
                .size(Size::Small)
                .child(parts::note(Tone::Warn, "Czeka na zgodę administratora Microsoft 365".into(), format!("Prośba wysłana {}. Gdy się zgodzi, połączenie zacznie działać samo.", l.when(since, true)).into(), None))
                .child(said("Możesz też wysłać administratorowi link, pod którym zgadza się za cały szpital."))
                .foot([Button::new("Wycofaj prośbę").weight(Weight::Quiet).sends(LinksMsg::TakeBack(at)), Button::new("Kopiuj link").icon("copy").sends(LinksMsg::CopyLink)])
                .node(l, LinksMsg::Close);
        }
        let expired = matches!(one.state, State::Expired(_));
        let grew = matches!(one.state, State::Grew(_));
        let calendar = one.reach.first().is_some_and(|(id, ..)| *id == "calendar");
        let window = window.maybe(match one.state {
            State::Expired(since) => Some(parts::note(Tone::Warn, "Zaloguj się ponownie".into(), format!("Połączenie wygasło {}. Ustawienia zostały.", l.when(since, false)).into(), None)),
            State::Grew(name) => Some(parts::note(Tone::Warn, format!("Administrator włączył {name}").into(), "Wybierz, na co pozwalasz, i potwierdź to w Microsoft.".into(), None)),
            _ if self.news && calendar => Some(parts::note(Tone::Good, "Połączono".into(), "Wybierz jeszcze, które kalendarze chcesz tu widzieć.".into(), None)),
            _ => None,
        });
        let mut rows = vec![("Konto", one.who.to_owned()), ("Połączone od", l.when(one.since, false)), ("Ostatnio użyte", l.when(one.used, true))];
        let leave = Button::new("Odłącz").weight(Weight::Quiet).sends(LinksMsg::Leave(at));
        let again = |weight| Button::new("Zaloguj ponownie").weight(weight).sends(LinksMsg::Join(at));
        if one.reach.is_empty() {
            rows.insert(1, ("Logowanie", one.how.into()));
            if one.sessions > 0 {
                rows.push(("Teraz pracuje", l.count_of("agent|agenci|agentów", one.sessions)));
            }
            return window.size(Size::Small).child(facts(rows)).foot([leave, again(Weight::Plain)]).node(l, LinksMsg::Close);
        }
        let shown = calendar && *self.chosen(at)[0] != *"none";
        let window = window.child(facts(rows)).child(self.reach()).maybe(shown.then(|| parts::part("Kalendarze", "Terminy z zaznaczonych widać w programie.", self.calendars.view(None).map(LinksMsg::Calendars))));
        let save = if self.grows(at) { "Zapisz i potwierdź w ".to_owned() + one.name.split(' ').next().unwrap_or("") } else { "Zapisz".into() };
        let touched = self.rights.touched() || self.calendars.touched() || self.news || grew;
        window
            .foot([leave, boxed("tv-space"), if expired { again(Weight::Main) } else { Button::new(save).weight(Weight::Main).off(!touched).sends(LinksMsg::Save) }])
            .keeps(touched)
            .node(l, LinksMsg::Close)
    }

    fn reach(&self) -> Node<LinksMsg> {
        parts::part("Co program może robić w Twoim imieniu", "R czyta, W dodaje i zmienia, D usuwa.", self.rights.view(None).map(LinksMsg::Rights))
    }

    fn suite(&self, at: usize, goes: bool) -> Node<LinksMsg> {
        let one = &self.all[at];
        let where_to = one.name.split(' ').next().unwrap_or("");
        let window = Window::new("suite", format!("Połącz {}", one.name)).icon("link").keeps(true);
        let cancel = Button::new("Anuluj").weight(Weight::Quiet).sends(LinksMsg::Close);
        let window = if goes {
            window
                .child(busy::awaits(format!("Dokończ logowanie w oknie {where_to}"), "To okno zamknie się samo."))
                .foot([cancel, Button::new("Otwórz okno jeszcze raz").icon("external-link").sends(LinksMsg::Page)])
        } else {
            window
                .child(self.reach())
                .child(text("tv-hint", format!("Zalogujesz się na stronie {where_to}. Tutaj hasła nie wpisujesz.")))
                .foot([cancel, Button::new(format!("Zaloguj się w {where_to}")).icon("external-link").weight(Weight::Main).sends(LinksMsg::Send)])
        };
        window.node(&self.locale, LinksMsg::Close)
    }

    fn agent(&self, at: usize, key: bool, step: Step, seen: bool) -> Node<LinksMsg> {
        let ways = parts::switcher("Sposób logowania".into(), [(None, "Moja subskrypcja".into(), !key, LinksMsg::WithKey(false)), (None, "Klucz API".into(), key, LinksMsg::WithKey(true))]);
        let word = self.word.view(Some(&[if key { "key" } else { "code" }.into()])).map(LinksMsg::Word);
        let body = if key {
            word
        } else {
            let open = match step {
                Step::Making => Button::new("Przygotowuję stronę logowania").busy(true).sends(LinksMsg::Page),
                _ => Button::new("Otwórz stronę logowania").icon("external-link").weight(if seen { Weight::Plain } else { Weight::Main }).sends(LinksMsg::Page),
            };
            parts::stack([open, word])
        };
        Window::new("agent", format!("Połącz {}", self.all[at].name))
            .icon("link")
            .size(Size::Small)
            .keeps(true)
            .child(ways)
            .child(body)
            .foot([
                Button::new("Anuluj").weight(Weight::Quiet).sends(LinksMsg::Close),
                Button::new("Połącz").weight(if key || seen { Weight::Main } else { Weight::Plain }).off(!key && !seen).busy(step == Step::Asking).sends(LinksMsg::Send),
            ])
            .enter(LinksMsg::Send)
            .node(&self.locale, LinksMsg::Close)
    }
}

impl Control for Links {
    type Msg = LinksMsg;

    fn view(&self) -> Node<LinksMsg> {
        let (free, here): (Vec<usize>, Vec<usize>) = (0..self.all.len()).partition(|&at| self.all[at].state == State::Free);
        let part = |title: &str, all: Vec<usize>| (!all.is_empty()).then(|| parts::card(title.into(), None).child(things(title, all.into_iter().map(|at| self.line(at)))));
        let over = match self.open {
            Open::Nothing => None,
            Open::One(at) => Some(self.details(at)),
            Open::Suite { at, goes } => Some(self.suite(at, goes)),
            Open::Agent { at, key, step, seen } => Some(self.agent(at, key, step, seen)),
            Open::Leave(at) => {
                let one = &self.all[at];
                let what = if one.reach.is_empty() { "Agenci przestaną pracować na Twoim koncie.".into() } else { format!("Program przestanie widzieć Twoje dane: {}. W samym koncie nic się nie zmieni.", names(one.reach)) };
                Some(question(&self.locale, format!("Odłączyć {}?", one.name), what, "Odłącz", true, LinksMsg::Left(at), LinksMsg::Close))
            }
        };
        parts::stack([part("Połączone", here), part("Możesz połączyć", free)].into_iter().flatten()).maybe(over)
    }

    fn update(&mut self, message: LinksMsg, cx: &mut Cx<LinksMsg>) {
        match message {
            LinksMsg::One(at) => {
                self.asks(at);
                self.opens(Open::One(at));
            }
            LinksMsg::Close => self.opens(Open::Nothing),
            LinksMsg::Join(at) if self.all[at].reach.is_empty() => {
                let fields = vec![Field::new("code", "Kod ze strony logowania", FieldKind::Text).required(), Field::new("key", "Klucz API", FieldKind::Secret).required().about("Zapisujemy go zaszyfrowany. Nikt go już nie zobaczy, także Ty.")];
                self.word = Form::new("word", fields.into(), self.locale.clone());
                self.opens(Open::Agent { at, key: false, step: Step::Making, seen: false });
                cx.after(ANSWER_MS, LinksMsg::Ready);
            }
            // Who was signed in before chose everything already.
            LinksMsg::Join(at) if matches!(self.all[at].state, State::Expired(_)) => {
                self.asks(at);
                self.opens(Open::Suite { at, goes: true });
                cx.after(SIGNS_IN_MS, LinksMsg::Joined);
            }
            LinksMsg::Join(at) => {
                self.asks(at);
                self.opens(Open::Suite { at, goes: false });
            }
            LinksMsg::Save => {
                let Open::One(at) = self.open else { return };
                if self.grows(at) {
                    self.opens(Open::Suite { at, goes: true });
                    cx.after(SIGNS_IN_MS, LinksMsg::Joined);
                } else {
                    self.all[at].rights = self.chosen(at);
                    self.opens(Open::Nothing);
                    cx.say(Say::good("Zapisano"));
                }
            }
            LinksMsg::WithKey(on) => {
                if let Open::Agent { key, .. } = &mut self.open {
                    *key = on;
                }
            }
            LinksMsg::Ready => {
                if let Open::Agent { step: step @ Step::Making, .. } = &mut self.open {
                    *step = Step::Ready;
                }
            }
            LinksMsg::Page => {
                if let Open::Agent { seen, .. } = &mut self.open {
                    *seen = true;
                }
            }
            LinksMsg::Send => match &mut self.open {
                Open::Suite { goes, .. } => {
                    *goes = true;
                    cx.after(SIGNS_IN_MS, LinksMsg::Joined);
                }
                Open::Agent { key, step, .. } if *step != Step::Asking => {
                    if self.word.read(Some(&[if *key { "key" } else { "code" }.into()]), cx).is_some() {
                        *step = Step::Asking;
                        cx.after(ANSWER_MS, LinksMsg::Joined);
                    }
                }
                _ => {}
            },
            LinksMsg::Joined => match self.open {
                Open::Suite { at, goes: true } if self.consent => {
                    self.all[at].state = State::Asked(self.now);
                    self.opens(Open::One(at));
                }
                Open::Suite { at, goes: true } => {
                    let rights = self.chosen(at);
                    let first = self.all[at].state == State::Free;
                    let one = &mut self.all[at];
                    (one.state, one.used, one.rights) = (State::Works, self.now, rights);
                    if first {
                        one.since = self.now;
                        self.opens(Open::One(at));
                        self.news = true;
                    } else {
                        self.opens(Open::Nothing);
                        cx.say(Say::good(format!("{} znowu działa", self.all[at].name)));
                    }
                }
                Open::Agent { at, key, step: Step::Asking, .. } => {
                    let one = &mut self.all[at];
                    (one.state, one.how, one.since, one.used) = (State::Works, if key { "Klucz API" } else { "Moja subskrypcja" }, self.now, self.now);
                    self.opens(Open::Nothing);
                    cx.say(Say::good(format!("{} działa na Twoim koncie", self.all[at].name)));
                }
                _ => cx.draw = false,
            },
            LinksMsg::Leave(at) => self.opens(Open::Leave(at)),
            LinksMsg::Left(at) => {
                self.all[at].state = State::Free;
                self.opens(Open::Nothing);
                cx.say(Say::good(format!("Odłączono {}", self.all[at].name)));
            }
            LinksMsg::TakeBack(at) => {
                self.all[at].state = State::Free;
                self.opens(Open::Nothing);
                cx.say(Say::good("Prośba wycofana"));
            }
            LinksMsg::CopyLink => {
                cx.effects.push(tentaflow_view::Effect::Copy("https://login.microsoftonline.com/szpital.example/adminconsent".into()));
                cx.say(Say::good("Skopiowano link"));
            }
            LinksMsg::Rights(message) => cx.inside(LinksMsg::Rights, |cx| self.rights.update(message, cx)),
            LinksMsg::Calendars(message) => cx.inside(LinksMsg::Calendars, |cx| self.calendars.update(message, cx)),
            LinksMsg::Word(message) => cx.inside(LinksMsg::Word, |cx| self.word.update(message, cx)),
        }
    }
}
