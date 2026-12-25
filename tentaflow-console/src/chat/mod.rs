// =============================================================================
// File: tentaflow-console/src/chat/mod.rs
// Purpose: The chat: the conversations of the person signed in, what is written
//          in them, and how fast the answers come. The conversations are kept in
//          the place the program runs in. Told is `go`, with the address of an
//          execution somebody wants to look at.
// =============================================================================

mod aloud;
pub mod behind;
pub mod files;
pub mod kept;
pub mod pace;
pub mod shows;
pub mod stops;
#[cfg(test)]
mod tests_parts;
pub mod tools;
mod turn;
mod unsent;

use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use tentaflow_protocol::message_body::{AgentPermissionReplyRequest, AgentRunCancelRequest, AgentRunEvent, AgentRunEventScope, AgentRunEventsSubscribeRequest, AgentRunReplyRequest, AuthMeResponse, ChatTurnStatus};
use tentaflow_view::compose::ComposeMsg;
use tentaflow_view::face::Portrait;
use tentaflow_view::data::{Tone, Value, Wants};
use tentaflow_view::files::reading;
use tentaflow_view::gauges::{self, Gauge};
use tentaflow_view::agents::RunsMsg;
use tentaflow_view::parts::{switcher, Button, Weight};
use tentaflow_view::talk::{Offer, Speech, Talk, TalkMsg};
use tentaflow_view::threads::{Thread, Threads, ThreadsMsg};
use tentaflow_view::windows::{Size, Window};
use tentaflow_view::node::boxed;
use tentaflow_view::{prose, Control, Cx, Effect, Given, Locale, Nested, Node, Say, Str, Task};

use self::behind::{Behind, Reply};
use self::kept::{key_of, Conversation, Kept, Made, Mode, WithoutTools};
use self::pace::Pace;
use self::shows::{rate, Does, Shows};
use self::turn::{Came, Turn};
use self::unsent::{Pictured, Unsent};
use crate::asks::{FlowList, Flows, ReadMade, Readers};
use crate::link::{Refusal, Server, Why};
use crate::menu::{holds, percent};
use crate::phone::{Phone, PhoneMsg};
use crate::place::{Opened, Stir};
use crate::screen::Screen;
use crate::words::refused;

/// The flow everybody talks to. Which models answer is chosen inside it.
const FLOW: &str = "00000000-0000-4000-8000-000000000010";
/// An answer is kept while it is written, so a closed window loses little of it.
const SAVE_MS: u32 = 400;
/// The field for the words of a new message.
const WORDS: &str = "talk/write/text";

#[derive(Clone, Debug)]
pub enum ChatMsg {
    Threads(ThreadsMsg),
    Talk(TalkMsg),
    Phone(PhoneMsg),
    /// The face the person chose; `None` is the head.
    Face(Option<Rc<Portrait>>),
    Mode(Mode),
    Flows(Result<FlowList, Refusal>),
    /// A file of an unsent message was read.
    Read { conv: String, ticket: u32, bytes: Option<Vec<u8>> },
    Opened { conv: String, id: String, size: f64, opened: Result<Opened, &'static str> },
    Readers { conv: String, id: String, readers: Result<Readers, Refusal> },
    /// Something came to the answer with this number.
    Came(u64, Came),
    Sample(u64),
    Save,
    /// What became of an answer, for the question about it with this number.
    Checked { conv: String, id: u64, number: u64, turns: Result<Vec<ChatTurnStatus>, Refusal> },
    Reviewed { conv: String, turns: Vec<ChatTurnStatus> },
    Recheck(u64),
    /// An agent of this conversation did something.
    Happened(String, Box<AgentRunEvent>),
    Stopped(String),
    Refused(Refusal),
    Stir(Stir),
    /// The window with a file that was sent.
    FileOut,
    FileSave,
    Unsaved(String),
}

/// The flow that answers.
enum Flow {
    Unknown,
    Nobody,
    Is(String),
}

pub struct Chat {
    server: Server,
    locale: Locale,
    letters: String,
    /// The person may look at what was recorded of an execution.
    runs: bool,
    flow: Flow,
    away: bool,

    kept: Kept,
    /// Conversations of an older program that belong to nobody are here too.
    older: bool,
    here: Option<String>,
    /// The next number of a message.
    next: u64,
    /// What was said in a conversation, to be looked through, and what it was
    /// made of.
    said: HashMap<String, ((i64, usize), Str)>,
    saves: bool,

    /// By the conversation; under the empty name what is written before there is any.
    unsent: HashMap<String, Unsent>,
    /// The picture a message had until another one, with this name, came.
    before: Option<(String, Pictured)>,
    /// The very files of pictures sent here: the ticket and the size.
    originals: HashMap<String, (u32, f64)>,

    /// One answer is written at a time.
    turn: Option<Turn>,
    /// The last number given to an answer, or to a question about one.
    number: u64,
    paces: HashMap<String, Pace>,
    /// Executions begun here. Their streams end with this window, so it may stop
    /// them; any other belongs to another one.
    sent: HashSet<String>,
    /// Who finds out now what became of a message.
    checks: HashMap<u64, u64>,
    recheck: u64,
    /// The conversation whose message goes once its last answer is known.
    queued: Option<String>,

    behind: Behind,
    events: Option<Task>,
    stirs: Option<Task>,
    /// A file of a message that is looked at.
    file: Option<(u64, usize)>,

    threads: Nested<Threads>,
    talk: Nested<Talk>,
    /// While the conversation is had by voice.
    phone: Option<Nested<Phone>>,
    portrait: Option<Rc<Portrait>>,
}

impl Chat {
    pub fn new(server: Server, me: &AuthMeResponse, locale: Locale) -> Chat {
        let place = server.place().clone();
        let kept = Kept::load(&*place, key_of(me));
        let letters = me.username.chars().take(2).collect::<String>().to_uppercase();
        let mut chat = Chat {
            runs: sees_runs(me),
            flow: Flow::Unknown,
            away: false,
            older: Kept::has_older(&*place),
            here: kept.all.first().map(|own| own.id.clone()),
            next: kept.next(),
            kept,
            said: HashMap::new(),
            saves: false,
            unsent: HashMap::new(),
            before: None,
            originals: HashMap::new(),
            turn: None,
            number: 0,
            paces: HashMap::new(),
            sent: HashSet::new(),
            checks: HashMap::new(),
            recheck: 0,
            queued: None,
            behind: Behind::default(),
            events: None,
            stirs: None,
            file: None,
            threads: Nested::new("threads", Threads::new(locale.clone())),
            talk: Nested::new("talk", talk(&locale, &letters)),
            phone: None,
            portrait: None,
            letters,
            server,
            locale,
        };
        chat.opens(&mut Cx::default());
        chat.lists();
        chat
    }

    fn t(&self, key: &'static str) -> &'static str {
        self.locale.t(key)
    }

    fn now(&self) -> i64 {
        self.server.place().now() as i64
    }

    /// The conversation on the screen.
    fn conv(&self) -> Option<&Conversation> {
        self.kept.get(self.here.as_deref()?)
    }

    fn is_here(&self, conv: &str) -> bool {
        self.here.as_deref() == Some(conv)
    }

    /// Does something with the controls inside; nothing they could tell matters here.
    fn talks(&mut self, message: TalkMsg, cx: &mut Cx<ChatMsg>) {
        self.talk.update(message, cx, ChatMsg::Talk);
    }

    // ---- what is seen -----------------------------------------------------------

    fn speeches(&self) -> Vec<Speech> {
        let Some(conv) = self.conv() else { return Vec::new() };
        let has = |id: &str| self.originals.contains_key(id);
        let shows = Shows { locale: &self.locale, runs: self.runs, has: &has };
        (0..conv.messages.len()).map(|at| shows.speech(conv, at)).collect()
    }

    /// The conversation from its end.
    fn opens(&mut self, cx: &mut Cx<ChatMsg>) {
        self.file = None;
        if let Some(id) = self.here.clone() {
            self.pace(&id);
        }
        let all = self.speeches();
        self.talk.change(cx, ChatMsg::Talk, |talk, cx| talk.set(all, cx));
        self.shows_agents(cx);
        self.picks_up(cx);
    }

    /// Every message as it is now; the reader stays where he is.
    fn shows(&mut self) {
        if self.tells_phone(None) {
            return;
        }
        for speech in self.speeches() {
            self.talk.put(speech);
        }
    }

    /// One message; the others say the same as before.
    fn shows_one(&mut self, id: u64) {
        if self.tells_phone(Some(id)) {
            return;
        }
        let Some(conv) = self.conv() else { return };
        let Some(at) = conv.at(id) else { return };
        let has = |id: &str| self.originals.contains_key(id);
        let speech = Shows { locale: &self.locale, runs: self.runs, has: &has }.speech(conv, at);
        self.talk.put(speech);
    }

    fn title<'a>(&'a self, conv: &'a Conversation) -> &'a str {
        if conv.title.is_empty() { self.t("threads.new") } else { &conv.title }
    }

    /// The list of conversations.
    fn lists(&mut self) {
        let mut said = std::mem::take(&mut self.said);
        let mut all = Vec::with_capacity(self.kept.all.len());
        for own in &self.kept.all {
            let made_of = (own.updated_at, own.messages.iter().map(|message| message.answer.text.len()).sum());
            let words = match said.remove(&own.id).filter(|(of, _)| *of == made_of) {
                Some((_, words)) => words,
                None => own.messages.iter().map(|message| prose::words(&message.answer.text)).collect::<Vec<_>>().join("\n").into(),
            };
            self.said.insert(own.id.clone(), (made_of, words.clone()));
            let mut thread = Thread::new(&own.id, self.title(own), own.updated_at);
            if own.is_spoken() {
                (thread.glyph, thread.kind) = (Some("mic"), self.t("chat.voice").into());
            }
            if self.is_unsent(&own.id) {
                thread.note = self.t("chat.waiting").into();
            }
            (thread.live, thread.empty, thread.words) = (self.is_here(&own.id) && own.mode == Mode::Audio, own.messages.is_empty(), words);
            all.push(thread);
        }
        let mut foot = self.locale.with("chat.footer", &[&self.locale.count("chat.footer.n", all.len())]);
        if self.older {
            foot = format!("{foot}\n{}", self.t("chat.older"));
        }
        self.threads.set(all, self.here.as_deref());
        self.threads.foot(&foot);
    }

    // ---- what is kept -----------------------------------------------------------

    fn saves(&mut self, cx: &mut Cx<ChatMsg>) {
        let place = self.server.place().clone();
        for id in self.kept.save(&*place) {
            // The place where one writes is still there for the one on the screen.
            if !self.is_here(&id) {
                self.forgets(&id, cx);
            }
        }
    }

    /// A while from now, with all that comes until then.
    fn saves_soon(&mut self, cx: &mut Cx<ChatMsg>) {
        if !self.saves {
            self.saves = true;
            cx.after(SAVE_MS, ChatMsg::Save);
        }
    }

    fn forgets(&mut self, id: &str, cx: &mut Cx<ChatMsg>) {
        self.forgets_message(id, cx);
        self.paces.remove(id);
        self.said.remove(id);
    }

    // ---- conversations ------------------------------------------------------------

    fn another(&mut self) -> String {
        const LETTERS: &[u8; 36] = b"0123456789abcdefghijklmnopqrstuvwxyz";
        let written = |mut number: u128, least: usize| {
            let mut says = Vec::new();
            while number > 0 || says.len() < least {
                says.push(LETTERS[(number % 36) as usize]);
                number /= 36;
            }
            says.reverse();
            String::from_utf8(says).expect("letters and digits")
        };
        let now = self.now();
        let id = format!("c{}{}", written(now as u128, 1), written(self.server.place().random() % 36u128.pow(4), 4));
        self.kept.all.push(Conversation::new(id.clone(), now));
        id
    }

    /// The conversation on the screen; the first thing done without one begins it.
    fn conversation(&mut self, cx: &mut Cx<ChatMsg>) -> String {
        if let Some(own) = self.conv() {
            return own.id.clone();
        }
        let id = self.another();
        self.moves_message(&id);
        self.here = Some(id.clone());
        self.saves(cx);
        self.follows_agents(cx);
        self.lists();
        id
    }

    fn goes_to(&mut self, id: Option<String>, cx: &mut Cx<ChatMsg>) {
        self.cuts(cx);
        let before = std::mem::replace(&mut self.here, id).unwrap_or_default();
        self.turns_message(&before);
        let many = self.kept.all.len();
        let stay: Vec<bool> = self.kept.all.iter().map(|own| self.is_here(&own.id) || !own.messages.is_empty() || own.renamed || self.is_unsent(&own.id)).collect();
        let mut stay = stay.into_iter();
        self.kept.all.retain(|_| stay.next().unwrap_or(true));
        if self.kept.all.len() != many {
            self.saves(cx);
        }
        self.follows_agents(cx);
        self.opens(cx);
        self.lists();
        self.reviews(cx);
    }

    fn begins(&mut self, cx: &mut Cx<ChatMsg>) {
        // What was written before there was any conversation becomes one, to wait in.
        if self.conv().is_none() && self.is_unsent("") {
            self.conversation(cx);
        }
        // An empty conversation is a new one already.
        let is_new = self.conv().is_some_and(|own| own.messages.is_empty() && own.mode == Mode::Text && !self.is_unsent(&own.id));
        if !is_new {
            let id = self.another();
            // Going away must not lose the conversation a message waits in.
            self.saves(cx);
            self.goes_to(Some(id), cx);
        }
        cx.focus(WORDS);
    }

    fn removes(&mut self, id: &str, cx: &mut Cx<ChatMsg>) {
        if self.is_here(id) {
            self.cuts(cx);
        }
        self.kept.all.retain(|own| own.id != id);
        if self.is_here(id) {
            self.kept.sort();
            self.goes_to(self.kept.all.first().map(|own| own.id.clone()), cx);
        }
        self.forgets(id, cx);
        self.saves(cx);
        self.lists();
        cx.say(Say::new(Tone::Info, self.t("chat.removed")));
    }

    fn switches(&mut self, mode: Mode, cx: &mut Cx<ChatMsg>) {
        let id = self.conversation(cx);
        if self.conv().is_some_and(|own| own.mode == mode) {
            return;
        }
        if mode == Mode::Audio && !matches!(self.flow, Flow::Is(_)) {
            return cx.say(Say::bad(self.t("chat.off")));
        }
        self.cuts(cx);
        let now = self.now();
        if let Some(own) = self.kept.get_mut(&id) {
            (own.mode, own.updated_at) = (mode, now);
        }
        self.saves(cx);
        self.opens(cx);
        self.lists();
    }

    fn threads_told(&mut self, message: ThreadsMsg, cx: &mut Cx<ChatMsg>) {
        for (name, data) in self.threads.update(message, cx, ChatMsg::Threads) {
            cx.draw = true;
            match name {
                "new" => self.begins(cx),
                "open" => self.goes_to(Some(data.text("id").into()), cx),
                "remove" => self.removes(data.text("id"), cx),
                "rename" => {
                    if let Some(own) = self.kept.get_mut(data.text("id")).filter(|own| own.title != data.text("title")) {
                        (own.title, own.renamed) = (data.text("title").into(), true);
                        self.saves(cx);
                        self.lists();
                    }
                }
                _ => {}
            }
        }
    }

    // ---- who answers --------------------------------------------------------------

    fn asks_flows(&mut self, cx: &mut Cx<ChatMsg>) {
        let flows = self.server.ask(Flows);
        cx.ask(async move { ChatMsg::Flows(flows.await) }).keep();
    }

    fn flows_come(&mut self, flows: Result<FlowList, Refusal>, cx: &mut Cx<ChatMsg>) {
        let flows = match flows {
            Ok(own) => own.flows,
            // The line comes back, and it is asked again.
            Err(why) if matches!(why.why, Why::Away | Why::Broke | Why::Ended) => return,
            Err(_) => Vec::new(),
        };
        // Its own name stands also where somebody made another one the usual.
        self.flow = match flows.iter().find(|own| own.id == FLOW).or(flows.iter().find(|own| own.is_default)) {
            Some(own) => Flow::Is(own.id.clone()),
            None => {
                cx.say(Say::bad(self.t("chat.off")));
                Flow::Nobody
            }
        };
        self.goes_on(cx);
    }

    /// Something that was waited for is there: what waits for it goes.
    fn goes_on(&mut self, cx: &mut Cx<ChatMsg>) {
        if self.queued.is_some() && self.queued == self.here && !matches!(self.flow, Flow::Unknown) && !self.last_is_asked() {
            self.queued = None;
            if self.phone.is_some() {
                self.hears(cx);
            } else {
                // The message waited where it is written, so it goes as it is there now.
                self.sends(cx);
            }
        }
        self.presents(cx);
    }

    // ---- agents -------------------------------------------------------------------

    /// What agents of this conversation do, from now on.
    fn follows_agents(&mut self, cx: &mut Cx<ChatMsg>) {
        self.behind = Behind::default();
        self.listens(cx);
    }

    fn listens(&mut self, cx: &mut Cx<ChatMsg>) {
        let Some(id) = self.here.clone() else {
            self.events = None;
            return;
        };
        let mut events = self.server.follow(AgentRunEventsSubscribeRequest { scope: AgentRunEventScope::Session { session_id: id.clone() } });
        self.events = Some(cx.run(|tell| async move {
            while let Some(Ok(event)) = events.next().await {
                tell.say(ChatMsg::Happened(id.clone(), Box::new(event)));
            }
        }));
    }

    fn shows_agents(&mut self, cx: &mut Cx<ChatMsg>) {
        self.talks(TalkMsg::Runs(RunsMsg::Set(self.behind.shown())), cx);
        if self.talk.asked() != self.behind.asks() {
            let asks = self.behind.asks().cloned();
            // Somebody waits for words: here they are written.
            if asks.as_ref().is_some_and(|ask| ask.leave.is_none()) {
                cx.focus(WORDS);
            }
            self.talk.set_ask(asks);
        }
    }

    fn happens(&mut self, event: &AgentRunEvent, cx: &mut Cx<ChatMsg>) {
        let answer = self.turn.as_ref().map(|turn| turn.msg);
        let now = self.now();
        let then = self.behind.hears(&self.locale, event, now, answer);
        if let (Some(turn), true) = (&mut self.turn, then.plan) {
            turn.delegated = true;
        }
        if let (Some(status), Some(id)) = (then.status, answer) {
            if let Some(own) = self.message(id).filter(|own| own.status != status) {
                own.status = status;
                self.shows_one(id);
            }
        }
        if then.without_tools {
            self.marks_without_tools(cx);
        }
        if let Some(who) = then.ready {
            cx.say(Say::new(Tone::Info, self.locale.with("agents.done", &[&who])));
        }
        self.shows_agents(cx);
        self.presents(cx);
    }

    /// The news travels beside the answer and may come after its last word, so the
    /// newest answer is meant, not the one that is still written.
    fn marks_without_tools(&mut self, cx: &mut Cx<ChatMsg>) {
        let Some(own) = self.here.clone().and_then(|id| self.kept.get_mut(&id)) else { return };
        let mut answers = own.messages.iter_mut().rev().filter(|message| !message.is_mine());
        let Some(last) = answers.next() else { return };
        let before = answers.next().and_then(|message| message.answer.without_tools);
        last.answer.without_tools = Some(if before.is_some() { WithoutTools::Again } else { WithoutTools::First });
        let id = last.id;
        self.saves(cx);
        self.shows_one(id);
    }

    fn answers_agent(&mut self, ask: &str, says: &str, cx: &mut Cx<ChatMsg>) {
        let work = match self.behind.answers(ask, says) {
            None => return,
            Some(Reply::Words { run, question, answer }) => {
                let reply = self.server.ask(AgentRunReplyRequest { run_id: run, question_id: question, answer });
                cx.run(|tell| async move {
                    if let Err(why) = reply.await {
                        tell.say(ChatMsg::Refused(why));
                    }
                })
            }
            Some(Reply::Leave { run, request, decision }) => {
                let reply = self.server.ask(AgentPermissionReplyRequest { run_id: run, request_id: request, decision: decision.into() });
                cx.run(|tell| async move {
                    if let Err(why) = reply.await {
                        tell.say(ChatMsg::Refused(why));
                    }
                })
            }
        };
        work.keep();
        self.shows_agents(cx);
    }

    fn stops_agent(&mut self, id: &str, cx: &mut Cx<ChatMsg>) {
        let (stop, id) = (self.server.ask(AgentRunCancelRequest { run_id: id.into() }), id.to_owned());
        cx.run(|tell| async move {
            match stop.await {
                Ok(own) if own.cancelled => tell.say(ChatMsg::Stopped(id)),
                Ok(_) => {}
                Err(why) => tell.say(ChatMsg::Refused(why)),
            }
        })
        .keep();
    }

    // ---- what a person does with a message ------------------------------------------

    fn talk_told(&mut self, message: TalkMsg, cx: &mut Cx<ChatMsg>) {
        for (name, data) in self.talk.update(message, cx, ChatMsg::Talk) {
            cx.draw = true;
            match name {
                "say" => self.says(data.text("text"), cx),
                "stop" => self.cuts(cx),
                "file" => self.file_comes(&data, cx),
                "file-stop" | "file-remove" => self.file_goes(data.number("id") as u64),
                "picture" => self.picture_comes(&data, cx),
                "picture-out" => self.picture_goes(),
                "picture-model" => self.picture_model(data.text("model")),
                "lead" => {
                    self.threads.update(ThreadsMsg::Show(true), cx, ChatMsg::Threads);
                }
                "begin" => self.switches(Mode::Audio, cx),
                "answer" => self.answers_agent(data.text("ask"), data.text("text"), cx),
                "run-cancel" => self.stops_agent(data.text("id"), cx),
                "file-open" => self.file = Some((data.number("said") as u64, data.number("nth") as usize)),
                "act" => self.acts(data.number("said") as u64, data.text("id"), cx),
                _ => {}
            }
        }
    }

    fn acts(&mut self, id: u64, act: &str, cx: &mut Cx<ChatMsg>) {
        let Some(at) = self.conv().and_then(|own| own.at(id)) else { return };
        let own = &self.conv().expect("it was just found").messages[at];
        if let Some(does) = Does::ALL.into_iter().find(|does| does.name() == act) {
            // The button goes away with what it was for; whoever pressed it goes on
            // where he writes.
            cx.focus(WORDS);
            return self.does(id, does, cx);
        }
        let nth = |kind: &str| act.strip_prefix(kind).and_then(|nth| own.answer.documents.get(nth.parse::<usize>().ok()?)).cloned();
        if act == shows::PICTURE {
            if let Some(picture) = own.picture.clone() {
                self.picture_again(&picture, cx);
                cx.focus(WORDS);
            }
        } else if act.starts_with(shows::RUN) {
            let run = if act == shows::RUN { own.answer.run_id.clone() } else { own.repeat.as_ref().and_then(|own| own.run_id.clone()) };
            if let Some(run) = run {
                cx.emit("go", vec![("address".into(), Value::Text(format!("events?run={}", percent(&run)).into()))]);
            }
        } else if let Some(made) = nth(shows::SAVE) {
            self.takes(made, false, cx);
        } else if let Some(made) = nth(shows::OPEN) {
            self.takes(made, true, cx);
        }
    }

    /// Brings a file an answer made, to keep it or to look at it.
    fn takes(&mut self, made: Made, to_look: bool, cx: &mut Cx<ChatMsg>) {
        let server = self.server.clone();
        let place = server.place().clone();
        // Now, while the press that asked for it still counts.
        let window = to_look.then(|| place.window());
        cx.run(|tell| async move {
            let mut all = Vec::new();
            let kind = loop {
                match server.ask(ReadMade { id: made.id.clone(), offset: all.len() as u64, length: files::PART as u32 }).await {
                    Ok(part) => {
                        let is_over = part.bytes.is_empty();
                        all.extend(part.bytes);
                        if is_over || all.len() as u64 >= part.total_size {
                            break part.mime;
                        }
                    }
                    Err(why) => {
                        if let Some(window) = window {
                            window(None);
                        }
                        return tell.say(ChatMsg::Unsaved(why.says));
                    }
                }
            };
            match window {
                Some(window) => window(Some(all)),
                None => place.give(&made.file_name, &kind, all),
            }
        })
        .keep();
    }

    // ---- view ---------------------------------------------------------------------

    /// How fast the answers of this conversation come, and the way it is had.
    fn bar(&self) -> Node<ChatMsg> {
        let t = |key| self.t(key);
        let l = &self.locale;
        let own = self.conv();
        let pace = own.and_then(|own| self.paces.get(&own.id));
        let stats = pace.and_then(Pace::stats);
        let unit = t("chat.pace.unit");
        let mut main = Gauge::new(t("chat.pace"), "-", unit);
        (main.glyph, main.scope, main.main) = (Some("gauge"), t("chat.pace.scope").into(), true);
        main.about = format!("**{}** {}", t("chat.tip"), t(if stats.is_some() { "chat.tip.about" } else { "chat.tip.empty" }));
        if let (Some(stats), Some(pace)) = (stats, pace) {
            let many = pace.values.len().to_string();
            main.value = rate(l, stats.now);
            main.under = l.with("chat.pace.avg", &[&rate(l, stats.average), &many]);
            main.values.clone_from(&pace.values);
            let per = |own| Str::from(format!("{} {unit}", rate(l, own)));
            main.rows = vec![
                (t("chat.tip.now").into(), per(stats.now)),
                (t("chat.tip.avg").into(), per(stats.average)),
                (t("chat.tip.range").into(), format!("{} · {}", rate(l, stats.least), rate(l, stats.most)).into()),
                (t("chat.tip.samples").into(), many.into()),
            ];
        }
        let first = pace.and_then(|own| own.first_ms);
        let mut second = Gauge::new(t("chat.first"), &first.map_or_else(|| "-".into(), |ms| ms.to_string()), if first.is_some() { "ms" } else { "" });
        (second.about, second.may_go) = (t("chat.first.about").into(), true);
        let mode = own.map_or(Mode::Text, |own| own.mode);
        let modes = [(Mode::Text, "message", "chat.text"), (Mode::Audio, "mic", "chat.audio")];
        gauges::bar([main, second], switcher(t("chat.mode").into(), modes.map(|(own, glyph, says)| (Some(glyph), t(says).into(), own == mode, own))).map(ChatMsg::Mode))
    }

    /// What was sent with a question. It is read from the conversation, and the
    /// server is asked for nothing.
    fn sent_file(&self) -> Option<Node<ChatMsg>> {
        let (id, nth) = self.file?;
        let own = self.conv()?;
        let file = own.messages[own.at(id)?].attachments.get(nth)?;
        let whole = file.bytes().is_some();
        let about = [if file.size > 0.0 { self.locale.bytes(file.size) } else { String::new() }, if whole { String::new() } else { self.t("chat.file.about").into() }];
        let about = about.into_iter().filter(|one| !one.is_empty()).collect::<Vec<_>>().join(" · ");
        let save = whole.then(|| Button::new(self.t("chat.made.save")).icon("download").weight(Weight::Main).sends(ChatMsg::FileSave));
        let close = Button::new(self.t("toast.close")).weight(Weight::Quiet).sends(ChatMsg::FileOut);
        Some(Window::new("file", self.t("chat.file.title")).icon("file").size(Size::Wide).child(reading(&file.name, about, &file.content)).foot([close].into_iter().chain(save)).node(&self.locale, ChatMsg::FileOut))
    }
}

/// The place where a conversation is had.
fn talk(locale: &Locale, letters: &str) -> Talk {
    let t = |key| locale.t(key);
    let offers = [("code", "chat.try.code", "chat.try.code.says"), ("file", "chat.try.doc", "chat.try.doc.says"), ("gpu", "chat.try.infra", "chat.try.infra.says"), ("mic", "chat.try.voice", "chat.try.voice.says")];
    let offers = offers.map(|(glyph, about, says)| {
        let offer = Offer::new(glyph, t(about), t(says));
        if glyph == "mic" { offer.does("voice") } else { offer }
    });
    let mut talk = Talk::new(t("chat.you"), t("chat.it"), locale.clone())
        .led()
        .hello(t("chat.hello"), t("chat.hello.about"))
        .offers(offers.into())
        .compose(|own| own.files(Wants::any().many().offers(files::OFFERED)).picture_apart().needs_words().about("paperclip", &files::limits(locale)).lead("message", t("threads.list")));
    talk.letters(letters);
    talk
}

impl Control for Chat {
    type Msg = ChatMsg;

    fn view(&self) -> Node<ChatMsg> {
        let screen = match &self.phone {
            Some(phone) => boxed("tv-called").child(phone.view(ChatMsg::Phone)).child(self.talk.shell(Talk::below, ChatMsg::Talk)),
            None => self.talk.view(ChatMsg::Talk),
        };
        self.threads.beside(ChatMsg::Threads, gauges::over(self.bar(), screen)).maybe(self.sent_file())
    }

    fn update(&mut self, message: ChatMsg, cx: &mut Cx<ChatMsg>) {
        match message {
            ChatMsg::Threads(message) => self.threads_told(message, cx),
            ChatMsg::Talk(TalkMsg::Compose(ComposeMsg::Send)) => self.sends(cx),
            ChatMsg::Talk(message) => self.talk_told(message, cx),
            ChatMsg::Phone(message) => self.phones(cx, |phone, cx| phone.update(message, cx)),
            ChatMsg::Face(portrait) => {
                cx.draw = false;
                self.face(portrait);
            }
            ChatMsg::Mode(mode) => self.switches(mode, cx),
            ChatMsg::Flows(flows) => self.flows_come(flows, cx),
            ChatMsg::Read { conv, ticket, bytes } => self.file_read(conv, ticket, bytes, cx),
            ChatMsg::Opened { conv, id, size, opened } => self.picture_opened(conv, id, size, opened, cx),
            ChatMsg::Readers { conv, id, readers } => self.picture_read_by(conv, id, readers, cx),
            ChatMsg::Came(number, came) => self.comes(number, came, cx),
            ChatMsg::Sample(number) => self.samples(number, cx),
            ChatMsg::Save => {
                self.saves = false;
                self.saves(cx);
                cx.draw = false;
            }
            ChatMsg::Checked { conv, id, number, turns } => self.checked(&conv, id, number, turns, cx),
            ChatMsg::Reviewed { conv, turns } => self.reviewed(&conv, turns, cx),
            ChatMsg::Recheck(number) => self.rechecks(number, cx),
            ChatMsg::Happened(conv, event) => {
                if self.is_here(&conv) {
                    self.happens(&event, cx);
                }
            }
            ChatMsg::Stopped(id) => {
                self.behind.stopped(&id, self.now());
                self.shows_agents(cx);
            }
            ChatMsg::Refused(why) => cx.say(Say::bad(refused(&self.locale, &why))),
            ChatMsg::Stir(stir) => {
                cx.draw = false;
                // Nothing is done after this, so an answer that is being written is
                // kept now.
                if stir == Stir::Leaves && self.turn.is_some() {
                    self.saves(cx);
                }
            }
            ChatMsg::FileOut => self.file = None,
            ChatMsg::FileSave => {
                cx.draw = false;
                let file = self.file.and_then(|(id, nth)| self.conv().and_then(|own| own.messages[own.at(id)?].attachments.get(nth)));
                if let Some((file, bytes)) = file.and_then(|file| Some((file, file.bytes()?))) {
                    self.server.place().give(&file.name, "text/plain", bytes);
                }
            }
            ChatMsg::Unsaved(why) => cx.say(Say::bad(self.locale.with("chat.made.failed", &[&why]))),
        }
    }
}

/// Whether the person may look at what was recorded of an execution.
fn sees_runs(me: &AuthMeResponse) -> bool {
    holds(me, "events.read") || holds(me, "events.read_all")
}

impl Screen for Chat {
    fn begin(&mut self, cx: &mut Cx<ChatMsg>) {
        self.away = !self.server.is_here();
        let mut stirs = self.server.place().stirs();
        self.stirs = Some(cx.run(|tell| async move {
            while let Ok(stir) = stirs.recv().await {
                tell.say(ChatMsg::Stir(stir));
            }
        }));
        self.asks_flows(cx);
        self.follows_agents(cx);
        self.reviews(cx);
        self.talk.change(cx, ChatMsg::Talk, |talk, cx| talk.to_end(cx));
    }

    fn speaks(&mut self, locale: Locale, cx: &mut Cx<ChatMsg>) {
        self.locale = locale.clone();
        self.threads.speaks(locale);
        let draft = self.talk.compose.swap(Default::default());
        *self.talk = talk(&self.locale, &self.letters);
        self.talk.compose.swap(draft);
        self.opens(cx);
        self.shows_picture();
        self.lists();
    }

    /// An answer that is written now cannot go on: its stream went with the line.
    fn away(&mut self, cx: &mut Cx<ChatMsg>) {
        self.away = true;
        if let Some(turn) = &self.turn {
            let number = turn.number;
            self.comes(number, Came::Broke, cx);
        }
        if self.phone.is_some() {
            // What was said waits only for a server that is there.
            self.queued = None;
            self.phones(cx, |phone, cx| phone.away(true, cx));
        }
    }

    fn back(&mut self, cx: &mut Cx<ChatMsg>) {
        self.away = false;
        self.phones(cx, |phone, cx| phone.away(false, cx));
        if matches!(self.flow, Flow::Unknown) {
            self.asks_flows(cx);
        }
        // What was followed went with the line too.
        self.listens(cx);
        self.reviews(cx);
        self.presents(cx);
    }

    fn is(&mut self, me: &Rc<AuthMeResponse>, cx: &mut Cx<ChatMsg>) {
        cx.draw = false;
        if self.runs != sees_runs(me) {
            self.runs = !self.runs;
            self.shows();
            cx.draw = true;
        }
    }

    fn holds(&self) -> bool {
        self.turn.is_some() || self.phone.as_ref().is_some_and(|phone| phone.is_on())
    }

    fn leaves(&mut self, cx: &mut Cx<ChatMsg>) {
        self.phone = None;
        if self.turn.take().is_some() {
            self.saves(cx);
        }
        (self.events, self.stirs) = (None, None);
        let ids: Vec<String> = self.unsent.keys().cloned().collect();
        for id in ids {
            self.forgets_message(&id, cx);
        }
        cx.effects.extend(self.originals.drain().map(|(_, (ticket, _))| Effect::Forget(ticket)));
    }
}
