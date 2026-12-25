// =============================================================================
// File: tentaflow-view/src/tests_call.rs
// Purpose: A conversation by voice: the word that is spoken is lit, an answer that
//          was interrupted stays quiet, and the face and the wave paint only what
//          can be seen.
// =============================================================================

use std::rc::Rc;

use crate::agents::Mood;
use crate::call::{Call, CallMsg, Mic, Said};
use crate::face::{expression, Cue, Face, Portrait, Sound, LEAVES_MS};
use crate::node::{Event, Node, On, Phase, Place};
use crate::paper::Desk;
use crate::run::Control;
use crate::scene::{Pen, Scene, Shown, Sight};
use crate::Locale;

const ANSWER: &str = "Zrobiono **1284 badania**. Najwięcej było w środy.";
const FIRST: &str = "Zrobiono **1284 badania**.";
const SECOND: &str = "Najwięcej było w środy.";
const WHOLE: Sight = Sight { wide: 900.0, high: 620.0 };

fn said(id: &str, mine: bool, says: &str, waits: bool) -> Said {
    Said { id: id.into(), mine, says: says.into(), at: None, waits }
}

fn desk(wide: f64) -> Desk<Call> {
    let mut desk = Desk::new(Call::new(Locale::default(), "Asystent", 7));
    desk.send(CallMsg::Wide(wide, 620.0));
    desk
}

/// An answer of two sentences, the first of which is spoken now.
fn speaks(wide: f64) -> Desk<Call> {
    let mut desk = desk(wide);
    desk.send(CallMsg::Mic);
    desk.send(CallMsg::Set(vec![said("1", true, "Ile badań?", false), said("2", false, ANSWER, false)]));
    desk.send(CallMsg::Now(Mood::Speaks, None));
    desk.send(CallMsg::Speaks { id: "2".into(), says: FIRST.into(), after_ms: 0, lasts_ms: Some(1500) });
    desk.send(CallMsg::Speaks { id: "2".into(), says: SECOND.into(), after_ms: 1600, lasts_ms: Some(1500) });
    desk
}

fn button(desk: &mut Desk<Call>, says: &str) {
    let all = desk.paper.having("tv-call__button");
    let id = *all.iter().find(|id| desk.paper.attr(**id, "aria-label") == says).unwrap_or_else(|| panic!("no button {says}"));
    assert!(!desk.paper.has_attr(id, "disabled"), "{says} is off");
    desk.press(id);
}

fn is_off(desk: &Desk<Call>, says: &str) -> bool {
    let all = desk.paper.having("tv-call__button");
    all.iter().any(|id| desk.paper.attr(*id, "aria-label") == says && desk.paper.has_attr(*id, "disabled"))
}

fn lit(desk: &Desk<Call>) -> Vec<String> {
    desk.words("is-heard").into_iter().map(|own| own.trim().to_owned()).collect()
}

/// Counts lines, and looks that each is somewhere.
#[derive(Default)]
struct Counts {
    lines: usize,
    /// The highest and the lowest of them.
    from: f32,
    to: f32,
    left: f32,
    right: f32,
    colour: [u8; 3],
    strength: f64,
}

impl Pen for Counts {
    fn lines(&mut self, rgb: [u8; 3], alpha: f64, wide: f64, all: &[[f32; 4]]) {
        assert!((0.0..=1.0).contains(&alpha) && wide > 0.0 && wide < 20.0, "{alpha} {wide}");
        for own in all {
            assert!(own.iter().all(|at| at.is_finite() && at.abs() < 20_000.0), "{own:?}");
            (self.from, self.to) = (self.from.min(own[1].min(own[3])), self.to.max(own[1].max(own[3])));
            (self.left, self.right) = (self.left.min(own[0]), self.right.max(own[0]));
        }
        if !all.is_empty() {
            (self.colour, self.strength) = (rgb, self.strength.max(alpha));
        }
        self.lines += all.len();
    }
}

fn paints(scene: &dyn Scene, from: f64, seconds: f64, calm: bool, sight: Sight) -> Counts {
    let mut last = Counts::default();
    for frame in 0..=(seconds * 60.0) as usize {
        last = Counts { from: f32::MAX, to: f32::MIN, left: f32::MAX, right: f32::MIN, ..Counts::default() };
        scene.paint(from + frame as f64 / 60.0, calm, sight, &mut last);
    }
    last
}

fn scenes<M>(node: &Node<M>, all: &mut Vec<Shown>) {
    all.extend(node.places.iter().filter_map(|own| if let Place::Scene(own) = own { Some(own.clone()) } else { None }));
    node.children.iter().for_each(|own| scenes(own, all));
}

fn portrait() -> Rc<Portrait> {
    Portrait::read(include_bytes!("../data/portrait.mesh")).expect("the portrait is whole")
}

// ---- the conversation ---------------------------------------------------------

#[test]
fn before_the_microphone_there_is_only_a_way_in_and_out() {
    let mut desk = desk(1200.0);
    assert!(desk.words("tv-call__state")[0].contains("Naciśnij mikrofon"));
    assert!(is_off(&desk, "Wycisz głośnik") && is_off(&desk, "Przerwij odpowiedź"));
    assert_eq!(desk.paper.having("tv-call__none").len(), 1);
    button(&mut desk, "Włącz mikrofon i zacznij");
    assert_eq!((desk.told.as_slice(), desk.control.mic()), (["begin"].as_slice(), Mic::On));
    button(&mut desk, "Wycisz mikrofon");
    button(&mut desk, "Włącz mikrofon");
    button(&mut desk, "Wycisz głośnik");
    button(&mut desk, "Włącz głośnik");
    button(&mut desk, "Zakończ rozmowę głosową");
    assert_eq!(desk.told, ["begin", "mic", "mic", "loud", "loud", "end"]);
}

#[test]
fn the_state_says_what_happens() {
    let mut desk = desk(1200.0);
    desk.send(CallMsg::Mic);
    for (mood, says) in [(Mood::Idle, "Gotowa"), (Mood::Listens, "Słucham"), (Mood::Thinks, "Myślę"), (Mood::Speaks, "Mówię")] {
        desk.send(CallMsg::Now(mood, None));
        assert_eq!(desk.words("tv-call__state")[0].trim(), says);
    }
    desk.send(CallMsg::Now(Mood::Thinks, Some("Szukam w dokumentach".into())));
    assert_eq!(desk.words("tv-call__state")[0].trim(), "Szukam w dokumentach");
    // Turned off, it does not say that it listens.
    desk.send(CallMsg::Now(Mood::Listens, None));
    desk.send(CallMsg::Mic);
    assert_eq!(desk.words("tv-call__state")[0].trim(), "Mikrofon wyciszony");
    let whole = desk.paper.having("tv-call")[0];
    assert_eq!(desk.paper.attr(whole, "data-mood"), "idle", "and does not look so");
    desk.send(CallMsg::Mic);
    assert_eq!(desk.paper.attr(whole, "data-mood"), "listens");
}

#[test]
fn the_word_that_is_spoken_is_lit() {
    let mut desk = speaks(1200.0);
    assert_eq!(lit(&desk), ["Zrobiono"]);
    // The marks around a word are not spoken and not shown.
    assert!(!desk.words("tv-call__says").join(" ").contains('*'));
    assert_eq!(desk.paper.having("is-soon").len(), 2, "the rest of the sentence");
    // The next word of the first piece, and the beginning of the second.
    let word = desk.later.iter().position(|own| matches!(own, CallMsg::Word(_))).expect("a word waits");
    let own = desk.later.remove(word);
    desk.send(own);
    assert_eq!(lit(&desk), ["1284"]);
    let piece = desk.later.iter().position(|own| matches!(own, CallMsg::Begin(_))).expect("a piece waits");
    let own = desk.later.remove(piece);
    desk.send(own);
    assert_eq!(lit(&desk), ["Najwięcej"]);
    assert_eq!(desk.paper.having("is-said").len(), 4, "the first sentence, and this word");
    // A word of the first piece that comes late moves nothing.
    let late = desk.later.iter().position(|own| matches!(own, CallMsg::Word(1))).expect("the late one");
    let own = desk.later.remove(late);
    desk.send(own);
    assert_eq!(lit(&desk), ["Najwięcej"]);
    for _ in 0..3 {
        desk.wait();
    }
    assert_eq!(lit(&desk), ["środy."]);
    desk.wait();
    desk.send(CallMsg::Quiet);
    assert!(lit(&desk).is_empty());
    assert_eq!(desk.words("is-last"), ["Zrobiono 1284 badania. Najwięcej było w środy."]);
}

#[test]
fn an_answer_that_was_interrupted_stays_quiet() {
    let mut desk = speaks(1200.0);
    button(&mut desk, "Przerwij odpowiedź");
    assert_eq!(desk.told.last(), Some(&"stop"));
    desk.wait();
    desk.wait();
    assert!(lit(&desk).is_empty());
}

#[test]
fn a_piece_of_nothing_known_is_no_trouble() {
    let mut desk = desk(1200.0);
    desk.send(CallMsg::Speaks { id: "9".into(), says: "Nie ma mnie.".into(), after_ms: 0, lasts_ms: None });
    desk.send(CallMsg::Set(vec![said("1", false, "Tak", true)]));
    desk.send(CallMsg::Speaks { id: "1".into(), says: "  ".into(), after_ms: 0, lasts_ms: Some(0) });
    // Its text is late: the words will come after those that are there.
    desk.send(CallMsg::Speaks { id: "1".into(), says: "jest dobrze".into(), after_ms: 0, lasts_ms: Some(0) });
    assert!(lit(&desk).is_empty());
    desk.send(CallMsg::Set(vec![said("1", false, "Tak jest dobrze", false)]));
    assert_eq!(lit(&desk), ["jest"]);
    // Shorter than what was spoken already.
    desk.send(CallMsg::Set(vec![said("1", false, "", false)]));
    desk.send(CallMsg::Set(Vec::new()));
    desk.wait();
    assert!(lit(&desk).is_empty());
}

#[test]
fn what_is_on_its_way_says_so() {
    let mut desk = desk(1200.0);
    desk.send(CallMsg::Mic);
    desk.send(CallMsg::Hears(true));
    assert_eq!(desk.words("tv-call__note"), ["Mówisz"]);
    desk.send(CallMsg::Set(vec![said("1", true, "", true)]));
    assert_eq!(desk.words("tv-call__note"), ["Rozpoznaję słowa"], "one of them is enough");
    desk.send(CallMsg::Hears(false));
    desk.send(CallMsg::Set(vec![said("1", true, "Ile?", false), said("2", false, "", true)]));
    assert_eq!(desk.words("tv-call__note"), ["Przygotowuję odpowiedź"]);
}

#[test]
fn only_the_last_of_a_long_conversation_are_drawn() {
    let mut desk = desk(1200.0);
    desk.send(CallMsg::Set((0..80).map(|nth| said(&nth.to_string(), nth % 2 == 0, &format!("Zdanie {nth}"), false)).collect()));
    let all = desk.words("tv-call__says");
    assert_eq!((all.len(), all[0].as_str(), all[29].as_str()), (30, "Zdanie 50", "Zdanie 79"));
}

#[test]
fn with_little_room_the_sentence_stands_over_the_buttons() {
    let mut desk = speaks(390.0);
    assert!(desk.words("tv-call__caption")[0].starts_with("Zrobiono"));
    assert!(!desk.words("tv-call__caption")[0].contains("Najwięcej"), "only what is spoken now");
    let aside = desk.paper.having("tv-call__aside")[0];
    assert!(desk.paper.has_attr(aside, "inert"));
    button(&mut desk, "Zapis rozmowy");
    assert!(!desk.paper.has_attr(aside, "inert"));
    desk.send(CallMsg::Quiet);
    desk.send(CallMsg::Now(Mood::Thinks, None));
    assert_eq!(desk.words("tv-call__caption"), ["Ile badań?"], "what was understood");
    // With room again there is no button for the words.
    desk.send(CallMsg::Wide(1200.0, 620.0));
    assert!(!desk.paper.having("tv-call__button").iter().any(|id| desk.paper.attr(*id, "aria-label") == "Zapis rozmowy"));
    assert!(!desk.paper.has_attr(aside, "inert"));
}

#[test]
fn what_comes_all_the_time_draws_nothing_anew() {
    let mut desk = speaks(1200.0);
    let stage = desk.paper.having("tv-call__stage")[0];
    for nth in 0..50 {
        let level = f64::from(nth) / 50.0;
        // `Desk` looks that nothing changed.
        desk.send(CallMsg::Sounds(Sound { level, round: 1.0 - level, wide: level, hiss: 0.0 }));
        desk.send(CallMsg::Level(f64::NAN));
        desk.event(stage, On::Move, Event { phase: Phase::Move, in_x: level * 800.0, in_y: 90.0, width: 880.0, height: 620.0, ..Event::default() });
    }
    desk.event(stage, On::Move, Event { phase: Phase::End, ..Event::default() });
}

#[test]
fn the_wave_is_as_high_as_the_voice_is_loud() {
    let mut desk = desk(1200.0);
    desk.send(CallMsg::Mic);
    desk.send(CallMsg::Now(Mood::Listens, None));
    let mut all = Vec::new();
    scenes(&desk.control.view(), &mut all);
    let [_, wave] = all.as_slice() else { panic!("a face and a wave: {all:?}") };
    let sight = Sight { wide: 330.0, high: 40.0 };
    let high = |desk: &mut Desk<Call>, level: f64, from: f64| {
        let mut last = Counts::default();
        for frame in 0..40 {
            desk.send(CallMsg::Level(level));
            last = Counts { from: f32::MAX, to: f32::MIN, left: f32::MAX, right: f32::MIN, ..Counts::default() };
            wave.0.paint(from + f64::from(frame) / 60.0, false, sight, &mut last);
        }
        assert!(last.from >= 0.0 && last.to <= 40.0, "{} {}", last.from, last.to);
        assert_eq!(last.lines, 41);
        assert!(last.left >= 0.0 && last.right <= 330.0);
        last.to - last.from
    };
    let (quiet, middle, loud) = (high(&mut desk, 0.0, 1.0), high(&mut desk, 0.2, 2.0), high(&mut desk, 1.0, 3.0));
    assert!(quiet < 2.0 && middle > quiet + 8.0 && loud > middle + 5.0, "{quiet} {middle} {loud}");
    // Who turned the microphone off is not heard.
    button(&mut desk, "Wycisz mikrofon");
    let muted = high(&mut desk, 1.0, 5.0);
    assert!(muted < 6.0, "{muted}");
    for wide in 1..330 {
        let narrow = paints(&*wave.0, 9.0, 0.0, false, Sight { wide: f64::from(wide) + 0.5, high: 40.0 });
        assert!(wide < 5 || narrow.left >= 2.0 && narrow.right <= wide as f32 - 1.0, "{wide}: {} {}", narrow.left, narrow.right);
    }
    paints(&*wave.0, 10.0, 0.1, true, Sight { wide: 0.0, high: 0.0 });
}

// ---- the face --------------------------------------------------------------------

#[test]
fn a_face_paints_what_can_be_seen_whatever_happens_to_it() {
    for own in [None, Some(portrait())] {
        let face = Face::new(3);
        let is_portrait = own.is_some();
        face.becomes(own);
        let calm = paints(&*face, 0.0, 0.1, true, WHOLE);
        assert!(calm.lines > 500, "{}", calm.lines);
        let mut at = 1.0;
        for mood in [Mood::Idle, Mood::Listens, Mood::Thinks, Mood::Speaks] {
            face.feels(mood);
            face.sounds(Sound { level: f64::NAN, round: 2.0, wide: -1.0, hiss: f64::INFINITY });
            face.hears(0.9);
            face.looks_at(Some((0.7, -0.4)));
            assert!(paints(&*face, at, 2.0, false, WHOLE).lines > 500);
            at += 3.0;
        }
        face.takes_part("zatańcz", false, 0.0);
        assert!(paints(&*face, at, 10.0, false, WHOLE).lines > 500, "{is_portrait}");
        face.shakes();
        for sight in [Sight { wide: 390.0, high: 700.0 }, Sight { wide: 120.0, high: 120.0 }, Sight { wide: 0.0, high: 0.0 }] {
            paints(&*face, at + 11.0, 0.5, false, sight);
        }
    }
}

#[test]
fn a_mood_has_its_colour() {
    let face = Face::new(3);
    let mut seen = Vec::new();
    for (nth, mood) in [Mood::Idle, Mood::Listens, Mood::Thinks, Mood::Speaks].into_iter().enumerate() {
        face.feels(mood);
        seen.push(paints(&*face, nth as f64 * 5.0, 4.0, false, WHOLE).colour);
    }
    let [_, [_, green, _], [red, _, blue], [_, middle, violet]] = seen.as_slice() else { unreachable!() };
    assert!(*green > seen[1][0] && *red > *blue && *violet > *middle, "{seen:?}");
}

#[test]
fn a_face_that_left_is_not_there_until_it_comes_back() {
    let face = Face::new(3);
    assert!(paints(&*face, 0.0, 0.5, false, WHOLE).strength > 0.1);
    face.leaves();
    let gone = paints(&*face, 1.0, f64::from(LEAVES_MS) / 1000.0 + 0.2, false, WHOLE);
    assert!(gone.lines == 0 || gone.strength < 0.02, "{} {}", gone.lines, gone.strength);
    face.comes_back();
    assert!(paints(&*face, 4.0, 0.5, false, WHOLE).strength > 0.1);
}

/// Lines over the screen that comes out of the eye, which is this much of the whole.
struct Crosses(f32, usize);

impl Pen for Crosses {
    fn lines(&mut self, _: [u8; 3], _: f64, _: f64, all: &[[f32; 4]]) {
        let (wide, high) = (WHOLE.wide as f32, WHOLE.high as f32);
        let is_over = |x: f32, y: f32| (x - wide / 2.0).abs() < wide * self.0 / 2.0 && (y - high / 2.0).abs() < high * self.0 / 2.0;
        let crosses = |own: &&[f32; 4]| (0..=200).map(|at| at as f32 / 200.0).any(|at| is_over(own[0] + (own[2] - own[0]) * at, own[1] + (own[3] - own[1]) * at));
        self.1 += all.iter().filter(crosses).count();
    }
}

#[test]
fn no_eyelid_shuts_over_the_screen_behind() {
    for seed in 0..40u32 {
        let face = Face::new(seed.into());
        // It would blink somewhere on the way in, or has just begun to.
        let begins = 2.0 + f64::from(seed) * 0.1;
        paints(&*face, 0.0, begins, false, WHOLE);
        face.leaves();
        for frame in 1..96 {
            let gone = f64::from(frame) / 96.0;
            let way = if gone < 0.5 { 4.0 * gone.powi(3) } else { 1.0 - (-2.0 * gone + 2.0).powi(3) / 2.0 };
            let mut pen = Crosses((0.0223 + 0.9777 * way) as f32 * 0.9, 0);
            face.paint(begins + f64::from(frame) / 60.0, false, WHOLE, &mut pen);
            assert!(gone < 0.15 || pen.1 == 0, "{seed}: {} lines over the screen after {gone:.2}", pen.1);
        }
    }
}

#[test]
fn a_file_that_is_broken_is_no_portrait() {
    let whole = include_bytes!("../data/portrait.mesh");
    assert!(Portrait::read(&[]).is_none());
    for part in [1, 9, 100, whole.len() / 3, whole.len() - 1] {
        assert!(Portrait::read(&whole[..part]).is_none(), "{part}");
    }
    // Any byte may be wrong: it is read or refused, never a fall.
    let mut own = whole.to_vec();
    for at in (0..own.len()).step_by(1501) {
        let had = own[at];
        own[at] = 0xff;
        if let Some(portrait) = Portrait::read(&own) {
            if at < 60_000 {
                let face = Face::new(1);
                face.becomes(Some(portrait));
                let mut any = Loose;
                face.paint(0.0, false, WHOLE, &mut any);
            }
        }
        own[at] = had;
    }
}

struct Loose;

impl Pen for Loose {
    fn lines(&mut self, _: [u8; 3], _: f64, _: f64, _: &[[f32; 4]]) {}
}

#[test]
fn words_move_a_portrait() {
    let asked = |says| expression(says, false);
    assert_eq!(asked("Zatańcz, skoro już kończymy."), Some(Cue::Dance));
    assert_eq!(asked("Nie tańcz! Uśmiechnij się."), Some(Cue::Smile));
    assert_eq!(asked("Opowiedz o tańcu w Hiszpanii"), None);
    assert_eq!(asked("Wystarczy, przestań"), Some(Cue::Stop));
    let own = |says| expression(says, true);
    assert_eq!(own("Ha, ha! Dobre."), Some(Cue::Laugh));
    assert_eq!(own("Hahaha"), Some(Cue::Laugh));
    assert_eq!(own("Hala, hangar i hamak"), None);
    assert_eq!(own("Dziękuję! Wysłałam."), Some(Cue::Smile));
    assert_eq!(own("Zatańcz"), None, "its own words are no order");
    assert_eq!(own("Żółć ęą h"), None);
}
