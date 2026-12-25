// Coming in, being sent away, and coming back.

use std::rc::Rc;

use tentaflow_protocol::message_body::*;
use tentaflow_view::node::{Event, On};
use tentaflow_view::paper::Desk;
use tentaflow_view::{Control, Cx, Locale, Node};

use crate::entry::{Entry, EntryMsg, IDLE_END};
use crate::link::Server;
use crate::place::{Place, Sound, Stir};
use crate::play::Stage;
use crate::session::TOKEN;
use crate::words::WORDS;

/// The door alone, begun the way the program begins it.
struct Door(Entry);

enum DoorMsg {
    Begin,
    Entry(EntryMsg),
}

impl Control for Door {
    type Msg = DoorMsg;

    fn view(&self) -> Node<DoorMsg> {
        self.0.view().map(DoorMsg::Entry)
    }

    fn update(&mut self, message: DoorMsg, cx: &mut Cx<DoorMsg>) {
        cx.inside(DoorMsg::Entry, |cx| match message {
            DoorMsg::Begin => self.0.begin(cx),
            DoorMsg::Entry(message) => self.0.update(message, cx),
        });
    }
}

fn locale() -> Locale {
    Locale::new("pl").knows(&WORDS)
}

fn door(stage: &Rc<Stage>) -> Desk<Door> {
    let mut desk = Desk::new(Door(Entry::new(Server::new(stage.clone()), "", locale())));
    desk.send(DoorMsg::Begin);
    goes(stage, &mut desk);
    desk
}

fn goes(stage: &Rc<Stage>, desk: &mut Desk<Door>) {
    for _ in 0..4 {
        stage.run();
        desk.settle();
    }
}

fn fills(desk: &mut Desk<Door>, typed: &[&str]) {
    for (at, says) in typed.iter().enumerate() {
        let field = desk.paper.having("tv-login__input").into_iter().filter(|id| desk.paper.has_attr(*id, "autocomplete")).nth(at).expect("a field");
        desk.type_in(field, says);
    }
    let form = desk.paper.having("tv-login__form")[0];
    assert!(desk.event(form, On::Send, Event::default()));
}

const SIGNS: [&str; 1] = ["AuthLoginRequestBody"];

fn granted() -> AuthLoginResponse {
    AuthLoginResponse { jwt: "token".into(), user_id: [7; 16], role: "user".into(), must_change_password: false, recovery_codes: Vec::new() }
}

fn anna() -> AuthMeResponse {
    AuthMeResponse { user_id: [7; 16], username: "anna".into(), role: "user".into(), must_change_password: false, org_id: None, org_permissions: Vec::new(), ready_role: None }
}

fn says_who(stage: &Rc<Stage>, desk: &mut Desk<Door>, me: &AuthMeResponse) {
    stage.asked(&["AuthMeRequest"]).back.answers(&["AuthMeResponseBody"], me);
    goes(stage, desk);
}

#[test]
fn a_name_and_a_password_let_a_person_in() {
    let stage = Stage::new();
    stage.keep(IDLE_END, "15");
    let mut desk = door(&stage);
    assert_eq!(desk.words("tv-login__why"), ["Wylogowaliśmy Cię, bo przez 15 minut nikt nic tu nie robił. Zaloguj się ponownie."]);
    fills(&mut desk, &["anna", "zle"]);
    let asked = stage.asked(&SIGNS);
    assert_eq!(asked.reads::<AuthLoginRequest>(&SIGNS).map(|enters| (enters.username, enters.password, enters.code)), Some(("anna".into(), "zle".into(), None)));
    asked.back.refuses(ProtocolErrorCode::AuthRequired, "invalid credentials");
    goes(&stage, &mut desk);
    assert_eq!(desk.words("tv-login__trouble"), ["Zły login albo hasło. Sprawdź je i spróbuj ponownie."]);
    assert_eq!(*stage.sounds.borrow(), [Sound::Refused]);
    fills(&mut desk, &["anna", "dobre"]);
    stage.asked(&SIGNS).back.answers(&SIGNS_IN, &granted());
    goes(&stage, &mut desk);
    assert_eq!(stage.kept(TOKEN).as_deref(), Some("token"));
    assert_eq!(stage.kept(IDLE_END), None, "it was said, and it is over");
    assert!(desk.told.is_empty(), "nobody is in before it is known who");
    says_who(&stage, &mut desk, &anna());
    assert_eq!(desk.told, ["in"]);
    assert_eq!(desk.control.0.me().map(|me| me.username.as_str()), Some("anna"));
    assert!(desk.words("tv-login__trouble").is_empty());
    assert_eq!(stage.sounds.borrow().last(), Some(&Sound::In));
}

const SIGNS_IN: [&str; 1] = ["AuthLoginResponseBody"];
const CODE: [&str; 2] = ["IamBody", "ResSecondFactorNeeded"];

#[derive(serde::Serialize)]
struct Needed {
    setup: Option<SecondFactorSetup>,
}

#[test]
fn every_refusal_has_its_own_words() {
    let stage = Stage::new();
    let mut desk = door(&stage);
    for (code, says, words) in [
        (ProtocolErrorCode::RateLimited, "", "Za dużo prób logowania"),
        (ProtocolErrorCode::AuthRequired, "account is disabled", "To konto jest wyłączone"),
        (ProtocolErrorCode::Internal, "boom", "przez błąd po swojej stronie"),
    ] {
        fills(&mut desk, &["anna", "x"]);
        stage.asked(&SIGNS).back.refuses(code, says);
        goes(&stage, &mut desk);
        assert!(desk.words("tv-login__trouble")[0].contains(words), "{:?}", desk.words("tv-login__trouble"));
    }
    fills(&mut desk, &["anna", "x"]);
    stage.opens.set(false);
    stage.asked(&SIGNS).back.breaks(1006);
    goes(&stage, &mut desk);
    assert_eq!(desk.words("tv-login__trouble"), ["brak połączenia z węzłem, spróbuj ponownie po jego powrocie"]);
}

#[test]
fn a_lent_password_is_changed_before_anything_else() {
    let stage = Stage::new();
    let mut desk = door(&stage);
    fills(&mut desk, &["anna", "lent"]);
    stage.asked(&SIGNS).back.answers(&SIGNS_IN, &AuthLoginResponse { must_change_password: true, ..granted() });
    goes(&stage, &mut desk);
    says_who(&stage, &mut desk, &AuthMeResponse { must_change_password: true, ..anna() });
    assert!(desk.told.is_empty());
    fills(&mut desk, &["lent", "my own password", "my own password"]);
    let asked = stage.asked(&["AuthPasswordChangeRequest"]);
    assert_eq!(asked.token.as_deref(), Some("token"));
    asked.back.refuses(ProtocolErrorCode::AuthRequired, "invalid credentials");
    goes(&stage, &mut desk);
    assert_eq!(desk.words("tv-login__trouble"), ["Obecne hasło się nie zgadza. Wpisz je jeszcze raz."]);
    fills(&mut desk, &["lent", "my own password", "my own password"]);
    #[derive(serde::Serialize)]
    struct Changed {
        ok: bool,
    }
    stage.asked(&["AuthPasswordChangeRequest"]).back.answers(&["AuthPasswordChangeResponse"], &Changed { ok: true });
    goes(&stage, &mut desk);
    // The session was good for that only; now they sign in like anybody.
    let asked = stage.asked(&SIGNS);
    assert_eq!((asked.token.as_deref(), asked.reads::<AuthLoginRequest>(&SIGNS).map(|enters| (enters.username, enters.password))), (None, Some(("anna".into(), "my own password".into()))));
    asked.back.answers(&SIGNS_IN, &AuthLoginResponse { jwt: "another".into(), ..granted() });
    goes(&stage, &mut desk);
    says_who(&stage, &mut desk, &anna());
    assert_eq!(desk.told, ["in"]);
}

#[test]
fn a_phone_is_added_and_its_codes_are_kept() {
    let stage = Stage::new();
    let mut desk = door(&stage);
    fills(&mut desk, &["anna", "x"]);
    let setup = |secret: &str| Needed { setup: Some(SecondFactorSetup { secret: secret.into(), address: format!("otpauth://totp/TentaFlow:anna?secret={secret}") }) };
    stage.asked(&SIGNS).back.answers(&CODE, &setup("ABCD"));
    goes(&stage, &mut desk);
    fills(&mut desk, &["123456"]);
    let asked = stage.asked(&SIGNS);
    assert_eq!(asked.reads::<AuthLoginRequest>(&SIGNS).map(|enters| (enters.password, enters.code)), Some(("x".into(), Some("123456".into()))));
    // The picture was there for too long, and there is a new one.
    asked.back.answers(&CODE, &setup("EFGH"));
    goes(&stage, &mut desk);
    assert_eq!(desk.words("tv-login__trouble"), ["Minęło za dużo czasu. Zeskanuj nowy obrazek."]);
    fills(&mut desk, &["654321"]);
    stage.asked(&SIGNS).back.answers(&SIGNS_IN, &AuthLoginResponse { recovery_codes: vec!["one".into(), "two".into()], ..granted() });
    goes(&stage, &mut desk);
    assert_eq!(desk.words("tv-login__codes"), ["one two"]);
    assert_eq!(stage.kept(TOKEN), None, "first the codes");
    let done = desk.says("tv-btn", "Mam je, dalej");
    desk.press(done);
    goes(&stage, &mut desk);
    says_who(&stage, &mut desk, &anna());
    assert_eq!(desk.told, ["in"]);
}

#[test]
fn a_session_that_is_kept_is_taken_up_without_the_door() {
    let stage = Stage::new();
    stage.keep(TOKEN, "token");
    let mut desk = door(&stage);
    assert!(desk.paper.having("tv-login__card").is_empty());
    // A server that has no answer yet is asked again.
    stage.asked(&["AuthMeRequest"]).back.refuses(ProtocolErrorCode::Internal, "");
    goes(&stage, &mut desk);
    desk.wait();
    goes(&stage, &mut desk);
    says_who(&stage, &mut desk, &anna());
    assert_eq!(desk.told, ["in"]);
    // Signed out in another window.
    stage.forget(TOKEN);
    stage.stir(Stir::Kept);
    goes(&stage, &mut desk);
    assert_eq!(desk.told, ["in", "out"]);
    assert_eq!(desk.paper.having("tv-login__card").len(), 1);
    // Somebody else signed in there: this window goes over to them.
    let stage = Stage::new();
    stage.keep(TOKEN, "token");
    let mut desk = door(&stage);
    says_who(&stage, &mut desk, &anna());
    stage.keep(TOKEN, "token of Jan");
    stage.stir(Stir::Kept);
    goes(&stage, &mut desk);
    says_who(&stage, &mut desk, &AuthMeResponse { username: "jan".into(), user_id: [8; 16], ..anna() });
    assert_eq!(desk.told, ["in", "out", "in"]);
    assert_eq!(desk.control.0.me().map(|me| me.username.as_str()), Some("jan"));
}

#[test]
fn a_session_the_server_does_not_know_leads_to_the_door() {
    let stage = Stage::new();
    stage.keep(TOKEN, "token");
    let mut desk = door(&stage);
    stage.asked(&["AuthMeRequest"]).back.refuses(ProtocolErrorCode::NotFound, "user not found");
    goes(&stage, &mut desk);
    assert_eq!(desk.paper.having("tv-login__card").len(), 1);
    assert_eq!(stage.kept(TOKEN), None);
}
