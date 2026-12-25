// =============================================================================
// File: tentaflow-console/src/lost.rs
// Purpose: What the program says while the server cannot be reached: whose
//          network it is, when the next try comes, and a way to try now. The
//          work goes on under it; nothing is covered.
// =============================================================================

use tentaflow_view::data::Tone;
use tentaflow_view::node::text;
use tentaflow_view::parts::{self, Button, Weight};
use tentaflow_view::{Control, Cx, Locale, Node, Task};

use crate::asks::Name;
use crate::link::{News, Server};

/// A node without a name of its own refuses each time, and writes that down.
const NAME_TRIES: u8 = 2;

#[derive(Clone, Debug)]
pub enum LostMsg {
    Tick,
    Now,
    Reload,
    Named(Option<String>),
}

/// The next try.
#[derive(Clone, Copy)]
struct Again {
    at: f64,
    tries: u32,
}

pub struct Lost {
    server: Server,
    locale: Locale,
    again: Option<Again>,
    /// When this was looked at last, and whether there was a network then.
    now: f64,
    online: bool,
    ticks: bool,
    /// What the server calls itself. It is learned while it answers, because it
    /// is needed when it does not.
    name: Option<String>,
    asks: Option<Task>,
    asked: u8,
}

impl Lost {
    pub fn new(server: Server, locale: Locale) -> Lost {
        let name = server.place().kept(&name_key(&server)).filter(|name| !name.is_empty());
        Lost { server, locale, again: None, now: 0.0, online: true, ticks: false, name, asks: None, asked: 0 }
    }

    pub fn speaks(&mut self, locale: Locale) {
        self.locale = locale;
    }

    /// Whether there is something to say; without it the strip is not shown.
    pub fn is_lost(&self) -> bool {
        self.again.is_some()
    }

    pub fn news(&mut self, news: News, cx: &mut Cx<LostMsg>) {
        match news {
            News::Away { again_ms, tries } => {
                self.looks();
                self.again = Some(Again { at: self.now + f64::from(again_ms), tries });
                self.ticks(cx);
            }
            News::Here => {
                cx.draw = self.again.take().is_some();
                self.learns(cx);
            }
            // The page of a session that ended waits for the server like any other.
            News::Ended(_) | News::Outdated => cx.draw = self.again.take().is_some(),
        }
    }

    /// Only to somebody signed in does the server say its name.
    pub fn learns(&mut self, cx: &mut Cx<LostMsg>) {
        if self.name.is_some() || self.asked == NAME_TRIES || !self.server.has_session() {
            return;
        }
        self.asked += 1;
        let named = self.server.ask(Name);
        self.asks = Some(cx.ask(async move { LostMsg::Named(named.await.ok().map(|own| own.hostname.trim().to_owned())) }));
    }

    fn looks(&mut self) {
        (self.now, self.online) = (self.server.place().now(), self.server.place().online());
    }

    fn ticks(&mut self, cx: &mut Cx<LostMsg>) {
        if !self.ticks {
            self.ticks = true;
            cx.after(1_000, LostMsg::Tick);
        }
    }
}

/// Another address is another server.
fn name_key(server: &Server) -> String {
    format!("tf.node-name:{}", server.place().host())
}

impl Control for Lost {
    type Msg = LostMsg;

    fn view(&self) -> Node<LostMsg> {
        let t = |key| self.locale.t(key);
        let host = self.server.place().host();
        let named = self.name.is_some();
        let node = self.name.as_deref().unwrap_or(&host);
        // A crossed-out signal would blame the network of the person for a node
        // that only stopped answering.
        let (glyph, title, about) = match (self.online, named) {
            (true, true) => ("host", "away.node", "away.node.about"),
            (true, false) => ("host", "away.node", "away.node.about.at"),
            (false, true) => ("offline", "away.net", "away.net.about"),
            (false, false) => ("offline", "away.net", "away.net.about.at"),
        };
        let left = self.again.map(|again| (again.tries, ((again.at - self.now) / 1000.0).ceil()));
        let now = match left {
            Some((tries, seconds)) if seconds > 0.0 => self.locale.with("away.again", &[&tries.to_string(), &seconds.to_string()]),
            _ => self.locale.with("away.tries", &[node]),
        };
        parts::banner(glyph, Tone::Warn, t(title), self.locale.with(about, &[node])).child(text("tv-banner__now", now)).child(parts::line([
            Button::new(t("away.now")).icon("refresh").small().weight(Weight::Main).sends(LostMsg::Now),
            Button::new(t("away.reload")).small().weight(Weight::Quiet).sends(LostMsg::Reload),
        ]))
    }

    fn update(&mut self, message: LostMsg, cx: &mut Cx<LostMsg>) {
        match message {
            LostMsg::Tick => {
                self.ticks = false;
                cx.draw = self.is_lost();
                if self.is_lost() {
                    self.looks();
                    self.ticks(cx);
                }
            }
            LostMsg::Now => {
                self.again = self.again.map(|again| Again { at: 0.0, ..again });
                self.server.try_now();
            }
            LostMsg::Reload => {
                cx.draw = false;
                self.server.place().reload();
            }
            LostMsg::Named(name) => {
                cx.draw = self.is_lost();
                if let Some(name) = name.filter(|name| !name.is_empty()) {
                    self.server.place().keep(&name_key(&self.server), &name);
                    self.name = Some(name);
                }
            }
        }
    }
}
