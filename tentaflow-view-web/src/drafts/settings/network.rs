// =============================================================================
// File: tentaflow-view-web/src/drafts/settings/network.rs
// Purpose: Which way this server is reached by the others: the card it listens
//          on, the addresses it gives them, and the relay for when they do not
//          see each other.
// =============================================================================

use tentaflow_view::data::{Choice, Field, FieldKind, Tone, Value};
use tentaflow_view::form::{Form, FormMsg};
use tentaflow_view::parts::{self, Button};
use tentaflow_view::settings::{line, lines};
use tentaflow_view::windows::question;
use tentaflow_view::{Control, Cx, Locale, Node, Say, Str};

use super::super::picked;
use super::{everywhere, Kept, Part, ANSWER_MS, HERE};

/// Cards of this server: the field, the name, the address and what it is.
const CARDS: [(&str, &str, &str, &str); 3] = [
    ("give-eno1", "eno1", "10.20.4.11", "sieć szpitala, 10 Gb/s"),
    ("give-eno2", "eno2", "10.20.8.11", "sieć kamer, 1 Gb/s"),
    ("give-wg0", "wg0", "10.90.0.3", "VPN do przychodni"),
];
const RELAY: &str = "https://przekaznik.szpital.example";

#[derive(Clone, Debug)]
pub enum NetworkMsg {
    Form(FormMsg),
    Fold,
    Restart,
    Restarts,
    Restarted,
    Close,
}

pub struct Network {
    locale: Locale,
    kept: Kept,
    fold: bool,
    /// Saved, and the server still works with what it had before.
    waits: bool,
    asks: bool,
    goes: bool,
    relay_down: bool,
}

impl Network {
    pub fn new(locale: Locale, has: &dyn Fn(&str) -> bool) -> Network {
        let how = [
            Choice::new("auto", "Każdą, samoczynnie", Tone::Plain).icon("sparkle").about("Dobre, gdy karta jest jedna. Przy kilku łączenie może trwać kilkanaście sekund."),
            Choice::new("one", "Jedną wybraną", Tone::Plain).icon("iface-lan").about("Zalecane przy kilku kartach. Pozostałych adresów inne serwery nie poznają."),
        ];
        let cards = CARDS.iter().map(|(_, name, address, about)| Choice::new(address, &format!("{name}, {address} ({about})"), Tone::Plain)).collect();
        let mut fields = vec![Field::new("how", "Którą kartą łączyć się z innymi serwerami", FieldKind::Choice(how.into())).required(), Field::new("card", "Karta", FieldKind::Choice(cards)).required().hint("Wybierz kartę")];
        fields.extend(CARDS.iter().map(|(id, name, address, about)| Field::new(id, name, FieldKind::Bool).about(&format!("{address}, {about}"))));
        fields.extend([
            Field::new("skip-docker", "Pomijaj sieci Dockera", FieldKind::Bool).about("172.17.0.1, 172.18.0.1. Widzi je tylko ten serwer."),
            Field::new("skip-link", "Pomijaj adresy bez sieci", FieldKind::Bool).about("169.254.12.7, fe80::5054:ff:fe12. Karta nadaje je sobie sama, gdy nikt inny tego nie zrobi."),
            Field::new("skip-operator", "Pomijaj adresy operatora", FieldKind::Bool).about("100.71.4.2. Adresy z Tailscale i tak są podawane."),
            Field::new("relay", "Używaj przekaźnika", FieldKind::Bool).about("To serwer w internecie, przez który sparowane serwery łączą się, gdy nie widzą się bezpośrednio. W sieci zamkniętej go wyłącz."),
            Field::new("relay-address", "Adres przekaźnika", FieldKind::Text).required().hint("https://"),
        ]);
        let one = has("one");
        let form = Form::new("network", fields.into(), locale.clone()).with("how", Value::Text(if one { "one" } else { "auto" }.into())).with("relay", Value::Bool(!has("closed"))).with("relay-address", Value::Text(RELAY.into()));
        let form = ["give-eno1", "give-wg0", "skip-docker", "skip-link", "skip-operator"].into_iter().fold(form, |form, id| form.with(id, Value::Bool(true)));
        let form = if one { form.with("card", Value::Text("10.20.4.11".into())) } else { form };
        let mut kept = Kept::new(form);
        if has("changed") {
            kept.now = kept.now.with("how", Value::Text("one".into())).with("card", Value::Text("10.20.4.11".into()));
        }
        Network { locale, kept, fold: has("fold"), waits: has("waits"), asks: has("restart"), goes: false, relay_down: has("down") }
    }

    pub fn waits_after(&self) -> bool {
        self.fields().iter().any(|field| self.kept.differs(field))
    }

    fn one(&self) -> bool {
        picked(&self.kept.now, "how").as_deref() == Some("one")
    }
}

impl Part for Network {
    fn state(&self) -> (Tone, Str) {
        match (self.waits, self.relay_down && self.kept.on("relay")) {
            (true, _) => (Tone::Warn, "czeka na ponowne uruchomienie".into()),
            (_, true) => (Tone::Bad, "przekaźnik nie odpowiada".into()),
            _ => (Tone::Plain, if self.one() { "eno1, 10.20.4.11".into() } else { "wszystkie karty".into() }),
        }
    }

    fn kept(&self) -> Option<&Kept> {
        Some(&self.kept)
    }

    fn keeps(&mut self) -> Option<&mut Kept> {
        Some(&mut self.kept)
    }

    fn fields(&self) -> Vec<Str> {
        let one = if self.one() { &["how", "card"][..] } else { &["how", "give-eno1", "give-eno2", "give-wg0", "skip-docker", "skip-link", "skip-operator"][..] };
        let relay = if self.kept.on("relay") { &["relay", "relay-address"][..] } else { &["relay"][..] };
        one.iter().chain(relay).map(|id| Str::from(*id)).collect()
    }

    fn saved(&mut self, _changed: &[Str], _cx: &mut Cx<NetworkMsg>) {
        self.waits = true;
    }
}

impl Control for Network {
    type Msg = NetworkMsg;

    fn view(&self) -> Node<NetworkMsg> {
        let l = &self.locale;
        let form = |only: &[&str]| self.kept.view(only, NetworkMsg::Form);
        let restart = Button::new("Uruchom ponownie").icon("restore").small().busy(self.goes).sends(NetworkMsg::Restart);
        let waits = self.waits.then(|| parts::note(Tone::Warn, "Zapisane, ale jeszcze nie działa".into(), format!("Nowe ustawienia sieci zaczną działać po ponownym uruchomieniu {HERE}.").into(), Some(restart)));
        let given = if self.one() {
            parts::framed([form(&["how", "card"])])
        } else {
            parts::framed([form(&["how"])])
        };
        let all = (!self.one()).then(|| {
            parts::card("Które adresy podawać innym serwerom".into(), None)
                .child(form(&["give-eno1", "give-eno2", "give-wg0"]))
                .child(parts::fold("Pomijane samoczynnie".into(), l.count_of("adres|adresy|adresów", 5).into(), self.fold, NetworkMsg::Fold, form(&["skip-docker", "skip-link", "skip-operator"])))
        });
        let (tone, says) = if self.relay_down { (Tone::Bad, "nie odpowiada") } else { (Tone::Good, "działa") };
        let uses = self.kept.on("relay");
        let state = (uses && !self.kept.differs("relay") && !self.kept.differs("relay-address")).then(|| lines([line("Połączenie", if self.relay_down { "Ostatnio działał dziś o 19:42. Sprawdź adres i zaporę." } else { "Korzysta z niego teraz szpital-02." }, parts::state(tone, says.into()))]));
        let relay = parts::card("Przekaźnik".into(), everywhere()).child(form(if uses { &["relay", "relay-address"] } else { &["relay"] })).maybe(state);
        let asks = self.asks.then(|| question(l, format!("Uruchomić {HERE} ponownie?"), "Program nie będzie działał około minuty. Teraz pracuje w nim 6 osób, a 2 przepływy są w toku. Przepływy ruszą dalej same.", "Uruchom ponownie", false, NetworkMsg::Restarts, NetworkMsg::Close));
        parts::stack(waits.into_iter().chain([given]).chain(all).chain([relay])).maybe(asks)
    }

    fn update(&mut self, message: NetworkMsg, cx: &mut Cx<NetworkMsg>) {
        match message {
            NetworkMsg::Form(message) => cx.inside(NetworkMsg::Form, |cx| self.kept.now.update(message, cx)),
            NetworkMsg::Fold => self.fold = !self.fold,
            NetworkMsg::Restart => self.asks = true,
            NetworkMsg::Restarts => {
                (self.asks, self.goes) = (false, true);
                cx.after(ANSWER_MS * 2, NetworkMsg::Restarted);
            }
            NetworkMsg::Restarted => {
                (self.goes, self.waits) = (false, false);
                cx.say(Say::good(format!("{HERE} działa z nowymi ustawieniami")));
            }
            NetworkMsg::Close => self.asks = false,
        }
    }
}
