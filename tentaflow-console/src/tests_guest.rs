// The door and a single screen inside the program that is written in JavaScript.

use std::rc::Rc;

use tentaflow_protocol::message_body::ProtocolErrorCode;
use tentaflow_view::node::{Event, On};
use tentaflow_view::paper::Desk;
use tentaflow_view::Locale;

use crate::guest::{Door, Room};
use crate::link::Server;
use crate::place::Place;
use crate::play::{Back, Stage};
use crate::program::LANGUAGE;
use crate::screen::Of;
use crate::session::TOKEN;
use crate::tests_entry::{anna, fills, goes, granted, says_who, SIGNS, SIGNS_IN};
use crate::tests_program::{Diary, Page};

thread_local! {
    static DIARY: Diary = Diary::default();
    static HOLDS: Rc<std::cell::RefCell<bool>> = Rc::default();
}

fn page(of: Of) -> Page {
    Page { locale: of.locale, address: "page".into(), diary: DIARY.with(Rc::clone), holds: HOLDS.with(Rc::clone) }
}

/// What the screen wrote down since the last time.
fn diary() -> Vec<String> {
    DIARY.with(|diary| diary.take())
}

fn room(stage: &Rc<Stage>) -> Desk<Room<Page>> {
    stage.keep(TOKEN, "token");
    let mut desk = Desk::new(Room::new(Server::new(stage.clone()), Locale::new("pl"), page));
    desk.does(Room::begin);
    goes(stage, &mut desk);
    desk
}

/// Answers who the person is, and gives the line it was asked on.
fn is_anna(stage: &Rc<Stage>, desk: &mut Desk<Room<Page>>) -> Back {
    let asked = stage.asked(&["AuthMeRequest"]);
    asked.back.answers(&["AuthMeResponseBody"], &anna());
    goes(stage, desk);
    asked.back
}

#[test]
fn the_door_lets_a_person_in_and_is_gone() {
    let stage = Stage::new();
    let mut desk = Desk::new(Door::new(Server::new(stage.clone()), "logo.png", Locale::new("pl")));
    desk.does(Door::begin);
    goes(&stage, &mut desk);
    desk.press(desk.paper.having("tv-login__lang")[0]);
    desk.press(desk.says("tv-item", "English"));
    assert_eq!((desk.words("tv-login__label"), stage.kept(LANGUAGE).as_deref()), (vec!["Username".to_owned(), "Password".to_owned()], Some("en")));
    assert_eq!(std::mem::take(&mut desk.given), [("language", "en".to_owned())]);
    fills(&mut desk, &["anna", "dobre"]);
    stage.asked(&SIGNS).back.answers(&SIGNS_IN, &granted());
    goes(&stage, &mut desk);
    says_who(&stage, &mut desk, &anna());
    assert_eq!(desk.told, ["language", "in"], "it is still seen, going away");
    desk.wait();
    assert_eq!(desk.told, ["language", "in", "gone"]);
    assert!(desk.paper.having("tv-login__card").is_empty());
}

#[test]
fn a_screen_goes_on_while_another_one_is_looked_at() {
    let stage = Stage::new();
    let mut desk = room(&stage);
    assert!(desk.words("page__title").is_empty(), "nobody knows yet who looks at it");
    is_anna(&stage, &mut desk);
    assert_eq!((desk.words("page__title"), diary()), (vec!["page pl".to_owned()], vec!["page begins".to_owned()]));
    assert_eq!(std::mem::take(&mut desk.given), [("there", String::new())]);
    desk.does(|room, cx| room.speaks("en", cx));
    assert_eq!(desk.words("page__title"), ["page en"]);
    // Where it leads to, the program around it knows.
    desk.press(desk.paper.having("page")[0]);
    assert_eq!(std::mem::take(&mut desk.given), [("go", "other?of=1".to_owned())]);
    desk.does(|room, cx| room.seen(false, cx));
    assert!(desk.words("page__title").is_empty());
    desk.does(|room, cx| room.seen(true, cx));
    assert_eq!((desk.words("page__title"), diary()), (vec!["page en".to_owned()], vec!["page not seen".to_owned(), "page seen".to_owned()]));
}

#[test]
fn a_screen_that_was_left_before_it_was_ready_is_not_shown() {
    let stage = Stage::new();
    let mut desk = room(&stage);
    desk.does(|room, cx| room.seen(false, cx));
    is_anna(&stage, &mut desk);
    assert!(desk.words("page__title").is_empty());
    assert_eq!(diary(), ["page begins", "page not seen"]);
}

#[test]
fn a_screen_waits_for_the_line_and_for_the_same_person() {
    let stage = Stage::new();
    let mut desk = room(&stage);
    // A server that has no answer yet is asked again.
    stage.asked(&["AuthMeRequest"]).back.refuses(ProtocolErrorCode::Internal, "");
    goes(&stage, &mut desk);
    desk.wait();
    goes(&stage, &mut desk);
    let back = is_anna(&stage, &mut desk);
    assert_eq!(std::mem::take(&mut desk.told), ["there"]);
    HOLDS.with(|holds| holds.replace(true));
    let press = |desk: &mut Desk<Room<Page>>| assert!(desk.event(desk.paper.having("page")[0], On::Press, Event::default()));
    press(&mut desk);
    press(&mut desk);
    assert_eq!(std::mem::take(&mut desk.told), ["go", "holds", "go"], "it is said once that somebody waits here");
    stage.opens.set(false);
    back.breaks(1006);
    goes(&stage, &mut desk);
    assert_eq!((std::mem::take(&mut desk.told), diary()), (vec!["holds"], vec!["page begins".to_owned(), "page away".to_owned()]), "nobody waits for a server that is not there");
    stage.opens.set(true);
    stage.pass(3_000.0);
    goes(&stage, &mut desk);
    assert!(diary().is_empty(), "first it asks whether it is the same person");
    is_anna(&stage, &mut desk);
    assert_eq!((std::mem::take(&mut desk.told), diary()), (vec!["holds"], vec!["page back".to_owned()]));
}
