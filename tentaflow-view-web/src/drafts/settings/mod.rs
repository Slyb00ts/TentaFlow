// =============================================================================
// File: tentaflow-view-web/src/drafts/settings/mod.rs
// Purpose: "Ustawienia": only what really does something, in ten sections that
//          say how they are. What was changed is saved together, from one bar,
//          whichever sections it is in.
// =============================================================================

mod address;
mod alerts;
mod carry;
mod folders;
mod kind;
mod models;
mod network;
mod room;
mod signin;
mod systems;
mod watch;

use tentaflow_view::data::{Tone, Value};
use tentaflow_view::form::{Form, FormMsg};
use tentaflow_view::frame::Family;
use tentaflow_view::head::Head;
use tentaflow_view::node::boxed;
use tentaflow_view::parts;
use tentaflow_view::settings::{saves, Section, Sections, SectionsMsg};
use tentaflow_view::toasts::{Toasts, ToastsMsg};
use tentaflow_view::{Control, Cx, Locale, Nested, Node, Say, Str, Told};

use super::{picked, ANSWER_MS, DAY, MINUTE};
use address::{Address, AddressMsg};
use alerts::{Alerts, AlertsMsg};
use carry::{Carry, CarryMsg};
use kind::{Kind, KindMsg};
use models::{Models, ModelsMsg};
use network::{Network, NetworkMsg};
use room::{Room, RoomMsg};
use signin::{Signin, SigninMsg};
use systems::{Systems, SystemsMsg};
use watch::{Watch, WatchMsg};

const HERE: &str = "szpital-01";
const ALL: &str = "Na wszystkich serwerach";
const ONLY: &str = "Tylko na serwerze szpital-01";

/// A form, and what it had when it was saved last.
pub struct Kept {
    pub now: Form,
    saved: Form,
}

impl Kept {
    pub fn new(form: Form) -> Kept {
        Kept { saved: form.clone(), now: form }
    }

    pub fn view<M: 'static>(&self, only: &[&str], wrap: impl Fn(FormMsg) -> M + 'static) -> Node<M> {
        let only: Vec<Str> = only.iter().map(|id| Str::from(*id)).collect();
        self.now.lines(Some(&only)).map(wrap)
    }

    pub fn on(&self, field: &str) -> bool {
        on(&self.now, field)
    }

    /// Something of these fields is not saved yet.
    pub fn differs(&self, field: &str) -> bool {
        self.now.changes(&self.saved).any(|own| &*own.id == field)
    }

    pub fn was(&self, field: &str) -> Option<Str> {
        picked(&self.saved, field)
    }
}

fn on(form: &Form, field: &str) -> bool {
    form.field(field).and_then(|field| form.value(field).ok()) == Some(Value::Bool(true))
}

/// What the screen knows about a section, whatever is in it.
pub trait Part: Control {
    /// How it is now, for the list.
    fn state(&self) -> (Tone, Str);
    fn kept(&self) -> Option<&Kept> {
        None
    }
    fn keeps(&mut self) -> Option<&mut Kept> {
        None
    }
    /// The fields that matter now; the others are neither shown nor read.
    fn fields(&self) -> Vec<Str> {
        self.kept().map(|kept| kept.now.changes(&kept.saved).map(|field| field.id.clone()).collect()).unwrap_or_default()
    }
    /// What can be found there and is not a field.
    fn also(&self) -> &'static [&'static str] {
        &[]
    }
    /// The page inside the section that is open.
    fn deeper(&self) -> Option<Str> {
        None
    }
    fn up(&mut self) {}
    /// It was saved; there may be something to tell or to show.
    fn saved(&mut self, _changed: &[Str], _cx: &mut Cx<Self::Msg>) {}
}

#[derive(Clone, Debug)]
pub enum SettingsMsg {
    Sections(SectionsMsg),
    Signin(SigninMsg),
    Address(AddressMsg),
    Network(NetworkMsg),
    Alerts(AlertsMsg),
    Watch(WatchMsg),
    Systems(SystemsMsg),
    Models(ModelsMsg),
    Room(RoomMsg),
    Kind(KindMsg),
    Carry(CarryMsg),
    Drop,
    Save,
    Saved,
    Toasts(ToastsMsg),
}

pub struct Settings {
    locale: Locale,
    sections: Nested<Sections>,
    signin: Nested<Signin>,
    address: Nested<Address>,
    network: Nested<Network>,
    alerts: Nested<Alerts>,
    watch: Nested<Watch>,
    systems: Nested<Systems>,
    models: Nested<Models>,
    room: Nested<Room>,
    kind: Nested<Kind>,
    carry: Nested<Carry>,
    busy: bool,
    toasts: Toasts<SettingsMsg>,
}

const IDS: [&str; 10] = ["signin", "address", "network", "alerts", "watch", "systems", "models", "room", "kind", "carry"];

/// Does the same with whichever section has this `id`.
macro_rules! of {
    ($self:ident, $id:expr, $part:ident, $wrap:ident => $does:expr) => {
        match $id {
            "signin" => { let ($part, $wrap) = (&mut $self.signin, SettingsMsg::Signin); $does }
            "address" => { let ($part, $wrap) = (&mut $self.address, SettingsMsg::Address); $does }
            "network" => { let ($part, $wrap) = (&mut $self.network, SettingsMsg::Network); $does }
            "alerts" => { let ($part, $wrap) = (&mut $self.alerts, SettingsMsg::Alerts); $does }
            "watch" => { let ($part, $wrap) = (&mut $self.watch, SettingsMsg::Watch); $does }
            "systems" => { let ($part, $wrap) = (&mut $self.systems, SettingsMsg::Systems); $does }
            "models" => { let ($part, $wrap) = (&mut $self.models, SettingsMsg::Models); $does }
            "room" => { let ($part, $wrap) = (&mut $self.room, SettingsMsg::Room); $does }
            "kind" => { let ($part, $wrap) = (&mut $self.kind, SettingsMsg::Kind); $does }
            _ => { let ($part, $wrap) = (&mut $self.carry, SettingsMsg::Carry); $does }
        }
    };
}

fn sections() -> Vec<(Str, Vec<Section>)> {
    let own = |id: &str, name: &str, icon, about: &str| Section::new(id, name.to_owned(), icon).about(about.to_owned());
    vec![
        ("Dostęp".into(), vec![own("signin", "Logowanie", "lock", ALL), own("address", "Adres i certyfikat", "shield", "Pod czym ludzie otwierają program"), own("network", "Sieć", "network", ONLY)]),
        ("Powiadamianie".into(), vec![own("alerts", "Powiadomienia i poczta", "bell", ALL), own("watch", "Monitoring", "activity", "Podgląd programu w szpitalnych systemach nadzoru")]),
        ("Połączenia".into(), vec![own("systems", "Systemy zewnętrzne", "link", "Czego tu nie ma, tego przepływ ani proces nie wywoła"), own("models", "Pobieranie modeli", "download", ALL)]),
        ("Serwer".into(), vec![own("room", "Miejsce na dane", "database", ONLY), own("kind", "Środowisko", "layers", ONLY), own("carry", "Kopia i przenoszenie", "package", "Na inny serwer albo do innego systemu")]),
    ]
}

impl Settings {
    /// `state` names the section and the rarer states a picture is wanted of:
    /// `address,ends`; with `all` every section is in them. Without a section a
    /// phone shows the list.
    pub fn new(locale: Locale, now: i64, state: &str) -> Settings {
        let has = |word: &str| state.split(',').any(|own| own == word);
        let mut list = Sections::new(sections(), locale.clone());
        if let Some(id) = IDS.into_iter().find(|id| has(id)) {
            list.open(id);
        }
        let here = list.here().map(|here| here.id.clone()).unwrap_or_default();
        let of = |id: &'static str| {
            let mine = &*here == id || has("all");
            move |word: &str| mine && has(word)
        };
        let l = || locale.clone();
        let mut settings = Settings {
            sections: Nested::new("sections", list),
            signin: Nested::new("signin", Signin::new(l(), &of("signin"))),
            address: Nested::new("address", Address::new(l(), now, &of("address"))),
            network: Nested::new("network", Network::new(l(), &of("network"))),
            alerts: Nested::new("alerts", Alerts::new(l(), now, &of("alerts"))),
            watch: Nested::new("watch", Watch::new(l(), now, &of("watch"))),
            systems: Nested::new("systems", Systems::new(l(), now, &of("systems"))),
            models: Nested::new("models", Models::new(l(), now, &of("models"))),
            room: Nested::new("room", Room::new(l(), &of("room"))),
            kind: Nested::new("kind", Kind::new(l(), &of("kind"))),
            carry: Nested::new("carry", Carry::new(l(), now, &of("carry"))),
            busy: false,
            toasts: Toasts::new(l()),
            locale,
        };
        for id in IDS {
            let names: Vec<(Str, Str)> = of!(settings, id, part, _wrap => {
                let fields = part.kept().map(|kept| kept.now.fields().iter().map(|field| (field.id.clone(), field.label.clone())).collect::<Vec<_>>()).unwrap_or_default();
                fields.into_iter().chain(part.also().iter().map(|name| (Str::from(""), Str::from(*name)))).collect()
            });
            if let Some(section) = settings.sections.section(id) {
                section.holds = names;
            }
        }
        settings.tells();
        settings
    }

    /// The list says how every section is.
    fn tells(&mut self) {
        for id in IDS {
            let (state, deeper, changed) = of!(self, id, part, _wrap => (part.state(), part.deeper(), part.kept().is_some_and(|kept| kept.now.changes(&kept.saved).next().is_some())));
            if let Some(section) = self.sections.section(id) {
                (section.tone, section.says) = state;
                (section.deeper, section.changed) = (deeper, changed);
            }
        }
    }

    fn changed(&self) -> Vec<Str> {
        let all = [self.signin.kept(), self.address.kept(), self.network.kept(), self.alerts.kept(), self.watch.kept(), self.models.kept(), self.kind.kept()];
        all.into_iter().flatten().flat_map(|kept| kept.now.changes(&kept.saved).map(|field| field.label.clone())).collect()
    }

    fn note(&self) -> Option<Str> {
        self.network.waits_after().then(|| format!("Zmiany w sieci zadziałają po ponownym uruchomieniu {HERE}.").into())
    }

    /// Everything that was changed is read first; what is wrong is shown.
    fn save(&mut self, sure: bool, cx: &mut Cx<SettingsMsg>) {
        for id in IDS {
            let right = of!(self, id, part, wrap => {
                let fields = part.fields();
                let mut right = true;
                part.change(cx, wrap, |own, cx| right = own.keeps().is_none_or(|kept| kept.now.read(Some(&fields), cx).is_some()));
                right
            });
            if !right {
                return self.sections.open(id);
            }
        }
        if !sure && self.kind.asks() {
            self.sections.open("kind");
            self.kind.change(cx, SettingsMsg::Kind, |own, cx| own.ask(cx));
            return;
        }
        self.busy = true;
        cx.after(ANSWER_MS, SettingsMsg::Saved);
    }

    fn follow(&mut self, id: &str, told: Vec<Told>, cx: &mut Cx<SettingsMsg>) {
        for (name, data) in told {
            match name {
                "save" => self.save(true, cx),
                "drop" => self.update(SettingsMsg::Drop, cx),
                "up" if id == "sections" => {
                    let here = self.sections.here().map(|here| here.id.clone()).unwrap_or_default();
                    of!(self, &*here, part, _wrap => part.up());
                }
                "go" if id == "sections" => {
                    let word = |at: usize| data.get(at).and_then(|(_, value)| value.text()).unwrap_or("").to_owned();
                    let (section, field) = (word(0), word(1));
                    if !field.is_empty() {
                        of!(self, &*section, part, wrap => drop(part.change(cx, wrap, |own, cx| if let Some(kept) = own.keeps() { cx.focus(kept.now.key(&field)) })));
                    }
                }
                _ => cx.emit(name, data),
            }
        }
    }
}

impl Control for Settings {
    type Msg = SettingsMsg;

    fn view(&self) -> Node<SettingsMsg> {
        let here = self.sections.here().map_or("signin", |here| &here.id);
        let body = match here {
            "signin" => self.signin.view(SettingsMsg::Signin),
            "address" => self.address.view(SettingsMsg::Address),
            "network" => self.network.view(SettingsMsg::Network),
            "alerts" => self.alerts.view(SettingsMsg::Alerts),
            "watch" => self.watch.view(SettingsMsg::Watch),
            "systems" => self.systems.view(SettingsMsg::Systems),
            "models" => self.models.view(SettingsMsg::Models),
            "room" => self.room.view(SettingsMsg::Room),
            "kind" => self.kind.view(SettingsMsg::Kind),
            _ => self.carry.view(SettingsMsg::Carry),
        };
        let bar = saves(&self.locale, &self.changed(), self.note(), self.busy, SettingsMsg::Drop, SettingsMsg::Save);
        boxed("").child(self.sections.page(SettingsMsg::Sections, Head::new("Ustawienia").icon("settings", Family::Data), [body], bar)).child(self.toasts.view(SettingsMsg::Toasts))
    }

    fn update(&mut self, message: SettingsMsg, cx: &mut Cx<SettingsMsg>) {
        let (id, told) = match message {
            SettingsMsg::Sections(message) => ("sections", self.sections.update(message, cx, SettingsMsg::Sections)),
            SettingsMsg::Signin(message) => ("signin", self.signin.update(message, cx, SettingsMsg::Signin)),
            SettingsMsg::Address(message) => ("address", self.address.update(message, cx, SettingsMsg::Address)),
            SettingsMsg::Network(message) => ("network", self.network.update(message, cx, SettingsMsg::Network)),
            SettingsMsg::Alerts(message) => ("alerts", self.alerts.update(message, cx, SettingsMsg::Alerts)),
            SettingsMsg::Watch(message) => ("watch", self.watch.update(message, cx, SettingsMsg::Watch)),
            SettingsMsg::Systems(message) => ("systems", self.systems.update(message, cx, SettingsMsg::Systems)),
            SettingsMsg::Models(message) => ("models", self.models.update(message, cx, SettingsMsg::Models)),
            SettingsMsg::Room(message) => ("room", self.room.update(message, cx, SettingsMsg::Room)),
            SettingsMsg::Kind(message) => ("kind", self.kind.update(message, cx, SettingsMsg::Kind)),
            SettingsMsg::Carry(message) => ("carry", self.carry.update(message, cx, SettingsMsg::Carry)),
            SettingsMsg::Drop => {
                for id in IDS {
                    of!(self, id, part, _wrap => if let Some(kept) = part.keeps() { kept.now = kept.saved.clone() });
                }
                ("", Vec::new())
            }
            SettingsMsg::Save => {
                self.save(false, cx);
                ("", Vec::new())
            }
            SettingsMsg::Saved => {
                self.busy = false;
                cx.say(Say::good("Zapisano"));
                for id in IDS {
                    of!(self, id, part, wrap => {
                        let changed: Vec<Str> = part.kept().map(|kept| kept.now.changes(&kept.saved).map(|field| field.id.clone()).collect()).unwrap_or_default();
                        if !changed.is_empty() {
                            part.change(cx, wrap, |own, cx| {
                                own.saved(&changed, cx);
                                if let Some(kept) = own.keeps() { kept.saved = kept.now.clone() }
                            });
                        }
                    });
                }
                ("", Vec::new())
            }
            SettingsMsg::Toasts(message) => {
                if let Some(message) = self.toasts.update(message, cx, SettingsMsg::Toasts) {
                    self.update(message, cx);
                }
                ("", Vec::new())
            }
        };
        self.follow(id, told, cx);
        self.tells();
        self.toasts.gather(cx, SettingsMsg::Toasts);
    }
}

/// Says of one card that it is wider than its section.
fn everywhere<M: 'static>() -> Option<Node<M>> {
    Some(parts::tag(Tone::Plain, "wszystkie serwery".into()))
}
