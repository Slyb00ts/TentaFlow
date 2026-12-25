// =============================================================================
// File: tentaflow-console/examples/pace.rs
// Purpose: How long the program works on what comes all the time: a piece of an
//          answer, a letter somebody writes, a conversation that is opened. The
//          server is played and the screen keeps nothing, so this is the time of
//          the program alone, by its parts.
// Usage:   cargo run --release -p tentaflow-console --features play --example pace [pieces]
// =============================================================================

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::future::Future;
use std::hint::black_box;
use std::pin::Pin;
use std::rc::Rc;
use std::task::{Context, Waker};
use std::time::Instant;

use serde_json::{json, Value};
use tentaflow_console::chat::kept::key_of;
use tentaflow_console::chat::{Chat, ChatMsg};
use tentaflow_console::place::Place as _;
use tentaflow_console::play::{Back, Stage};
use tentaflow_console::screen::Screen;
use tentaflow_console::words::WORDS;
use tentaflow_console::Server;
use tentaflow_protocol::message_body::{AuthMeResponse, ChatStreamChunk};
use tentaflow_view::compose::ComposeMsg;
use tentaflow_view::talk::TalkMsg;
use tentaflow_view::{Control, Cx, Effect, Kind, Live, Locale, On, Place, Surface};

struct Counts;

thread_local! {
    static MADE: Cell<(u64, u64)> = const { Cell::new((0, 0)) };
}

unsafe impl GlobalAlloc for Counts {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        MADE.with(|made| made.set((made.get().0 + 1, made.get().1 + layout.size() as u64)));
        unsafe { System.alloc(layout) }
    }
    unsafe fn dealloc(&self, at: *mut u8, layout: Layout) {
        unsafe { System.dealloc(at, layout) }
    }
}

#[global_allocator]
static COUNTS: Counts = Counts;

/// What the browser would have to do.
#[derive(Default)]
struct Told {
    changes: u64,
}

impl Surface for Told {
    fn create(&mut self, _: u32, _: Kind) {
        self.changes += 1;
    }
    fn text(&mut self, _: u32, text: &str) {
        self.changes += 1;
        black_box(text);
    }
    fn class(&mut self, _: u32, _: &str) {
        self.changes += 1;
    }
    fn attr(&mut self, _: u32, _: &'static str, _: Option<&str>) {
        self.changes += 1;
    }
    fn place(&mut self, _: u32, _: &Place) {
        self.changes += 1;
    }
    fn unplace(&mut self, _: u32, _: &'static str) {
        self.changes += 1;
    }
    fn listen(&mut self, _: u32, _: On) {
        self.changes += 1;
    }
    fn insert(&mut self, _: Option<u32>, _: u32, _: Option<u32>) {
        self.changes += 1;
    }
    fn remove(&mut self, _: u32, _: u16) {
        self.changes += 1;
    }
    fn free(&mut self, _: u32) {}
}

/// The time of one thing after another.
#[derive(Default)]
struct Clock {
    name: &'static str,
    ns: Vec<u64>,
}

impl Clock {
    fn new(name: &'static str) -> Clock {
        Clock { name, ns: Vec::new() }
    }

    fn time<T>(&mut self, does: impl FnOnce() -> T) -> T {
        let from = Instant::now();
        let out = does();
        self.ns.push(from.elapsed().as_nanos() as u64);
        out
    }

    /// The middle and the slowest hundredth, of the first and of the last tenth.
    fn says(&self) -> String {
        let part = |own: &[u64]| {
            let mut own = own.to_vec();
            own.sort_unstable();
            (own[own.len() / 2] as f64 / 1e3, own[own.len() * 99 / 100] as f64 / 1e3)
        };
        let tenth = (self.ns.len() / 10).max(1);
        let (first, last) = (part(&self.ns[..tenth]), part(&self.ns[self.ns.len() - tenth..]));
        format!("{:<8} begin {:>8.1} us ({:>8.1})   end {:>8.1} us ({:>8.1})", self.name, first.0, first.1, last.0, last.1)
    }
}

type Work = Pin<Box<dyn Future<Output = ()>>>;

struct Seat {
    stage: Rc<Stage>,
    chat: Chat,
    live: Live<ChatMsg>,
    told: Told,
    works: Vec<Work>,
    said: Rc<RefCell<VecDeque<ChatMsg>>>,
    asked: Option<Back>,
    update: Clock,
    view: Clock,
    show: Clock,
}

impl Seat {
    fn new(kept: &Value) -> Seat {
        let me = AuthMeResponse { user_id: [7; 16], username: "anna".into(), role: "user".into(), must_change_password: false, org_id: Some("org".into()), org_permissions: Vec::new(), ready_role: None, display_name: String::new() };
        let stage = Stage::new();
        stage.keep(&key_of(&me), &kept.to_string());
        let chat = Chat::new(Server::new(stage.clone()), &me, Locale::new("pl").knows(&WORDS));
        let mut seat = Seat { stage, chat, live: Live::default(), told: Told::default(), works: Vec::new(), said: Rc::default(), asked: None, update: Clock::new("update"), view: Clock::new("view"), show: Clock::new("show") };
        seat.stage.run();
        seat.does(|chat, cx| chat.begin(cx));
        seat.goes();
        seat
    }

    fn does(&mut self, does: impl FnOnce(&mut Chat, &mut Cx<ChatMsg>)) {
        let mut cx = Cx::default();
        self.update.time(|| does(&mut self.chat, &mut cx));
        if cx.draw {
            let tree = self.view.time(|| self.chat.view());
            self.show.time(|| self.live.show(tree, &mut self.told));
        }
        for effect in cx.effects {
            if let Effect::Work(work) = effect {
                let said = self.said.clone();
                self.works.push(Box::pin(work.begin(move |message| said.borrow_mut().push_back(message))));
            }
        }
    }

    /// Lets the played server and the program do what they can.
    fn goes(&mut self) {
        for _ in 0..12 {
            self.stage.run();
            for one in std::mem::take(&mut *self.stage.asked.borrow_mut()) {
                if one.is(&["ChatStreamRequestBody"]) {
                    self.asked = Some(one.back);
                } else if one.is(&["FlowListRequest"]) {
                    one.back.answers(&["FlowListResponse"], &json!({ "flows": [{ "id": "flow", "name": "Flow", "description": null, "created_at_epoch": 0, "updated_at_epoch": 0, "enabled": true, "is_default": true }] }));
                }
            }
            self.hears();
        }
    }

    fn hears(&mut self) {
        self.works.retain_mut(|work| work.as_mut().poll(&mut Context::from_waker(Waker::noop())).is_pending());
        loop {
            let Some(message) = self.said.borrow_mut().pop_front() else { return };
            self.does(|chat, cx| chat.update(message, cx));
        }
    }

    fn writes(&mut self, message: ComposeMsg) {
        self.does(|chat, cx| chat.update(ChatMsg::Talk(TalkMsg::Compose(message)), cx));
    }

    fn begins(&mut self) {
        (self.update.ns.clear(), self.view.ns.clear(), self.show.ns.clear());
        self.told.changes = 0;
        MADE.with(|made| made.set((0, 0)));
    }

    fn says(&self, what: &str, many: u64) {
        let (made, bytes) = MADE.with(Cell::get);
        println!("{what}: {} changes, {} allocations, {:.1} kB each", self.told.changes / many, made / many, bytes as f64 / many as f64 / 1e3);
        for clock in [&self.update, &self.view, &self.show] {
            println!("  {}", clock.says());
        }
    }
}

const PART: &str = "## Kolejne kroki\n\nPrzed zabiegiem **sprawdź** wynik badania i zapisz go w `karcie pacjenta`. Jeśli wartość jest *za wysoka*, powtórz pomiar po 15 minutach i porównaj z [opisem normy](https://example.org/norma).\n\n- pobierz próbkę i opisz ją numerem,\n- wpisz godzinę pobrania,\n- przekaż do laboratorium na parterze.\n\n| Badanie | Norma | Wynik |\n|---|---:|---:|\n| Hemoglobina | 12-16 | 13,4 |\n| Leukocyty | 4-10 | 11,2 |\n| Płytki krwi | 150-400 | 233 |\n\n```python\ndef srednia(wyniki):\n    # puste wyniki nie mają średniej\n    return sum(wyniki) / len(wyniki) if wyniki else None\n```\n\n";

/// A conversation with this many questions and answers.
fn kept(pairs: usize) -> Value {
    let messages: Vec<Value> = (0..pairs)
        .flat_map(|at| {
            let id = at * 2 + 1;
            [json!({ "id": id, "role": "user", "text": format!("Pytanie numer {id}: co dalej z tym badaniem?"), "ts": 1_798_000_000_000u64 + id as u64 }), json!({ "id": id + 1, "role": "assistant", "text": PART, "ts": 1_798_000_000_000u64 + id as u64, "turnId": format!("t{id}"), "perf": { "decodeTps": 42.0, "ttftMs": 120.0, "completionTokens": 180.0 } })]
        })
        .collect();
    json!([{ "id": "conv", "title": "Badania", "createdAt": 1, "updatedAt": 1, "mode": "text", "messages": messages }])
}

fn main() {
    let pieces: usize = std::env::args().nth(1).and_then(|own| own.parse().ok()).unwrap_or(4_000);
    let kept = kept(40);

    let from = Instant::now();
    let mut seat = Seat::new(&kept);
    println!("80 messages opened: {:.2} ms, {} changes", from.elapsed().as_secs_f64() * 1e3, seat.told.changes);

    seat.begins();
    let mut says = String::new();
    for letter in "Pacjent ma gorączkę od wczoraj, co zrobić najpierw? ".repeat(4).chars() {
        says.push(letter);
        seat.writes(ComposeMsg::Type(says.clone()));
    }
    seat.says("a letter", says.chars().count() as u64);

    seat.writes(ComposeMsg::Send);
    seat.goes();
    let back = seat.asked.take().expect("the question came to the server");

    // Pieces the size a model gives them, about four letters each.
    let letters: Vec<char> = PART.chars().cycle().take(pieces * 4).collect();
    let chunks: Vec<String> = letters.chunks(4).map(|own| own.iter().collect()).collect();
    seat.begins();
    let mut wire = Clock::new("wire");
    for chunk in chunks {
        back.piece(&["ChatStreamChunkBody"], &ChatStreamChunk { delta: chunk, run_id: None });
        wire.time(|| seat.stage.run());
        seat.hears();
    }
    seat.says(&format!("a piece of an answer of {} kB", pieces * 4 / 1000), pieces as u64);
    println!("  {}", wire.says());
}
