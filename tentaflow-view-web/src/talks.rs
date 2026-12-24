// =============================================================================
// File: tentaflow-view-web/src/talks.rs
// Purpose: Conversations of the catalogue. There is no model here: the answers
//          are written in this file and played letter by letter.
// =============================================================================

use tentaflow_view::agents::{asked, eyes, Ask, Goes, Mood, Run, Runs, RunsMsg};
use tentaflow_view::compose::{Compose, ComposeMsg};
use tentaflow_view::data::{Taken, Tone, Value, Wants};
use tentaflow_view::files::{FilesMsg, Went};
use tentaflow_view::node::{boxed, text, Place};
use tentaflow_view::parts;
use tentaflow_view::talk::{docked, End, Offer, Source, Talk, TalkMsg};
use tentaflow_view::voice::{Hears, VoiceMsg};
use tentaflow_view::{Control, Cx, Locale, Nested, Node, Say, Str, Told};

const TICK_MS: u32 = 40;
/// Letters of one step of writing.
const LETTERS: usize = 6;

const ANSWER: &str = "W grudniu zrobiono **1 284 badania TK**, o 6% więcej niż w listopadzie. Najwięcej było w środy.\n\n| Pracownia | Badania | Zmiana |\n|---|---:|---:|\n| TK 2 | 611 | +9% |\n| TK 1 | 498 | +4% |\n| TK 3 | 175 | −2% |\n\nPracownia TK 3 stała przez dwa dni z powodu przeglądu:\n\n- **9 grudnia** od 7:00 do 15:00\n- **10 grudnia** od 7:00 do 11:30\n\nLiczyłem to tym zapytaniem:\n\n```sql\nSELECT pracownia, count(*) AS badania\nFROM onkologia.badania\nWHERE rodzaj = 'TK' AND data >= DATE '2026-12-01'\nGROUP BY pracownia\nORDER BY badania DESC -- od największej\n```";

/// What is played after a question: steps, then the text.
const PLAYED: [(&[&str], &str); 3] = [
    (&["Szukam w opisie tabel", "Pytam tabelę badania", "Sprawdzam wynik"], "Najdłużej na opis czekały badania z **pracowni TK 2**, średnio *3 godziny 12 minut*. Wpłynęły na to dwa dni:\n\n1. **17 grudnia**, kiedy dyżurowała jedna osoba,\n2. **19 grudnia**, po awarii sieci między 10:00 a 12:40.\n\nBez tych dni średnia wynosi `2 h 05 min`, czyli tyle co w pozostałych pracowniach. Więcej o normach opisuje [strona ministerstwa](https://www.gov.pl/web/zdrowie)."),
    (&["Czytam załączone pliki", "Porównuję z tabelą aparaty"], "Przejrzałem to i oto, co się nie zgadza:\n\n- [x] numery seryjne wszystkich aparatów\n- [x] daty przeglądów\n- [ ] **data gwarancji** aparatu *Siemens Somatom*: w pliku jest rok 2027, w tabeli 2026\n\n> Bez poprawki system przypomni o przeglądzie rok za wcześnie."),
    (&["Układam odpowiedź"], "### Krótko\n\nTak, da się to zrobić. Wystarczy zadanie, które co noc liczy raport i wysyła go o 7:00:\n\n```python\n# runs every night at 5:00\ndef report(day):\n    rows = table(\"onkologia.badania\").on(day)\n    return {\"rows\": len(rows), \"late\": sum(r.late for r in rows)}\n```\n\nChcesz, żebym je utworzył?"),
];

#[derive(Clone, Debug)]
pub enum TalksMsg {
    Talk(TalkMsg),
    Dock(TalkMsg),
    Asked(TalkMsg),
    Empty(TalkMsg),
    Line(ComposeMsg),
    Runs(RunsMsg),
    Leave(usize),
    Tick,
}

/// An answer that is being played.
struct Play {
    which: usize,
    answer: u64,
    ticks: usize,
    at: usize,
    steps: &'static [&'static str],
    text: &'static str,
}

pub struct Talks {
    locale: Locale,
    /// The conversation, the one beside the work, and the empty one.
    talks: [Nested<Talk>; 3],
    asked: Nested<Talk>,
    line: Nested<Compose>,
    runs: Nested<Runs>,
    leave: Option<Ask>,
    plays: Vec<Play>,
    turns: usize,
    ticking: bool,
    ticks: usize,
    listens: usize,
    sent: Vec<(u64, f64, u32)>,
}

fn sample(name: &str, size: f64) -> Taken {
    Taken { ticket: u32::MAX, name: name.into(), path: "".into(), size, kind: "".into(), picture: None, is_folder: false }
}

fn wants() -> Wants {
    Wants::ends(&["pdf", "csv", "xlsx", "txt", "docx", "png", "jpg", "jpeg", "webp"]).most(25e6)
}

impl Talks {
    pub fn new(locale: Locale, now: i64) -> Talks {
        let ago = |minutes: i64| Some(now - minutes * 60_000);
        let main = Talk::new("Anna Kowalska", "Asystent danych", locale.clone())
            .compose(|compose| compose.files(wants()).spoken())
            .said(true, ago(26 * 60), "Czy dane z PACS są już kompletne?", |own| own)
            .said(false, ago(26 * 60), "Tak. Ostatnia synchronizacja skończyła się o 5:12 i nie zgłosiła błędów.", |own| own.fact("Bielik 11B").fact("1,2 s"))
            .said(true, ago(6), "Ile badań TK zrobiliśmy w grudniu? Porównaj z listą, którą załączam.", |own| own.file(sample("lista-aparatow.xlsx", 48_200.0)))
            .said(false, ago(6), ANSWER, |own| own.step("Szukam w opisie tabel").step("Pytam tabelę onkologia.badania").step("Porównuję z plikiem lista-aparatow.xlsx").fact("Bielik 11B").fact("4,2 s").from("t1", "onkologia.badania").from("t2", "Przeglądy aparatów 2026.pdf"))
            .said(true, ago(1), "A która pracownia najdłużej czekała na opis?", |own| own)
            .writes(ago(1));
        let answer = main.writing().unwrap_or(0);
        let dock = Talk::new("Ty", "Asystent", locale.clone())
            .compose(|compose| compose.files(wants()))
            .said(false, ago(12), "W czym pomóc?", |own| own)
            .said(true, ago(11), "Pokaż tabele z dawkami", |own| own)
            .said(false, ago(11), "Są dwie: **dawki** i **dawki_roczne**. Pierwsza ma jeden wiersz na badanie, druga sumę na pacjenta.", |own| own.from("d1", "Opis tabeli dawki"));
        let ask = Ask { id: "q1".into(), who: "Asystent danych".into(), what: "Który okres policzyć?".into(), choices: vec!["Grudzień 2026".into(), "Cały rok 2026".into()], leave: None };
        let asked = Talk::new("Ty", "Asystent danych", locale.clone()).compose(|compose| compose.hint(locale.t("agent.own"))).said(true, ago(1), "Policz średnią dawkę", |own| own).asks(ask);
        let offer = |glyph, about: &str, says: &str| Offer { glyph, about: about.into(), says: says.into() };
        let empty = Talk::new("Anna Kowalska", "Asystent danych", locale.clone()).compose(|compose| compose.files(wants()).spoken()).offers(vec![
            offer("bar-chart", "Zapytaj o dane", "Ile badań TK zrobiliśmy w grudniu?"),
            offer("file-text", "Dokumenty", "Streść procedurę przyjęcia pacjenta"),
            offer("calendar", "Plan dnia", "Kto dziś dyżuruje w pracowni TK?"),
            offer("workflow", "Automatyzacja", "Wysyłaj mi raport co rano o 7:00"),
        ]);
        let run = |id: &str, above: Option<&str>, who: &str, goes, doing: &str, since: i64, until: Option<i64>, tokens| Run { id: id.into(), above: above.map(Str::from), who: who.into(), goes, doing: doing.into(), since: now - since * 1000, until: until.map(|until| now - until * 1000), tokens };
        let runs = Runs::new(locale.clone())
            .open()
            .with(run("r1", None, "Asystent danych", Goes::Works, "układa odpowiedź", 74, None, 2052))
            .with(run("r2", Some("r1"), "Szukanie w dokumentach", Goes::Done, "", 70, Some(41), 1008))
            .with(run("r3", Some("r1"), "Liczenie dawek", Goes::Works, "pyta tabelę onkologia.dawki", 38, None, 440))
            .with(run("r4", Some("r3"), "Sprawdzanie jednostek", Goes::Failed, "", 30, Some(28), 96));
        let leave = Ask { id: "p1".into(), who: "Asystent danych".into(), what: "Chcę usunąć 14 wierszy z tabeli próbnej".into(), choices: Vec::new(), leave: Some("DELETE FROM proby.dawki WHERE data < '2026-01-01'".into()) };
        Talks {
            talks: [Nested::new("main", main), Nested::new("dock", dock), Nested::new("empty", empty)],
            asked: Nested::new("asked", asked),
            line: Nested::new("line", Compose::new(locale.clone()).hint("Napisz próbne pytanie").line()),
            runs: Nested::new("runs", runs),
            leave: Some(leave),
            plays: vec![Play { which: 0, answer, ticks: 0, at: 0, steps: PLAYED[0].0, text: PLAYED[0].1 }],
            turns: 1,
            ticking: false,
            ticks: 0,
            listens: 0,
            sent: Vec::new(),
            locale,
        }
    }

    fn wrap(which: usize) -> fn(TalkMsg) -> TalksMsg {
        [TalksMsg::Talk, TalksMsg::Dock, TalksMsg::Empty][which]
    }

    fn talk(&mut self, which: usize, message: TalkMsg, cx: &mut Cx<TalksMsg>) {
        let told = self.talks[which].update(message, cx, Talks::wrap(which));
        self.told(which, told, cx);
    }

    fn told(&mut self, which: usize, told: Vec<Told>, cx: &mut Cx<TalksMsg>) {
        for (name, data) in told {
            let number = |field: &str| data.iter().find(|(own, _)| &**own == field).and_then(|(_, value)| value.number()).unwrap_or(0.0);
            match name {
                "say" | "again" => {
                    let has_files = data.iter().any(|(own, value)| &**own == "files" && matches!(value, Value::Many(files) if !files.is_empty()));
                    let (steps, text) = PLAYED[if has_files { 1 } else { self.turns % PLAYED.len() }];
                    self.turns += 1;
                    self.plays.push(Play { which, answer: number("answer") as u64, ticks: 0, at: 0, steps, text });
                }
                "stop" => self.plays.retain(|play| play.which != which),
                "speak" => self.listens = 1,
                "hush" => self.listens = 0,
                "file" => self.sent.push((number("id") as u64, number("size"), 0)),
                "file-stop" => self.sent.retain(|(id, ..)| *id != number("id") as u64),
                "open" => cx.say(Say::new(Tone::Info, "Tu otworzy się źródło")),
                _ => {}
            }
        }
    }

    fn play_on(&mut self, cx: &mut Cx<TalksMsg>) {
        self.ticks += 1;
        for at in (0..self.plays.len()).rev() {
            let play = &mut self.plays[at];
            play.ticks += 1;
            let step = 24;
            let begins = play.steps.len() * step;
            let (which, answer) = (play.which, play.answer);
            let mut messages = Vec::new();
            if play.ticks % step == 4 && play.ticks < begins {
                messages.push(TalkMsg::Doing(answer, play.steps[play.ticks / step].into()));
            }
            if play.ticks > begins {
                let left = &play.text[play.at..];
                let more: String = left.chars().take(LETTERS).collect();
                play.at += more.len();
                if more.is_empty() {
                    messages.push(TalkMsg::Facts(answer, vec!["Bielik 11B".into(), format!("{} s", self.locale.number(f64::from(play.ticks as u32 * TICK_MS) / 1000.0, 1)).into()]));
                    if play.steps.len() > 1 {
                        messages.push(TalkMsg::From(answer, vec![Source { id: "s1".into(), label: "onkologia.badania".into() }]));
                    }
                    messages.push(TalkMsg::Over(answer, End::Done));
                    self.plays.remove(at);
                } else {
                    messages.push(TalkMsg::More(answer, more));
                }
            }
            for message in messages {
                self.talk(which, message, cx);
            }
        }
        for at in (0..self.sent.len()).rev() {
            let (id, size, ticks) = &mut self.sent[at];
            *ticks += 1;
            let (id, share) = (*id, f64::from(*ticks) / 34.0);
            let went = if share < 1.0 { Went::Sent(*size * share) } else { Went::Done("".into()) };
            if share >= 1.0 {
                self.sent.remove(at);
            }
            self.talk(0, TalkMsg::Compose(ComposeMsg::Files(FilesMsg::Went(id, went))), cx);
        }
        if self.listens > 0 {
            self.listens += 1;
            let at = self.listens;
            let level = ((at as f64 * 0.7).sin().abs() * (at as f64 * 0.23).cos().abs()) as f32;
            let mut hear = |message| self.talk(0, TalkMsg::Compose(message), cx);
            hear(ComposeMsg::Voice(VoiceMsg::Heard { level, ms: f64::from(at as u32 * TICK_MS) }));
            match at % 90 {
                12 => hear(ComposeMsg::Voice(VoiceMsg::Now(Hears::Listening))),
                76 => hear(ComposeMsg::Voice(VoiceMsg::Now(Hears::Recognizing))),
                0 => {
                    hear(ComposeMsg::Voice(VoiceMsg::Now(Hears::Listening)));
                    hear(ComposeMsg::Said(["Pokaż badania z wczoraj.", "Tylko te, które czekają na opis."][at / 90 % 2].into()));
                }
                _ => {}
            }
        }
    }

    fn tick_on(&mut self, cx: &mut Cx<TalksMsg>) {
        if !self.ticking && (!self.plays.is_empty() || !self.sent.is_empty() || self.listens > 0) {
            self.ticking = true;
            cx.after(TICK_MS, TalksMsg::Tick);
        }
    }

    pub fn moods(&self) -> Node<TalksMsg> {
        let one = |mood, says: &str| boxed("tv-line").child(eyes(mood)).child(text("tv-window__says", says));
        parts::line([one(Mood::Idle, "czeka"), one(Mood::Listens, "słucha"), one(Mood::Thinks, "myśli"), one(Mood::Speaks, "mówi")]).place(Place::Var("gap", "22px".into()))
    }
}

impl Control for Talks {
    type Msg = TalksMsg;

    fn view(&self) -> Node<TalksMsg> {
        let high = |pixels: f64, node: Node<TalksMsg>| boxed("").place(Place::H(pixels)).child(node);
        parts::stack([
            text("tv-hint", "To podgląd: odpowiedzi, wysyłanie plików i głos są odegrane. Napisz coś, wklej zdjęcie, upuść plik albo zatrzymaj odpowiedź."),
            parts::split(
                false,
                parts::card("Rozmowa".into(), None).child(high(700.0, self.talks[0].view(TalksMsg::Talk))),
                parts::stack([
                    parts::card("Rozmowa obok pracy".into(), None).child(high(430.0, docked(&self.locale, "Asystent danych".into(), eyes(Mood::Idle), Some(parts::state(Tone::Good, "gotowy".into())), TalksMsg::Leave(9), self.talks[1].view(TalksMsg::Dock)))),
                    parts::card("Twarz agenta w małym rozmiarze".into(), None).child(self.moods()),
                    parts::card("Krótka próba".into(), None).child(self.line.view(TalksMsg::Line)),
                ]),
            ),
            parts::split(
                true,
                parts::stack([
                    parts::card("Praca agentów".into(), None).child(self.runs.view(TalksMsg::Runs)),
                    parts::card("Agent prosi o zgodę".into(), None).child(match &self.leave {
                        Some(ask) => asked(&self.locale, ask, TalksMsg::Leave, None),
                        None => parts::state(Tone::Good, "Odpowiedziano".into()),
                    }),
                ]),
                parts::card("Agent pyta w rozmowie".into(), None).child(high(400.0, self.asked.view(TalksMsg::Asked))),
            ),
            parts::card("Pusta rozmowa z podpowiedziami".into(), None).child(high(430.0, self.talks[2].view(TalksMsg::Empty))),
        ])
    }

    fn update(&mut self, message: TalksMsg, cx: &mut Cx<TalksMsg>) {
        match message {
            TalksMsg::Talk(message) => self.talk(0, message, cx),
            TalksMsg::Dock(message) => self.talk(1, message, cx),
            TalksMsg::Empty(message) => self.talk(2, message, cx),
            TalksMsg::Asked(message) => {
                for (name, data) in self.asked.update(message, cx, TalksMsg::Asked) {
                    if name == "answer" {
                        let says = data.iter().find(|(own, _)| &**own == "text").and_then(|(_, value)| value.text().map(str::to_owned)).unwrap_or_default();
                        cx.say(Say::new(Tone::Info, format!("Odpowiedź: {says}")));
                    }
                }
            }
            TalksMsg::Line(message) => {
                for (name, data) in self.line.update(message, cx, TalksMsg::Line) {
                    if name == "say" {
                        let says = data[0].1.text().unwrap_or("").to_owned();
                        cx.say(Say::new(Tone::Info, format!("Wysłano: {says}")));
                    }
                }
            }
            TalksMsg::Runs(message) => {
                for (name, _) in self.runs.update(message, cx, TalksMsg::Runs) {
                    cx.say(Say::new(Tone::Info, if name == "cancel" { "Tu przebieg zostanie przerwany" } else { "Tu otworzy się przebieg" }));
                }
            }
            TalksMsg::Leave(at) => {
                if at < 9 {
                    self.leave = None;
                }
            }
            TalksMsg::Tick => {
                self.ticking = false;
                self.play_on(cx);
                cx.draw = true;
            }
        }
        self.tick_on(cx);
    }
}
