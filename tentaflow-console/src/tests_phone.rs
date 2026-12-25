// =============================================================================
// File: tentaflow-console/src/tests_phone.rs
// Purpose: A conversation by voice without a server: where speech begins and ends,
//          how an answer is spoken, and who falls silent when both speak.
// =============================================================================

use std::rc::Rc;

use tentaflow_view::call::{CallMsg, Said};
use tentaflow_view::paper::Desk;
use tentaflow_view::{Control, Cx, Locale, Node};

use crate::phone::{Phone, PhoneMsg, Voice};
use crate::place::Deaf;
use crate::play::Stage;
use crate::words::WORDS;

const SPEECH: f32 = 0.2;
const ROOM: f32 = 0.002;
const RATE: u32 = 24_000;
const BEGIN: &str = "Włącz mikrofon, aby zacząć rozmowę";

/// Whoever has the phone, and what he was told.
struct Owner {
    phone: Phone,
    told: Vec<&'static str>,
}

type Does = Box<dyn FnOnce(&mut Phone, &mut Cx<PhoneMsg>)>;

enum OwnerMsg {
    Phone(PhoneMsg),
    Does(Does),
}

impl Control for Owner {
    type Msg = OwnerMsg;

    fn view(&self) -> Node<OwnerMsg> {
        self.phone.view().map(OwnerMsg::Phone)
    }

    fn update(&mut self, message: OwnerMsg, cx: &mut Cx<OwnerMsg>) {
        cx.inside(OwnerMsg::Phone, |cx| match message {
            OwnerMsg::Phone(message) => self.phone.update(message, cx),
            OwnerMsg::Does(does) => does(&mut self.phone, cx),
        });
        self.told.extend(cx.told().into_iter().map(|(name, _)| name));
    }
}

struct Room {
    stage: Rc<Stage>,
    desk: Desk<Owner>,
}

impl Room {
    fn new() -> Room {
        let stage = Stage::new();
        let phone = Phone::new(stage.clone(), Locale::new("pl").knows(&WORDS), "Asystent");
        let mut desk = Desk::new(Owner { phone, told: Vec::new() });
        desk.send(OwnerMsg::Phone(PhoneMsg::Call(CallMsg::Wide(900.0, 620.0))));
        Room { stage, desk }
    }

    /// The conversation goes on already.
    fn open() -> Room {
        let mut room = Room::new();
        room.press(BEGIN);
        room.hears(ROOM, 400.0);
        room
    }

    fn press(&mut self, says: &str) {
        let all = self.desk.paper.having("tv-call__button");
        let id = *all.iter().find(|id| self.desk.paper.attr(**id, "aria-label") == says).unwrap_or_else(|| panic!("no button {says}: {:?}", all.iter().map(|id| self.desk.paper.attr(*id, "aria-label")).collect::<Vec<_>>()));
        self.desk.press(id);
        self.stage.run();
        self.desk.settle();
    }

    fn hears(&mut self, loud: f32, ms: f64) {
        let Room { stage, desk } = self;
        stage.hears(loud, ms, || desk.settle());
    }

    fn does(&mut self, does: impl FnOnce(&mut Phone, &mut Cx<PhoneMsg>) + 'static) {
        self.desk.send(OwnerMsg::Does(Box::new(does)));
        self.desk.settle();
    }

    /// A piece of an answer comes, so many seconds long.
    fn plays(&mut self, long: f64, says: Option<&str>) {
        let voice = Voice { samples: vec![0.3; (long * f64::from(RATE)) as usize], rate: RATE, says: says.map(Rc::from) };
        self.does(move |phone, cx| phone.plays(Some(voice), cx));
    }

    fn told(&mut self) -> Vec<&'static str> {
        let mut told = Vec::new();
        self.desk.change(|own| std::mem::swap(&mut told, &mut own.told));
        told
    }

    fn sent(&mut self) -> Vec<u8> {
        let mut sent = Vec::new();
        self.desk.change(|own| std::mem::swap(&mut sent, &mut own.phone.sent));
        sent
    }

    fn state(&self) -> String {
        self.desk.words("tv-call__state").join(" ")
    }
}

/// How long a file is, in seconds.
fn lasts(file: &[u8]) -> f64 {
    let number = |at: usize| u32::from_le_bytes(file[at..at + 4].try_into().expect("four of them"));
    assert_eq!((&file[..4], &file[8..16], number(16), number(20), number(32)), (&b"RIFF"[..], &b"WAVEfmt "[..], 16, 0x1_0001, 0x10_0002));
    assert_eq!((number(4) as usize, number(40) as usize), (file.len() - 8, file.len() - 44));
    f64::from(number(40)) / f64::from(number(28))
}

#[test]
fn what_was_said_goes_out_whole_once_the_person_is_silent() {
    let mut room = Room::open();
    assert!(room.told().is_empty());
    room.hears(SPEECH, 1_500.0);
    room.hears(ROOM, 700.0);
    assert!(room.told().is_empty(), "people stop between words too");
    room.hears(ROOM, 200.0);
    assert_eq!(room.told(), ["say"]);
    // With the moment before it was known that somebody speaks, and the silence after.
    let long = lasts(&room.sent());
    assert!((2.5..2.9).contains(&long), "{long}");
}

#[test]
fn a_click_and_the_room_say_nothing() {
    let mut room = Room::open();
    room.hears(SPEECH, 100.0);
    room.hears(ROOM, 5_000.0);
    assert!(room.told().is_empty());
}

#[test]
fn nobody_speaks_for_longer_than_one_question_holds() {
    let mut room = Room::open();
    room.hears(SPEECH, 61_000.0);
    assert_eq!(room.told(), ["say"]);
    let file = room.sent();
    assert!((60.0..61.0).contains(&lasts(&file)) && file.len() < 2_000_000, "{} bytes", file.len());
}

#[test]
fn a_held_key_speaks_however_quiet_it_is() {
    let mut room = Room::open();
    let hold = |on| OwnerMsg::Phone(PhoneMsg::Call(CallMsg::Hold(on)));
    room.desk.send(hold(true));
    room.hears(ROOM, 2_000.0);
    assert!(room.told().is_empty());
    room.desk.send(hold(false));
    assert_eq!(room.told(), ["say"]);
    assert!(lasts(&room.sent()) >= 2.0);

    // Let go at once it was a mistake.
    let mut room = Room::open();
    room.desk.send(hold(true));
    room.hears(ROOM, 100.0);
    room.desk.send(hold(false));
    assert_eq!(room.told(), ["ready"]);
}

#[test]
fn the_pieces_of_an_answer_are_heard_one_right_after_another() {
    let mut room = Room::open();
    room.does(|phone, cx| assert!(phone.thinks(cx)));
    for nth in 0..12 {
        room.plays(0.1, (nth == 0).then_some("Zrobiono 1284 badania."));
        room.hears(ROOM, 40.0);
    }
    room.does(|phone, _| phone.finishes());
    let audio = room.stage.audio().expect("it goes on");
    let plays = audio.plays.borrow().clone();
    assert!(plays.len() > 1, "it begins before all of it is there");
    assert!(plays[0].1 - plays[0].0 >= 0.64, "a line that stalls for a moment is not heard");
    assert!(plays.windows(2).all(|two| (two[1].0 - two[0].1).abs() < 1e-9), "{plays:?}");
    assert!((plays.iter().map(|(from, until)| until - from).sum::<f64>() - 1.2).abs() < 1e-9);
    assert!(room.told().is_empty());
    room.hears(ROOM, 2_000.0);
    assert_eq!(room.told(), ["ready"], "the last word was heard, and it listens again");
}

#[test]
fn the_word_that_is_heard_is_the_one_that_is_lit() {
    let mut room = Room::open();
    room.does(|phone, cx| {
        phone.set(vec![Said { id: "2".into(), says: "Zrobiono badania. Najwięcej w środy.".into(), ..Said::default() }]);
        phone.thinks(cx);
    });
    room.plays(1.0, Some("Zrobiono badania."));
    room.plays(1.0, Some("Najwięcej w środy."));
    room.does(|phone, _| phone.finishes());
    let lit = |room: &Room| room.desk.words("is-heard").iter().map(|own| own.trim().to_owned()).collect::<Vec<_>>();
    room.hears(ROOM, 200.0);
    assert_eq!(lit(&room), ["Zrobiono"]);
    room.hears(ROOM, 1_000.0);
    assert_eq!(lit(&room), ["Najwięcej"]);
}

#[test]
fn somebody_who_speaks_over_the_answer_is_heard_from_his_first_word() {
    let mut room = Room::open();
    room.does(|phone, cx| assert!(phone.thinks(cx)));
    room.plays(5.0, Some("Długa odpowiedź."));
    room.hears(ROOM, 1_000.0);
    // The loudspeaker comes back through the microphone, and that is nobody.
    room.hears(0.15, 1_000.0);
    assert!(room.told().is_empty());
    room.hears(0.4, 300.0);
    assert_eq!(room.told(), ["stop"]);
    let audio = room.stage.audio().expect("it goes on");
    let now = crate::place::Audio::now(&*audio);
    assert!(audio.plays.borrow().iter().all(|(_, until)| *until <= now), "it is silent at once");
    room.hears(0.4, 700.0);
    room.hears(ROOM, 900.0);
    assert_eq!(room.told(), ["say"]);
    assert!(lasts(&room.sent()) >= 1.8, "what he said before it fell silent is there too");
}

#[test]
fn stop_cuts_the_answer_and_it_goes_on_listening() {
    let mut room = Room::open();
    room.does(|phone, cx| assert!(phone.thinks(cx)));
    room.plays(5.0, Some("Długa odpowiedź."));
    room.hears(ROOM, 500.0);
    room.press("Wstrzymaj");
    assert_eq!(room.told(), ["stop"]);
    room.hears(SPEECH, 600.0);
    room.hears(ROOM, 900.0);
    assert_eq!(room.told(), ["say"]);
}

#[test]
fn a_muted_microphone_and_a_server_that_is_away_hear_nothing() {
    let mut room = Room::open();
    room.hears(SPEECH, 600.0);
    room.press("Wycisz mikrofon");
    assert!(!room.stage.audio().expect("it goes on").hears.get());
    room.hears(SPEECH, 2_000.0);
    room.hears(ROOM, 1_000.0);
    assert!(room.told().is_empty(), "what was begun before is gone with it");
    room.press("Włącz mikrofon");

    room.does(|phone, cx| phone.away(true, cx));
    room.hears(SPEECH, 1_000.0);
    room.hears(ROOM, 1_000.0);
    assert!(room.told().is_empty());
    room.does(|phone, cx| phone.away(false, cx));
    room.hears(SPEECH, 1_000.0);
    room.hears(ROOM, 1_000.0);
    assert_eq!(room.told(), ["say"]);
}

#[test]
fn without_a_microphone_it_says_why_and_can_be_tried_again() {
    let mut room = Room::new();
    for (deaf, says) in [(Deaf::Refused, "phone.refused"), (Deaf::Missing, "phone.missing"), (Deaf::Taken, "phone.taken")] {
        room.stage.deaf.set(Some(deaf));
        room.press(BEGIN);
        let told = room.desk.news.last().expect("it says something").to_string();
        assert_eq!(told, Locale::new("pl").knows(&WORDS).t(says));
        assert!(room.stage.audio().is_none(), "nothing is kept open");
    }
    room.stage.deaf.set(None);
    room.press(BEGIN);
    room.hears(ROOM, 100.0);
    assert!(room.state().contains("łucham"), "{}", room.state());
}

#[test]
fn a_sound_that_cannot_be_read_is_told_once() {
    let mut room = Room::open();
    let before = room.desk.news.len();
    for _ in 0..3 {
        room.does(|phone, cx| phone.plays(None, cx));
    }
    assert_eq!(room.desk.news.len(), before + 1);
}
