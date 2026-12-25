// =============================================================================
// File: tentaflow-view-web/src/drafts/settings/watch.rs
// Purpose: What the hospital watches the program with: Zabbix that asks this
//          server how it works, and the places inside the network that alarms of
//          the storage may be sent to.
// =============================================================================

use tentaflow_view::data::{Field, FieldKind, Tone, Value};
use tentaflow_view::form::{Form, FormMsg};
use tentaflow_view::node::text;
use tentaflow_view::parts::{self, Button, Weight};
use tentaflow_view::settings::{line, lines};
use tentaflow_view::things::{things, Thing};
use tentaflow_view::windows::{question, Size, Window};
use tentaflow_view::{Control, Cx, Effect, Locale, Node, Say, Str};

use super::{everywhere, on, Kept, Part, DAY, HERE, MINUTE};

const ADDRESS: &str = "https://tentaflow.szpital.example/v1/metrics/zabbix";
const KEY: &str = "tfz_4Qm8xV2rKc7LpN9dTsYb3HfWgE6uJaRz";

#[derive(Clone, Copy, Debug, PartialEq)]
enum Open {
    Nothing,
    /// The key, once.
    Key,
    Anew,
    Place,
}

#[derive(Clone, Debug)]
pub enum WatchMsg {
    Form(FormMsg),
    Template,
    Address,
    Copy,
    Ask,
    Anew,
    Add,
    Place(FormMsg),
    Save,
    Remove(usize),
    Undo(usize),
    Close,
}

pub struct Watch {
    locale: Locale,
    now: i64,
    kept: Kept,
    key_since: i64,
    places: Vec<(Str, Str, bool)>,
    gone: Option<(Str, Str, bool)>,
    open: Open,
    place: Form,
}

fn place(locale: Locale) -> Form {
    let fields = vec![
        Field::new("host", "Adres", FieldKind::Text).required().about("Nazwa, adres IP albo cała sieć, na przykład 10.20.5.0/24.").hint("siem.szpital.example"),
        Field::new("port", "Port", FieldKind::Number { decimals: 0, unit: "".into() }).range(1.0, 65535.0).about("Puste: każdy port."),
        Field::new("plain", "Pozwól też bez szyfrowania (http)", FieldKind::Bool).about("Alarm pójdzie wtedy przez sieć otwartym tekstem."),
    ];
    Form::new("place", fields.into(), locale)
}

impl Watch {
    pub fn new(locale: Locale, now: i64, has: &dyn Fn(&str) -> bool) -> Watch {
        let zabbix = Field::new("zabbix", "Zabbix może sprawdzać ten serwer", FieldKind::Bool).about("Co minutę: procesor, pamięć, dysk, karty graficzne, usługi i przepływy. Same liczby, bez treści dokumentów i rozmów.");
        let kept = Kept::new(Form::new("watch", vec![zabbix].into(), locale.clone()).with("zabbix", Value::Bool(!has("off"))));
        let places = if has("off") { Vec::new() } else { vec![("siem.szpital.example".into(), "6514".into(), false), ("10.20.5.0/24".into(), "".into(), true)] };
        let open = if has("key") { Open::Key } else if has("anew") { Open::Anew } else if has("place") { Open::Place } else { Open::Nothing };
        Watch { kept, key_since: now - 22 * DAY, places, gone: None, open, place: place(locale.clone()), now, locale }
    }

    fn works(&self) -> bool {
        self.kept.on("zabbix") && !self.kept.differs("zabbix")
    }

    fn window(&self) -> Option<Node<WatchMsg>> {
        let l = &self.locale;
        Some(match self.open {
            Open::Nothing => return None,
            Open::Key => {
                let given = |id: &str, name: &str, value: &str| (Field::new(id, name, FieldKind::Text).given(), Str::from(value));
                let both = [given("url", "Makro {$TENTAFLOW.METRICS.URL}", ADDRESS), given("token", "Makro {$TENTAFLOW.METRICS.TOKEN}", KEY)];
                let form = Form::new("given", both.iter().map(|(field, _)| field.clone()).collect(), l.clone());
                let form = both.iter().fold(form, |form, (field, value)| form.with(&field.id, Value::Text(value.clone())));
                Window::new("key", "Połącz Zabbixa")
                    .icon("activity")
                    .child(parts::note(Tone::Warn, "Skopiuj klucz teraz".into(), "Po zamknięciu tego okna nikt go już nie zobaczy. Gdy się zgubi, zrobisz nowy.".into(), None))
                    .child(parts::part("1. Wczytaj szablon w Zabbixie", "Są w nim wszystkie pomiary i alarmy.", parts::line([Button::new("Pobierz szablon").icon("download").sends(WatchMsg::Template)])))
                    .child(parts::part("2. Dodaj ten serwer jako host", "Wybierz szablon „TentaFlow Node” i wpisz dwie wartości.", form.view(None).map(WatchMsg::Form)))
                    .child(parts::part("3. Zaufaj certyfikatowi", "Zabbix musi znać urząd, który wydał certyfikat tego serwera. Szpitalny zwykle już zna.", parts::line([])))
                    .foot([Button::new("Kopiuj klucz").icon("copy").sends(WatchMsg::Copy), Button::new("Gotowe").weight(Weight::Main).sends(WatchMsg::Close)])
                    .keeps(true)
                    .node(l, WatchMsg::Close)
            }
            Open::Anew => question(l, "Zrobić nowy klucz?", format!("Zabbix przestanie dostawać dane z {HERE}, dopóki nie wpiszesz w nim nowego klucza."), "Zrób nowy klucz", false, WatchMsg::Anew, WatchMsg::Close),
            Open::Place => Window::new("place", "Dodaj adres")
                .icon("plus")
                .size(Size::Small)
                .child(self.place.view(None).map(WatchMsg::Place))
                .foot([Button::new("Anuluj").weight(Weight::Quiet).sends(WatchMsg::Close), Button::new("Dodaj").weight(Weight::Main).sends(WatchMsg::Save)])
                .enter(WatchMsg::Save)
                .node(l, WatchMsg::Close),
        })
    }
}

impl Part for Watch {
    fn state(&self) -> (Tone, Str) {
        (Tone::Plain, if self.works() { "Zabbix co minutę".into() } else { "Zabbix wyłączony".into() })
    }

    fn kept(&self) -> Option<&Kept> {
        Some(&self.kept)
    }

    fn keeps(&mut self) -> Option<&mut Kept> {
        Some(&mut self.kept)
    }

    fn also(&self) -> &'static [&'static str] {
        &["Dokąd wysyłać alarmy magazynu"]
    }

    fn saved(&mut self, _changed: &[Str], _cx: &mut Cx<WatchMsg>) {
        if self.kept.on("zabbix") {
            (self.key_since, self.open) = (self.now, Open::Key);
        }
    }
}

impl Control for Watch {
    type Msg = WatchMsg;

    fn view(&self) -> Node<WatchMsg> {
        let l = &self.locale;
        let given = |says: &'static str, glyph, message| Button::new(says).icon(glyph).sends(message);
        let more = self.works().then(|| {
            lines([
                line("Ostatnie pytanie", format!("{}, z 10.20.5.40", l.when(self.now - MINUTE, true)), parts::state(Tone::Good, "działa".into())),
                line("Adres dla Zabbixa", ADDRESS, given("Kopiuj", "copy", WatchMsg::Address)),
                line("Szablon", "Gotowe pomiary i alarmy do wczytania w Zabbixie.", given("Pobierz", "download", WatchMsg::Template)),
                line("Klucz", format!("Zrobiony {}. Nie da się go odczytać, można tylko zrobić nowy.", l.when(self.key_since, false)), Button::new("Zrób nowy").sends(WatchMsg::Ask)),
            ])
        });
        let places = things(
            "Dokąd wysyłać alarmy magazynu",
            self.places.iter().enumerate().map(|(at, (host, port, plain))| {
                let port = if port.is_empty() { "każdy port".into() } else { format!("port {port}") };
                Thing::new(host.clone(), parts::tile("host", Tone::Data(5), ""), host.clone(), format!("{port}, {}", if *plain { "także bez szyfrowania" } else { "tylko https" })).does([Button::new(format!("Usuń {host}")).icon("trash").bare().small().weight(Weight::Quiet).sends(WatchMsg::Remove(at))])
            }),
        );
        let add = Button::new("Dodaj adres").icon("plus").small().sends(WatchMsg::Add);
        parts::stack([
            parts::card("Zabbix".into(), Some(parts::tag(Tone::Plain, format!("tylko {HERE}").into()))).child(self.kept.view(&["zabbix"], WatchMsg::Form)).maybe(more),
            parts::card("Dokąd wysyłać alarmy magazynu danych".into(), Some(parts::line(everywhere().into_iter().chain([add]))))
                .child(text("tv-hint", "Alarmy mogą iść na adresy w internecie i na te adresy w sieci szpitala. Innych program nie dopuści."))
                .maybe((!self.places.is_empty()).then_some(places)),
        ])
        .maybe(self.window())
    }

    fn update(&mut self, message: WatchMsg, cx: &mut Cx<WatchMsg>) {
        match message {
            WatchMsg::Form(message) => cx.inside(WatchMsg::Form, |cx| self.kept.now.update(message, cx)),
            WatchMsg::Template => cx.say(Say::good("Pobrano szablon")),
            WatchMsg::Address | WatchMsg::Copy => {
                let key = matches!(message, WatchMsg::Copy);
                cx.effects.push(Effect::Copy(if key { KEY } else { ADDRESS }.into()));
                cx.say(Say::good(if key { "Skopiowano klucz" } else { "Skopiowano adres" }));
            }
            WatchMsg::Ask => self.open = Open::Anew,
            WatchMsg::Anew => (self.key_since, self.open) = (self.now, Open::Key),
            WatchMsg::Add => (self.place, self.open) = (place(self.locale.clone()), Open::Place),
            WatchMsg::Place(message) => cx.inside(WatchMsg::Place, |cx| self.place.update(message, cx)),
            WatchMsg::Save => {
                let Some(values) = self.place.read(None, cx) else { return };
                let word = |id: &str| values.iter().find(|(own, _)| &**own == id).map(|(_, value)| value.clone()).unwrap_or_default();
                let port = word("port").number().map_or(String::new(), |port| format!("{port:.0}"));
                self.places.push((word("host").text().unwrap_or("").into(), port.into(), on(&self.place, "plain")));
                self.open = Open::Nothing;
                cx.say(Say::good("Dodano adres"));
            }
            WatchMsg::Remove(at) => {
                let gone = self.places.remove(at);
                cx.say(Say::good(format!("Usunięto {}", gone.0)).does("Cofnij", WatchMsg::Undo(at)));
                self.gone = Some(gone);
            }
            WatchMsg::Undo(at) => {
                if let Some(gone) = self.gone.take() {
                    self.places.insert(at.min(self.places.len()), gone);
                }
            }
            WatchMsg::Close => self.open = Open::Nothing,
        }
    }
}
