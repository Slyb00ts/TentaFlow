// =============================================================================
// File: tentaflow-view/src/tests_login.rs
// Purpose: The way into the program, step after step, as a person goes it.
// =============================================================================

use crate::login::{Asks, Login, LoginField, LoginMsg};
use crate::node::{boxed, Event, Node, On};
use crate::paper::Desk;
use crate::run::{Control, Cx, Nested};
use crate::Locale;

/// The owner of the sign-in: it says what the test wants it to say.
struct Door(Nested<Login>, Vec<String>);

enum DoorMsg {
    Login(LoginMsg),
    Does(fn(&mut Login, &mut Cx<LoginMsg>)),
}

impl Control for Door {
    type Msg = DoorMsg;

    fn view(&self) -> Node<DoorMsg> {
        self.0.before(DoorMsg::Login, boxed("tv-x"))
    }

    fn update(&mut self, message: DoorMsg, cx: &mut Cx<DoorMsg>) {
        let told = match message {
            DoorMsg::Login(message) => self.0.update(message, cx, DoorMsg::Login),
            DoorMsg::Does(does) => self.0.change(cx, DoorMsg::Login, does),
        };
        for (name, data) in told {
            let said: Vec<String> = data.iter().map(|(_, value)| value.text().unwrap_or("").to_owned()).collect();
            self.1.push(format!("{name}:{}", said.join(",")));
        }
    }
}

fn door() -> Desk<Door> {
    Desk::new(Door(Nested::new("login", Login::new("logo.png", 7, Locale::new("pl"))), Vec::new()))
}

fn fill(desk: &mut Desk<Door>, all: &[&str]) {
    for (nth, says) in all.iter().enumerate() {
        let field = desk.paper.having("tv-login__input").into_iter().filter(|id| !desk.paper.has(*id, "tv-login__lang")).nth(nth).expect("a field");
        desk.type_in(field, says);
    }
}

fn send(desk: &mut Desk<Door>) {
    let form = desk.paper.having("tv-login__form")[0];
    assert!(desk.event(form, On::Send, Event::default()));
}

#[test]
fn a_person_with_a_name_and_a_password_goes_in() {
    let mut desk = door();
    assert_eq!(desk.words("tv-login__label"), ["Login", "Hasło"]);
    assert_eq!(desk.paper.having("is-shut").len(), 1);
    fill(&mut desk, &["anna"]);
    send(&mut desk);
    assert!(desk.control.1.is_empty(), "there is no password yet");
    assert_eq!(desk.words("is-wrong"), ["Hasło"]);
    assert_eq!(desk.keyboard, Some("login/password".into()));
    fill(&mut desk, &[" anna ", " tajne "]);
    assert!(desk.paper.having("is-wrong").is_empty());
    send(&mut desk);
    // A name has no spaces around it, a password may.
    assert_eq!(desk.control.1, ["enter:anna, tajne "]);
    assert_eq!(desk.words("tv-btn--main"), ["Zaloguj…"]);
    send(&mut desk);
    assert_eq!(desk.control.1.len(), 1, "it was sent already");
    desk.send(DoorMsg::Does(|login, cx| login.refuse("Zły login albo hasło.", cx)));
    assert_eq!((desk.words("tv-login__trouble"), desk.words("tv-btn--main")), (vec!["Zły login albo hasło.".to_owned()], vec!["Zaloguj".to_owned()]));
    send(&mut desk);
    assert!(desk.words("tv-login__trouble").is_empty());
    desk.send(DoorMsg::Does(|login, cx| login.let_in(cx)));
    assert_eq!((desk.paper.having("is-coming").len(), desk.paper.having("tv-login__card").len()), (1, 1));
    desk.wait();
    assert!(desk.paper.having("tv-login__card").is_empty() && desk.paper.having("tv-x").len() == 1);
    desk.send(DoorMsg::Does(|login, cx| login.comes("Nikt nic tu nie robił.", cx)));
    assert_eq!(desk.words("tv-login__why"), ["Nikt nic tu nie robił."]);
    assert!(desk.paper.having("tv-login__input").iter().all(|id| desk.paper.attr(*id, "value").is_empty()), "nothing of the one before is left");
}

#[test]
fn a_new_password_is_long_and_new_and_typed_twice() {
    let mut desk = door();
    fill(&mut desk, &["anna", "stare-haslo"]);
    send(&mut desk);
    desk.send(DoorMsg::Does(|login, cx| login.asks(Asks::Change, cx)));
    for bad in [["stare-haslo", "krótkie", "krótkie"], ["stare-haslo", "stare-haslo", "stare-haslo"], ["stare-haslo", "nowe-haslo", "nowe-hasło"]] {
        fill(&mut desk, &bad);
        send(&mut desk);
        assert_eq!((desk.control.1.len(), desk.words("tv-login__trouble").len()), (1, 1), "{bad:?}");
    }
    fill(&mut desk, &["stare-haslo", "nowe-haslo", "nowe-haslo"]);
    send(&mut desk);
    assert_eq!(desk.control.1.last().map(String::as_str), Some("change:anna,stare-haslo,nowe-haslo"));
    let back = desk.says("tv-btn--quiet", "Wróć");
    desk.press(back);
    assert_eq!((desk.control.1.last().map(String::as_str), desk.words("tv-login__label").len()), (Some("back:"), 2));
}

#[test]
fn a_phone_is_added_its_code_asked_for_and_the_spare_codes_kept() {
    let mut desk = door();
    fill(&mut desk, &["anna", "tajne"]);
    send(&mut desk);
    desk.send(DoorMsg::Does(|login, cx| login.asks(Asks::Phone { address: "otpauth://totp/TentaFlow:anna?secret=JBSWY3DPEHPK3PXP".into(), secret: "JBSWY3DPEHPK3PXP".into() }, cx)));
    assert_eq!((desk.paper.having("tv-qr").len(), desk.paper.having("tv-login__secret").len()), (1, 0));
    let fold = desk.paper.having("tv-login__fold")[0];
    desk.press(fold);
    assert_eq!(desk.words("tv-login__secret"), ["JBSW Y3DP EHPK 3PXP"]);
    fill(&mut desk, &["123 456 "]);
    send(&mut desk);
    assert_eq!(desk.control.1.last().map(String::as_str), Some("code:123 456"));
    desk.send(DoorMsg::Does(|login, cx| login.refuse("Kod się nie zgadza.", cx)));
    let field = desk.paper.having("tv-login__input")[0];
    assert_eq!((desk.paper.attr(field, "value"), desk.keyboard.clone()), ("", Some("login/code".into())));
    desk.send(DoorMsg::Does(|login, cx| login.asks(Asks::Keep(vec!["aaaa-1111".into(), "bbbb-2222".into()]), cx)));
    desk.send(DoorMsg::Login(LoginMsg::Copy));
    desk.send(DoorMsg::Login(LoginMsg::Save));
    assert_eq!((desk.copied.as_slice(), desk.saved.len()), (["aaaa-1111\nbbbb-2222".to_owned()].as_slice(), 1));
    assert!(desk.saved[0].0.ends_with(".txt") && desk.saved[0].1.ends_with("aaaa-1111\nbbbb-2222\n"));
    let kept = desk.paper.having("tv-btn--main")[0];
    desk.press(kept);
    assert_eq!(desk.control.1.last().map(String::as_str), Some("kept:"));
    desk.send(DoorMsg::Does(|login, cx| login.asks(Asks::Code, cx)));
    desk.send(DoorMsg::Login(LoginMsg::Type(LoginField::Code, "1".into())));
    assert_eq!(desk.words("tv-login__hint").len(), 1);
}

#[test]
fn another_language_is_asked_of_the_owner_who_brings_its_words() {
    let mut desk = door();
    let lang = desk.paper.having("tv-login__lang")[0];
    desk.press(lang);
    let english = desk.says("tv-item", "English");
    desk.press(english);
    assert_eq!(desk.control.1, ["language:en"]);
    desk.send(DoorMsg::Does(|login, _| login.speaks(Locale::new("en"))));
    assert_eq!(desk.words("tv-login__label")[1], "Password");
    assert!(desk.paper.having("tv-item").is_empty());
}
