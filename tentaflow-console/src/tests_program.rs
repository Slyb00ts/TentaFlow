// The whole program at a table: who comes in, what they see, where they go, and
// what happens when the server or the person is not there.

use std::cell::RefCell;
use std::rc::Rc;

use serde_json::{json, Value};
use tentaflow_protocol::message_body::*;
use tentaflow_view::data;
use tentaflow_view::node::{boxed, text, Event, On};
use tentaflow_view::paper::Desk;
use tentaflow_view::{Control, Cx, Locale, Node};

use crate::entry::IDLE_END;
use crate::idle::SEEN;
use crate::link::Server;
use crate::menu::CLOSED;
use crate::place::{Place, Stir};
use crate::play::{Asked, Back, Stage};
use crate::program::{Program, LANGUAGE};
use crate::screen::{Of, Screen};
use crate::session::TOKEN;

pub(crate) type Diary = Rc<RefCell<Vec<String>>>;

/// A screen that writes down what it is told.
pub(crate) struct Page {
    pub(crate) locale: Locale,
    pub(crate) address: String,
    pub(crate) diary: Diary,
    pub(crate) holds: Rc<RefCell<bool>>,
}

#[derive(Clone)]
pub(crate) struct Goes(&'static str);

impl Page {
    fn notes(&self, what: &str) {
        self.diary.borrow_mut().push(format!("{} {what}", self.address));
    }
}

impl Control for Page {
    type Msg = Goes;

    fn view(&self) -> Node<Goes> {
        boxed("page").child(text("page__title", format!("{} {}", self.address, self.locale.language))).sends(On::Press, Goes("other?of=1")).sends(On::Double, Goes("far?a=b"))
    }

    fn update(&mut self, message: Goes, cx: &mut Cx<Goes>) {
        cx.draw = false;
        cx.emit("go", vec![("address".into(), data::Value::Text(message.0.into()))]);
    }
}

impl Screen for Page {
    fn begin(&mut self, _: &mut Cx<Goes>) {
        self.notes("begins");
    }

    fn speaks(&mut self, locale: Locale, _: &mut Cx<Goes>) {
        self.locale = locale;
    }

    fn away(&mut self, _: &mut Cx<Goes>) {
        self.notes("away");
    }

    fn back(&mut self, _: &mut Cx<Goes>) {
        self.notes("back");
    }

    fn seen(&mut self, is_seen: bool, _: &mut Cx<Goes>) {
        self.notes(if is_seen { "seen" } else { "not seen" });
    }

    fn holds(&self) -> bool {
        *self.holds.borrow()
    }

    fn leaves(&mut self, _: &mut Cx<Goes>) {
        self.notes("leaves");
    }
}

struct House {
    stage: Rc<Stage>,
    desk: Desk<Program>,
    me: AuthMeResponse,
    diary: Diary,
    holds: Rc<RefCell<bool>>,
    /// What was asked, by the last of its names, in the order it came.
    asked: Vec<String>,
    /// For how long the server says nobody was here; it believes the program
    /// when it knows nothing itself.
    idle: Option<u64>,
    reported: Vec<u64>,
    back: Option<Back>,
}

const LIMIT_MS: u64 = 600_000;
const MINUTE: f64 = 60_000.0;

fn who(name: &str, role: &str, ready: Option<&str>, rights: &[&str]) -> AuthMeResponse {
    AuthMeResponse { user_id: [name.as_bytes()[0]; 16], username: name.into(), role: role.into(), must_change_password: false, org_id: Some("org".into()), org_permissions: rights.iter().map(|own| (*own).to_owned()).collect(), ready_role: ready.map(str::to_owned), display_name: String::new() }
}

fn app(id: &str, kind: &str, title: &str, order: i32, target: &str) -> Value {
    json!({ "addon_id": id, "package_id": id, "kind": kind, "title": title, "title_key": null, "group": if order > 2 { "models" } else { "daily" }, "family": "data", "icon": "i-flask", "description": "", "description_key": null, "sort_order": order, "enabled": id != "off", "target": target, "permissions": [], "layout": "workspace" })
}

impl House {
    fn new(me: AuthMeResponse) -> House {
        House::at(Stage::new(), me)
    }

    /// Somebody who was signed in already opens the program.
    fn at(stage: Rc<Stage>, me: AuthMeResponse) -> House {
        stage.keep(TOKEN, "token");
        let (diary, holds) = (Diary::default(), Rc::new(RefCell::new(false)));
        let page = |diary: &Diary, holds: &Rc<RefCell<bool>>| {
            let (diary, holds) = (diary.clone(), holds.clone());
            move |of: Of| Page { locale: of.locale, address: of.address.to_string(), diary: diary.clone(), holds: holds.clone() }
        };
        let program = Program::new(Server::new(stage.clone()), "logo.png", Locale::new("en")).screen("chat", page(&diary, &holds)).screen("other", page(&diary, &holds));
        let mut house = House { stage, desk: Desk::new(program), me, diary, holds, asked: Vec::new(), idle: None, reported: Vec::new(), back: None };
        house.desk.does(Program::begin);
        house.goes();
        house
    }

    fn goes(&mut self) {
        for _ in 0..6 {
            self.stage.run();
            self.desk.settle();
            let asked = std::mem::take(&mut *self.stage.asked.borrow_mut());
            for one in asked {
                self.serves(one);
            }
        }
    }

    fn serves(&mut self, one: Asked) {
        let back = &one.back;
        let name = match () {
            _ if one.is(&["AuthMeRequest"]) => {
                back.answers(&["AuthMeResponseBody"], &self.me);
                "me"
            }
            _ if one.is(&["AuthLoginRequestBody"]) => {
                back.answers(&["AuthLoginResponseBody"], &AuthLoginResponse { jwt: "another".into(), user_id: self.me.user_id, role: self.me.role.clone(), must_change_password: false, recovery_codes: Vec::new() });
                "sign in"
            }
            _ if one.is(&["IamBody", "ReqLogout"]) => "leave",
            _ if one.is(&["AddonUiBody", "ReqAppsList"]) => {
                back.answers(&["AddonUiBody", "ResAppsList"], &json!({ "apps": [app("kontakty 1", "wasm", "Kontakty", 1, "main"), app("lab", "native", "Laboratorium", 2, "quant"), app("off", "native", "Wyłączona", 3, "x")] }));
                "apps"
            }
            _ if one.is(&["EnvironmentPromotionBody", "GetKindRequest"]) => {
                back.answers(&["EnvironmentPromotionBody", "GetKindResponse"], &json!({ "kind": "prod", "isolation_strict": true }));
                "kind"
            }
            _ if one.is(&["MeshIdentityRequest"]) => {
                back.answers(&["MeshIdentityResponseBody"], &json!({ "node_id": "1", "hostname": "serwer-sum", "public_key": "" }));
                "name"
            }
            _ if one.is(&["ProcessBody", "TaskListRequest"]) => {
                assert_eq!(one.reads::<Value>(&["ProcessBody", "TaskListRequest"]), Some(json!({ "scope": "Mine", "offset": 0, "limit": 1 })));
                back.answers(&["ProcessBody", "TaskListResponse"], &json!({ "tasks": [], "total": 3, "has_more": false }));
                "tasks"
            }
            _ if one.is(&["MeshPendingListRequest"]) => {
                back.answers(&["MeshPendingListResponseBody"], &json!({ "pending": vec![json!({}); 2] }));
                "pairings"
            }
            _ if one.is(&["IamBody", "ReqSessionActivity"]) => {
                let idle = one.reads::<Value>(&["IamBody", "ReqSessionActivity"]).and_then(|own| own["idle_ms"].as_u64()).expect("how long");
                self.reported.push(idle);
                back.answers(&["IamBody", "ResSessionActivity"], &json!({ "limit_ms": LIMIT_MS, "idle_ms": self.idle.unwrap_or(idle).min(idle) }));
                "here"
            }
            _ => panic!("nobody answers {:?}", one.said),
        };
        self.asked.push(name.into());
        self.back = Some(one.back);
    }

    /// The clock goes on, in steps shorter than anything that waits for its time.
    fn pass(&mut self, ms: f64) {
        let step = if ms < MINUTE { 1_000.0 } else { 5_000.0 };
        for _ in 0..(ms / step) as usize {
            self.stage.pass(step);
            self.desk.wait();
            self.goes();
        }
    }

    fn touches(&self) {
        self.stage.touched.set(self.stage.now());
    }

    fn menu(&self) -> Vec<String> {
        self.desk.words("tv-side__one")
    }

    fn opens(&mut self, says: &str) {
        let one = self.desk.says("tv-side__one", says);
        self.desk.press(one);
        self.goes();
    }

    fn presses(&mut self, class: &str, says: &str) {
        let one = self.desk.says(class, says);
        self.desk.press(one);
        self.goes();
    }

    fn diary(&self) -> Vec<String> {
        std::mem::take(&mut *self.diary.borrow_mut())
    }

    fn title(&self) -> Vec<String> {
        self.desk.words("page__title")
    }

    fn account(&mut self, says: &str) {
        let more = self.desk.paper.having("tv-side__foot")[0];
        let button = self.desk.paper.inside(more).into_iter().find(|id| self.desk.paper.attr(*id, "aria-label") == "Konto").expect("a button");
        self.desk.press(button);
        self.presses("tv-item", says);
    }
}

#[test]
fn an_administrator_sees_everything_and_how_much_waits() {
    let house = House::new(who("anna", "admin", Some("administrator"), &[]));
    let menu = house.menu();
    assert_eq!(menu[..7], ["Wszystkie aplikacje", "Moja praca 3", "Chat", "Tłumacz", "Kontakty", "Laboratorium", "Wyłączona"]);
    assert!(menu.contains(&"Mesh 2".to_owned()) && menu.contains(&"Serwisy".to_owned()), "only what waits for somebody is counted");
    // Rights in the organization open these, not the role.
    assert!(!menu.iter().any(|own| own.contains("Ochrona danych") || own.contains("Katalog danych")));
    // What waits in a closed part is seen on its name.
    assert_eq!(house.desk.words("tv-side__part"), ["Moje aplikacje", "Automatyzacja", "Infrastruktura 2", "Nadzór", "Administracja"]);
    assert_eq!(house.desk.words("tv-brand__mark"), ["Produkcja"]);
    assert_eq!(house.desk.words("tv-side__foot"), ["AN anna Administrator"]);
    // With nothing in the address the program begins with its first screen.
    assert_eq!((house.title(), house.stage.address()), (vec!["chat pl".to_owned()], "chat".to_owned()));
    assert_eq!(house.desk.words("is-on"), ["Chat"]);
    assert_eq!(house.diary(), ["chat begins"]);
}

#[test]
fn nobody_is_asked_about_what_the_person_may_not_see() {
    let house = House::new(who("jan", "user", Some("analyst"), &["compliance.catalog.read"]));
    let menu = house.menu();
    assert_eq!(menu, ["Wszystkie aplikacje", "Moja praca 3", "Chat", "Tłumacz", "Kontakty", "Laboratorium", "Wyłączona", "Flow Builder", "Mapy", "Zdarzenia", "Katalog danych", "Struktura organizacyjna"]);
    assert!(house.asked.contains(&"tasks".to_owned()) && !house.asked.contains(&"pairings".to_owned()), "{:?}", house.asked);
    let reads = House::new(who("ewa", "power_user", None, &["system.read"]));
    assert_eq!(reads.desk.words("tv-side__foot"), ["EW ewa Zaawansowany użytkownik"]);
    let menu = reads.menu();
    assert!(["Prompty", "Scheduler", "Serwisy", "Ustawienia", "Mesh 2"].iter().all(|own| menu.contains(&(*own).to_owned())), "{menu:?}");
    // An auditor changes nothing, so no application is theirs; the program before
    // this one has the screen they begin with.
    let audits = House::new(who("ola", "user", Some("auditor"), &["audit.read"]));
    assert_eq!(audits.desk.words("tv-side__part")[0], "Automatyzacja");
    assert_eq!(*audits.stage.out.borrow(), ["audit"]);
}

#[test]
fn a_person_goes_from_screen_to_screen_and_finds_them_as_they_were() {
    let stage = Stage::new();
    stage.go("other?of=1");
    let mut house = House::at(stage, who("anna", "admin", None, &[]));
    assert_eq!(house.title(), ["other?of=1 pl"]);
    house.opens("Chat");
    assert_eq!(house.diary(), ["other?of=1 begins", "other?of=1 not seen", "chat begins"]);
    assert_eq!(*house.stage.addresses.borrow(), ["other?of=1", "chat"]);
    // From a screen to another one.
    let page = house.desk.paper.having("page")[0];
    house.desk.press(page);
    assert_eq!((house.title(), house.diary()), (vec!["other?of=1 pl".to_owned()], vec!["chat not seen".to_owned(), "other?of=1 seen".to_owned()]));
    // To what this program does not have yet: the person stays, and so does the mark.
    house.opens("Chat");
    house.opens("Laboratorium");
    house.opens("Kontakty");
    let page = house.desk.paper.having("page")[0];
    assert!(house.desk.event(page, On::Double, Event::default()));
    assert_eq!(*house.stage.out.borrow(), ["quant?instance=lab", "addon-app?addonId=kontakty+1&panelId=main&layout=workspace", "far?a=b"]);
    assert_eq!((house.title(), house.desk.words("is-on")), (vec!["chat pl".to_owned()], vec!["Chat".to_owned()]));
    // Somebody went back in the browser.
    house.stage.go("other?of=1");
    house.stage.stir(Stir::Moved);
    house.goes();
    assert_eq!(house.title(), ["other?of=1 pl"]);
}

#[test]
fn an_address_nobody_has_a_screen_for_leaves_the_person_where_they_begin() {
    let stage = Stage::new();
    stage.alone.set(true);
    stage.go("gone?x=1");
    let house = House::at(stage, who("anna", "admin", None, &[]));
    assert_eq!((house.title(), house.desk.words("is-on")), (vec!["chat pl".to_owned()], vec!["Chat".to_owned()]));
    assert_eq!(house.desk.words("tv-toast__title"), ["Tego ekranu jeszcze tu nie ma"]);
}

#[test]
fn the_menu_is_kept_as_the_person_left_it() {
    let mut house = House::new(who("anna", "admin", None, &[]));
    let closed = |house: &House| house.desk.paper.having("tv-side__part").into_iter().filter(|id| house.desk.paper.has(*id, "is-closed")).map(|id| house.desk.paper.words(id)).collect::<Vec<_>>();
    assert_eq!(closed(&house), ["Automatyzacja", "Infrastruktura 2", "Nadzór", "Administracja"], "the applications are what most people come for");
    house.presses("tv-side__part", "Infrastruktura");
    house.presses("tv-side__part", "Nadzór");
    house.presses("tv-side__part", "Moje aplikacje");
    assert_eq!(house.stage.kept(CLOSED).as_deref(), Some("menu.administration,menu.apps,menu.automation"));
    let size = |house: &mut House, says: &str| {
        let head = house.desk.paper.having("tv-side__head")[0];
        let button = house.desk.paper.inside(head).into_iter().find(|id| house.desk.paper.attr(*id, "aria-label") == says).expect("a button");
        house.desk.press(button);
    };
    size(&mut house, "Zwiń menu");
    assert_eq!(house.stage.kept("tentaflow_sidebar_collapsed").as_deref(), Some("1"));
    let House { stage, desk, me, .. } = house;
    drop(desk);
    stage.run();
    stage.asked.borrow_mut().clear();
    let mut house = House::at(stage, me);
    let program = house.desk.paper.having("tv-program")[0];
    assert!(house.desk.paper.has(program, "is-small"));
    size(&mut house, "Rozwiń menu");
    // The person is on a screen of the applications, so these are open now.
    assert_eq!(closed(&house), ["Automatyzacja", "Administracja"]);
    assert_eq!(house.stage.kept(CLOSED).as_deref(), Some("menu.administration,menu.apps,menu.automation"), "nobody chose that");
}

#[test]
fn another_language_reaches_every_corner() {
    let mut house = House::new(who("anna", "admin", Some("administrator"), &[]));
    house.account("Język");
    house.presses("tv-item", "English");
    assert_eq!(house.stage.kept(LANGUAGE).as_deref(), Some("en"));
    assert_eq!(house.title(), ["chat en"]);
    assert_eq!(house.menu()[..2], ["All apps", "My work 3"]);
    assert_eq!(house.desk.words("tv-brand__mark"), ["Prod"]);
    house.stage.opens.set(false);
    house.back.clone().expect("a line").breaks(1006);
    house.goes();
    assert!(house.desk.words("tv-banner")[0].starts_with("The node is not answering"));
}

#[test]
fn the_program_says_that_the_server_is_gone_and_goes_on_when_it_is_back() {
    let mut house = House::new(who("anna", "admin", None, &[]));
    house.diary();
    house.stage.opens.set(false);
    house.back.clone().expect("a line").breaks(1006);
    house.goes();
    let strip = house.desk.words("tv-banner");
    assert!(strip[0].starts_with("Węzeł nie odpowiada Przeglądarka ma łączność z siecią, ale węzeł serwer-sum nie odpowiada."), "{strip:?}");
    assert_eq!(house.desk.words("tv-banner__now"), ["próba 1 · kolejna za 1 s"]);
    assert_eq!((house.title(), house.diary()), (vec!["chat pl".to_owned()], vec!["chat away".to_owned()]));
    house.pass(4_000.0);
    assert!(house.desk.words("tv-banner__now")[0].starts_with("próba 3 · kolejna za"), "{:?}", house.desk.words("tv-banner__now"));
    house.stage.online.set(false);
    house.pass(1_000.0);
    assert_eq!(house.desk.words("tv-banner__title"), ["Brak sieci na tym urządzeniu"]);
    assert_eq!(house.diary(), Vec::<String>::new(), "it is told once");
    // Meanwhile a right was given.
    house.me.org_permissions = vec!["compliance.catalog.read".into()];
    house.stage.opens.set(true);
    house.presses("tv-btn", "Połącz teraz");
    house.goes();
    assert!(house.desk.paper.having("tv-banner").is_empty());
    assert_eq!(house.diary(), ["chat back"]);
    assert!(house.menu().contains(&"Katalog danych".to_owned()));
    // And taken away while the line was there.
    house.me.org_permissions.clear();
    house.back.clone().expect("a line").tells(&["AuthMeResponseBody"], &house.me.clone());
    house.goes();
    assert!(!house.menu().contains(&"Katalog danych".to_owned()));
    assert_eq!(house.diary(), Vec::<String>::new());
    // Another role is another program, at the same address.
    house.me.role = "user".into();
    house.back.clone().expect("a line").tells(&["AuthMeResponseBody"], &house.me.clone());
    house.goes();
    assert_eq!(house.diary(), ["chat leaves", "chat begins"]);
    assert!(!house.menu().iter().any(|own| own.contains("Serwisy")));
}

#[test]
fn a_computer_nobody_is_at_asks_and_then_closes_the_session() {
    let mut house = House::new(who("anna", "admin", None, &[]));
    house.pass(5.0 * MINUTE);
    assert_eq!(house.reported.len(), 1, "nobody was here, so there is nothing to tell");
    house.touches();
    house.pass(20_000.0);
    assert_eq!(house.reported.len(), 2);
    // A model still answers, and the person waits for it.
    *house.holds.borrow_mut() = true;
    house.pass(12.0 * MINUTE);
    assert!(house.desk.paper.having("tv-window").is_empty());
    *house.holds.borrow_mut() = false;
    house.pass(9.0 * MINUTE + 20_000.0);
    assert!(house.desk.words("tv-window")[0].starts_with("Czy nadal tu jesteś? Od 9 minut nikt nic tu nie robił."), "{:?}", house.desk.words("tv-window"));
    // A mouse pushed by accident keeps nobody signed in; the button does.
    house.touches();
    house.pass(5_000.0);
    assert_eq!(house.desk.paper.having("tv-window").len(), 1);
    house.presses("tv-btn", "Zostaję");
    assert!(house.desk.paper.having("tv-window").is_empty());
    // So does work in another window of the browser.
    house.pass(9.0 * MINUTE + 20_000.0);
    assert_eq!(house.desk.paper.having("tv-window").len(), 1);
    let now = house.stage.now();
    house.stage.keep(SEEN, &format!("{now:.0}"));
    house.pass(2_000.0);
    assert!(house.desk.paper.having("tv-window").is_empty());
    house.pass(10.0 * MINUTE + 20_000.0);
    assert_eq!(house.stage.kept(TOKEN), None);
    assert_eq!(house.stage.kept(IDLE_END).as_deref(), Some("10"));
    assert_eq!(house.desk.words("tv-login__why"), ["Wylogowaliśmy Cię, bo przez 10 minut nikt nic tu nie robił. Zaloguj się ponownie."]);
    assert_eq!(house.stage.address(), "chat", "the same person comes back to the same place");
    assert!(house.title().is_empty());
}

#[test]
fn a_session_the_server_closed_for_nobody_says_why() {
    let mut house = House::new(who("anna", "admin", None, &[]));
    // The computer slept; the server did not wait for it.
    house.back.clone().expect("a line").closes(4011, "session_idle");
    house.goes();
    assert_eq!(house.desk.words("tv-login__why").len(), 1);
    assert_eq!(house.stage.kept(IDLE_END).as_deref(), Some("10"));
}

#[test]
fn a_person_signs_out_and_the_next_one_sees_nothing_of_theirs() {
    let mut house = House::new(who("anna", "admin", None, &[]));
    house.opens("Chat");
    house.diary();
    // The server says nothing to it, and is not waited for.
    house.account("Wyloguj");
    assert!(house.asked.contains(&"leave".to_owned()));
    assert_eq!(house.title(), ["chat pl"]);
    house.pass(3_000.0);
    assert_eq!((house.stage.kept(TOKEN), house.stage.address()), (None, String::new()));
    assert!(house.title().is_empty() && house.desk.paper.having("tv-side").is_empty());
    assert_eq!(house.diary(), ["chat leaves"]);
    house.me = who("jan", "user", None, &[]);
    for (at, says) in ["jan", "x"].iter().enumerate() {
        let field = house.desk.paper.having("tv-login__input").into_iter().filter(|id| house.desk.paper.has_attr(*id, "autocomplete")).nth(at).expect("a field");
        house.desk.type_in(field, says);
    }
    let form = house.desk.paper.having("tv-login__form")[0];
    assert!(house.desk.event(form, On::Send, Event::default()));
    house.goes();
    assert_eq!(house.desk.words("tv-side__foot"), ["JA jan Użytkownik"]);
    assert_eq!(house.diary(), ["chat begins"]);
}
