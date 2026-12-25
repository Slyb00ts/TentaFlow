// =============================================================================
// File: tentaflow-console/src/idle.rs
// Purpose: Ends the session of a computer somebody walked away from. The server
//          decides after how long and ends the session itself; the program tells
//          it that somebody is here, asks a minute before the end, and then
//          leaves. All windows of a browser are one session, so they share the
//          moment somebody was last here. The owner gets `out` with `chosen`,
//          when the person asked for it.
// =============================================================================

use tentaflow_view::data::Value;
use tentaflow_view::node::text;
use tentaflow_view::parts::{Button, Weight};
use tentaflow_view::windows::{Size, Window};
use tentaflow_view::{Control, Cx, Locale, Node, Task};

use crate::asks::{Presence, Touched};
use crate::link::Server;

/// The same names under which the program kept it before.
pub const SEEN: &str = "tentaflow_seen_at";
const WARN_MS: f64 = 60_000.0;
const REPORT_MS: f64 = 60_000.0;
const LOOK_MS: u32 = 15_000;
/// While the window counts the seconds.
const COUNT_MS: u32 = 1_000;
const ANSWER_MS: u32 = 3_000;
/// The other windows need no finer mark.
const SHARE_MS: f64 = 5_000.0;

#[derive(Clone, Copy, Debug)]
pub enum IdleMsg {
    /// The number tells an old look from the one that is waited for.
    Look(u32),
    /// What the server said, and whether the end was waiting for it.
    Reported { said: Option<Presence>, then: Then },
    Stay,
    End,
}

/// What was to be done when the server was asked.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Then {
    /// Only to know.
    Nothing,
    /// To see whether the end is near.
    Judge,
    /// To end the session, if the server knows of nobody either.
    End,
}

pub struct Idle {
    server: Server,
    locale: Locale,
    /// 0 when there is no limit, or it is not known yet.
    limit: f64,
    /// When somebody was last here.
    seen: f64,
    shared: f64,
    reported: f64,
    /// The person waits here for something, so they are here.
    held: bool,
    warns: bool,
    /// For how long nobody was here, when it was looked at last.
    idled: f64,
    turn: u32,
    asks: Option<Task>,
}

impl Idle {
    pub fn new(server: Server, locale: Locale) -> Idle {
        let now = server.place().now();
        Idle { server, locale, limit: 0.0, seen: now, shared: 0.0, reported: 0.0, held: false, warns: false, idled: 0.0, turn: 0, asks: None }
    }

    pub fn speaks(&mut self, locale: Locale) {
        self.locale = locale;
    }

    pub fn begin(&mut self, cx: &mut Cx<IdleMsg>) {
        self.share(self.now());
        self.asks(Then::Judge, cx);
    }

    /// Whether somebody waits here for an answer, or talks; that is being here.
    pub fn holds(&mut self, held: bool) {
        if self.held != held {
            self.held = held;
            self.seen = self.seen.max(self.now());
        }
    }

    /// The question is on the screen now.
    pub fn warns(&self) -> bool {
        self.warns
    }

    /// After how many minutes the session ends.
    pub fn minutes(&self) -> usize {
        (self.limit / 60_000.0).round() as usize
    }

    fn now(&self) -> f64 {
        self.server.place().now()
    }

    fn share(&mut self, at: f64) {
        self.seen = self.seen.max(at);
        if self.seen - self.shared >= SHARE_MS {
            self.shared = self.seen;
            self.server.place().keep(SEEN, &format!("{:.0}", self.seen));
        }
    }

    /// For how long nobody was here, in this window or another.
    fn idle(&mut self) -> f64 {
        let place = self.server.place().clone();
        // Under the question only its buttons answer: a mouse pushed by accident
        // keeps nobody signed in.
        if !self.warns {
            let touched = if self.held { self.now() } else { place.touched() };
            self.share(touched);
        }
        let others: f64 = place.kept(SEEN).and_then(|at| at.parse().ok()).unwrap_or(0.0);
        self.now() - self.seen.max(others)
    }

    fn asks(&mut self, then: Then, cx: &mut Cx<IdleMsg>) {
        self.reported = self.now();
        let idle_ms = self.idle().max(0.0) as u64;
        let said = self.server.ask_for(Touched { idle_ms }, ANSWER_MS);
        self.asks = Some(cx.ask(async move { IdleMsg::Reported { said: said.await.ok(), then } }));
    }

    fn again(&mut self, cx: &mut Cx<IdleMsg>) {
        self.turn += 1;
        cx.after(if self.warns { COUNT_MS } else { LOOK_MS }, IdleMsg::Look(self.turn));
    }

    fn looks(&mut self, cx: &mut Cx<IdleMsg>) {
        let idle = self.idle();
        let since = self.now() - self.reported;
        let is_due = self.limit > 0.0 && idle >= self.limit - WARN_MS;
        // Somebody was here since the last report, or the end is near and is not
        // decided without the server.
        if (idle < since && since >= REPORT_MS) || (is_due && !self.warns) {
            self.asks(Then::Judge, cx);
        } else {
            self.judges(cx);
        }
    }

    fn judges(&mut self, cx: &mut Cx<IdleMsg>) {
        self.idled = self.idle();
        let left = self.limit - self.idled;
        if self.limit > 0.0 && left <= 0.0 {
            // Told how long nobody has been here, the server ends the session at
            // once and not at its next look.
            return self.asks(Then::End, cx);
        }
        self.warns = self.limit > 0.0 && left <= WARN_MS;
        self.again(cx);
    }

    fn stays(&mut self, cx: &mut Cx<IdleMsg>) {
        self.warns = false;
        self.share(self.now());
        self.asks(Then::Nothing, cx);
        self.again(cx);
    }
}

impl Control for Idle {
    type Msg = IdleMsg;

    /// Nothing at all, or the question.
    fn view(&self) -> Node<IdleMsg> {
        let t = |key| self.locale.t(key);
        let minutes = (self.idled / 60_000.0).round().max(1.0) as usize;
        let left = ((self.limit - self.idled) / 1000.0).ceil().max(1.0) as usize;
        let says = format!("{} {}", self.locale.with("idle.nobody", &[&self.locale.count("idle.nobody.n", minutes)]), self.locale.with("idle.left", &[&self.locale.count("idle.left.n", left)]));
        Window::new("idle", t("idle.title"))
            .icon("clock")
            .size(Size::Small)
            .child(text("tv-window__says", says).attr("role", "timer"))
            .child(text("tv-window__says", t("idle.unsaved")))
            .foot([Button::new(t("idle.end")).weight(Weight::Quiet).sends(IdleMsg::End), Button::new(t("idle.stay")).weight(Weight::Main).sends(IdleMsg::Stay)])
            .node(&self.locale, IdleMsg::Stay)
    }

    fn update(&mut self, message: IdleMsg, cx: &mut Cx<IdleMsg>) {
        let warned = self.warns;
        match message {
            IdleMsg::Look(turn) if turn == self.turn => self.looks(cx),
            IdleMsg::Look(_) => {}
            IdleMsg::Reported { said, then } => {
                if let Some(said) = said {
                    self.limit = said.limit_ms as f64;
                    let now = self.now();
                    self.share(now - said.idle_ms as f64);
                }
                match then {
                    Then::Nothing => {}
                    Then::Judge => self.judges(cx),
                    Then::End if self.limit > 0.0 && self.idle() >= self.limit => cx.emit("out", vec![("chosen".into(), Value::Bool(false))]),
                    Then::End => self.judges(cx),
                }
            }
            IdleMsg::Stay => self.stays(cx),
            IdleMsg::End => {
                self.stays(cx);
                cx.emit("out", vec![("chosen".into(), Value::Bool(true))]);
            }
        }
        cx.draw = warned || self.warns;
    }
}
