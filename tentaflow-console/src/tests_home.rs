// What the menu shows to whom, the first screen, and the menu around a program
// that is written in JavaScript.

use std::rc::Rc;

use serde_json::{json, Value};
use tentaflow_protocol::message_body::{AppEntryWire, AuthMeResponse};
use tentaflow_view::paper::Desk;
use tentaflow_view::Locale;

use crate::around::Around;
use crate::guest::Room;
use crate::home::Home;
use crate::link::Server;
use crate::menu::Menu;
use crate::place::Place;
use crate::play::Stage;
use crate::session::TOKEN;
use crate::tests_entry::{anna, goes};
use crate::words::WORDS;

/// As `auth/ready_roles.rs` gives them to an auditor; an administrator has none
/// of these by name.
const AUDITOR: [&str; 5] = ["org.read", "audit.read", "iam.read", "system.read", "models.registry.read"];
const READ: [&str; 8] = ["mesh", "prompts", "services", "models", "settings", "users", "access-keys", "audit"];

fn menu(role: &str, ready: Option<&str>, rights: &[&str]) -> Menu {
    Menu::new(Rc::new(AuthMeResponse { role: role.into(), org_id: Some("org".into()), org_permissions: rights.iter().map(|own| (*own).to_owned()).collect(), ready_role: ready.map(str::to_owned), ..anna() }), None)
}

fn app(id: &str, kind: &str, title: &str, order: i32, group: &str, target: &str) -> Value {
    json!({ "addon_id": id, "package_id": id, "kind": kind, "title": title, "title_key": null, "icon": "i-flask", "description": "", "description_key": null, "sort_order": order, "enabled": true, "target": target, "permissions": [], "layout": "default", "group": group, "family": "data" })
}

fn apps() -> Value {
    let mut named = app("bot", "native", "Meeting Bot", 50, "daily", "meeting");
    named["title_key"] = "apps.meeting.name".into();
    named["description_key"] = "apps.meeting.desc".into();
    json!([app("notes", "wasm", "Notatki", 25, "daily", "main"), named, app("lab a", "native", "Laboratorium A", 70, "models", "quant"), app("lab b", "native", "Laboratorium B", 70, "models", "quant")])
}

fn given() -> Vec<AppEntryWire> {
    serde_json::from_value(apps()).expect("applications")
}

fn polish() -> Locale {
    Locale::new("pl").knows(&WORDS)
}

#[test]
fn an_auditor_reaches_what_they_read_and_an_administrator_everything_of_it() {
    let (auditor, administrator) = (menu("user", Some("auditor"), &AUDITOR), menu("admin", Some("administrator"), &["org.read"]));
    assert!(READ.iter().all(|id| auditor.has(id) && administrator.has(id)));
    assert!(["chat", "apps-home", "addons", "rules"].iter().all(|id| !auditor.has(id) && administrator.has(id)));
    assert_eq!((auditor.first(), administrator.first()), ("audit", "apps-home"));
}

#[test]
fn prompts_are_for_who_writes_flows_and_the_register_of_models_for_who_has_its_right() {
    assert!(menu("power_user", None, &["org.read"]).has("prompts") && !menu("power_user", None, &["org.read"]).has("models"));
    assert!(!menu("user", None, &["org.read"]).has("prompts") && menu("user", None, &["org.read", "models.registry.read"]).has("models"));
}

#[test]
fn the_menu_knows_where_every_address_belongs() {
    let mut menu = menu("admin", None, &[]);
    menu.apps(given());
    for (address, own) in [
        ("apps-home", "apps-home"),
        ("catalog", "services"),
        ("flow-builder?flowId=3", "flows"),
        ("quant?instance=lab+b&tab=runs", "quant?instance=lab+b"),
        ("addon-app?addonId=notes&panelId=other", "addon-app?addonId=notes&panelId=main&layout=default"),
        // The only one there is; of two nobody knows which.
        ("meeting", "meeting?instance=bot"),
        ("meeting-live?id=7", "meeting?instance=bot"),
        ("quant", "quant"),
    ] {
        assert_eq!(menu.goes(address), own, "{address}");
    }
    let open = |menu: &Menu| menu.parts(&polish()).into_iter().filter(|own| !own.closed).map(|own| own.label.to_string()).collect::<Vec<_>>();
    menu.goes("services");
    assert_eq!(open(&menu), ["Moje aplikacje", "Infrastruktura"]);
    menu.goes("chat");
    assert_eq!(open(&menu), ["Moje aplikacje"], "a part opens for as long as somebody is in it");
    let found = menu.found(&polish());
    let lab = found.iter().find(|own| &*own.name == "Laboratorium B").expect("to be found");
    assert_eq!((&*lab.address, &*lab.part, lab.icon), ("quant?instance=lab+b", "Moje aplikacje", "flask"));
    assert!(found.iter().any(|own| &*own.name == "Bot spotkań" && own.icon == "flask"));
}

#[test]
fn the_first_screen_has_every_application_among_those_like_it() {
    let stage = Stage::new();
    stage.keep(TOKEN, "token");
    let mut desk = Desk::new(Room::new(Server::new(stage.clone()), Locale::new("pl"), |of| Home::new(of, "logo.png")));
    desk.does(Room::begin);
    goes(&stage, &mut desk);
    stage.asked(&["AuthMeRequest"]).back.answers(&["AuthMeResponseBody"], &AuthMeResponse { display_name: "Anna Nowak".into(), ..anna() });
    goes(&stage, &mut desk);
    assert_eq!(desk.words("tv-apps__name"), ["Cześć, Anna"]);
    assert!(desk.paper.having("tv-app").is_empty(), "nothing is shown that could still move");
    let asked = stage.asked(&["ProcessBody", "TaskListRequest"]);
    asked.back.answers(&["ProcessBody", "TaskListResponse"], &json!({ "tasks": [], "total": 3, "has_more": false }));
    stage.asked(&["AddonUiBody", "ReqAppsList"]).back.answers(&["AddonUiBody", "ResAppsList"], &json!({ "apps": apps() }));
    goes(&stage, &mut desk);
    assert_eq!(desk.words("tv-apps__title"), ["Na co dzień", "Modele i badania"]);
    assert_eq!(desk.words("tv-app__name"), ["Moja praca", "Chat", "Notatki", "Tłumacz", "Bot spotkań", "Laboratorium A", "Laboratorium B"]);
    assert_eq!(desk.words("tv-count"), ["3"]);
    let tile = desk.says("tv-app", "Laboratorium B");
    desk.press(tile);
    assert_eq!(std::mem::take(&mut desk.given), [("there", String::new()), ("go", "quant?instance=lab+b".to_owned())]);
    desk.does(|room, cx| room.speaks("en", cx));
    assert_eq!((desk.words("tv-apps__name")[0].as_str(), desk.words("tv-apps__title")[0].as_str()), ("Hello, Anna", "Every day"));
}

#[test]
fn around_a_page_it_does_not_draw_the_menu_says_where_somebody_goes() {
    let stage = Stage::new();
    stage.keep(TOKEN, "token");
    stage.go("services");
    let mut desk = Desk::new(Room::new(Server::new(stage.clone()), Locale::new("pl"), |of| {
        let mut around = Around::new(of.server, "logo.png", of.me, of.locale);
        around.at(&of.address);
        around
    }));
    desk.does(Room::begin);
    goes(&stage, &mut desk);
    assert!(desk.told.is_empty(), "nobody shows a page yet that has no menu around it");
    stage.asked(&["AuthMeRequest"]).back.answers(&["AuthMeResponseBody"], &AuthMeResponse { role: "admin".into(), ..anna() });
    goes(&stage, &mut desk);
    assert_eq!((std::mem::take(&mut desk.told), desk.words("is-on")), (vec!["there"], vec!["Serwisy".to_owned()]));
    let one = desk.says("tv-side__one", "Chat");
    desk.given.clear();
    desk.press(one);
    assert_eq!(desk.given, [("go", "chat".to_owned())]);
    // Where the page went to it is told; it may have stayed.
    desk.does(|room, cx| room.does(cx, |around, _| around.at("services")));
    assert_eq!(desk.words("is-on"), ["Serwisy"]);
}
