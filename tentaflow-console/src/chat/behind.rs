// =============================================================================
// File: tentaflow-console/src/chat/behind.rs
// Purpose: What agents of a conversation do behind it: who works, who asks the
//          person something, and whether results came that nobody has told yet.
//          It is made of what the server says about every run.
// =============================================================================

use std::collections::HashSet;

use tentaflow_protocol::message_body::AgentRunEvent;
use tentaflow_view::agents::{Ask, Goes, Run, Step};
use tentaflow_view::{Locale, Tone};

/// What one of them waits for.
#[derive(Clone, Debug, PartialEq)]
struct Waits {
    run: String,
    ask: Ask,
}

/// The answer to somebody who asked, for the server.
#[derive(Clone, Debug, PartialEq)]
pub enum Reply {
    Words { run: String, question: String, answer: String },
    Leave { run: String, request: String, decision: &'static str },
}

struct Follows {
    run: Run,
    /// Another agent gave it its task.
    given: bool,
    tool: String,
}

#[derive(Default)]
pub struct Behind {
    runs: Vec<Follows>,
    waits: Vec<Waits>,
    /// Tasks given away and not over, and the answer in which they were given.
    given: HashSet<String>,
    by: Option<u64>,
    /// Something came back that no answer has read yet.
    pub came: bool,
    /// Those that were said to be ready.
    said: HashSet<String>,
}

/// What a screen does about something that happened.
#[derive(Debug, Default, PartialEq)]
pub struct Then {
    /// What the answer that is being written does now.
    pub status: Option<String>,
    /// The model answers without tools.
    pub without_tools: bool,
    /// What was written so far was only a plan.
    pub plan: bool,
    /// Somebody finished: his name.
    pub ready: Option<String>,
}

/// An installed addon is named after its package, with a hash behind it.
fn package(id: &str) -> &str {
    match id.rsplit_once('-') {
        Some((name, hash)) if hash.len() == 8 && hash.bytes().all(|letter| letter.is_ascii_digit() || (b'a'..=b'f').contains(&letter)) => name,
        _ => id,
    }
}

/// The key of a tool without the hash of its addon.
fn key(tool: &str) -> String {
    match tool.split_once('.') {
        Some((addon, name)) => format!("{}.{name}", package(addon)),
        None => tool.to_owned(),
    }
}

/// What people call a tool; one nobody named has only its key.
fn tool(locale: &Locale, name: &str) -> String {
    name.strip_prefix("core.").and_then(|own| locale.find(&format!("tool.{own}"))).map_or_else(|| key(name), str::to_owned)
}

/// A block added in the builder has a name nobody gave it.
fn block(id: &str) -> &str {
    let made = id.strip_prefix("n_").is_some_and(|rest| rest.len() >= 8 && rest.bytes().all(|letter| letter.is_ascii_digit() || letter.is_ascii_lowercase()) && rest.bytes().any(|letter| letter.is_ascii_digit()));
    if made { "" } else { id }
}

fn goes(status: &str) -> Goes {
    match status {
        "completed" => Goes::Done,
        "failed" => Goes::Failed,
        "cancelled" | "interrupted" | "timed_out" => Goes::Stopped,
        "waiting" | "waiting_user" => Goes::Waits,
        _ => Goes::Works,
    }
}

impl Behind {
    /// `answer` is the one being written now.
    pub fn hears(&mut self, locale: &Locale, event: &AgentRunEvent, now: i64, answer: Option<u64>) -> Then {
        let mut then = Then::default();
        if event.kind == "mailbox_ready" {
            self.came = true;
            return then;
        }
        let id = if event.run_id.is_empty() { &event.scope } else { &event.run_id };
        if id.is_empty() {
            return then;
        }
        let at = self.follow(id, event, now);
        self.steps(locale, at, event, now);
        self.runs[at].run.fixed |= event.unmanaged;
        if event.kind == "tools_unavailable" {
            then.without_tools = true;
            return then;
        }
        then.status = says(locale, event);
        match event.kind.as_str() {
            "child_spawned" if !event.run_id.is_empty() => {
                self.given.insert(event.run_id.clone());
                self.by = answer;
                // What the model wrote before it gave the task away was its plan;
                // what it writes next takes its place.
                then.plan = answer.is_some();
            }
            "child_finished" if !event.run_id.is_empty() => {
                // The news that it began can be lost with the line, while it works.
                let known = self.given.remove(&event.run_id);
                let read = known && answer.is_some() && answer == self.by;
                if event.status == "completed" {
                    self.came |= !read;
                    if self.said.insert(event.run_id.clone()) {
                        let who = &self.runs[at].run.who;
                        then.ready = Some(if who.is_empty() { locale.t("agents.unnamed").into() } else { who.to_string() });
                    }
                }
            }
            _ => {}
        }
        then
    }

    fn follow(&mut self, id: &str, event: &AgentRunEvent, now: i64) -> usize {
        if let Some(at) = self.runs.iter().position(|own| *own.run.id == *id) {
            if self.runs[at].run.who.is_empty() {
                self.runs[at].run.who = event.agent.as_str().into();
            }
            return at;
        }
        let run = Run { id: id.into(), above: None, who: event.agent.as_str().into(), goes: Goes::Works, doing: "".into(), since: now, until: None, tokens: 0, fixed: event.unmanaged, steps: Vec::new() };
        self.runs.push(Follows { run, given: false, tool: String::new() });
        self.runs.len() - 1
    }

    fn steps(&mut self, locale: &Locale, at: usize, event: &AgentRunEvent, now: i64) {
        let known_above = event.kind == "child_spawned" && event.scope != event.run_id && self.runs.iter().any(|own| *own.run.id == *event.scope);
        let own = &mut self.runs[at];
        let id = own.run.id.to_string();
        let over = |run: &mut Run, status: &str| {
            run.goes = goes(status);
            run.until = run.goes.is_over().then_some(now);
        };
        match event.kind.as_str() {
            "run_finished" => {
                over(&mut own.run, if goes(&event.status).is_over() { &event.status } else { "completed" });
                own.tool.clear();
                self.waits.retain(|waits| waits.run != id);
                return;
            }
            "child_spawned" => {
                own.given = true;
                if known_above && own.run.above.is_none() {
                    own.run.above = Some(event.scope.as_str().into());
                }
            }
            "child_finished" => over(&mut own.run, if event.status.is_empty() { "completed" } else { &event.status }),
            "tool_call_started" => own.tool = tool(locale, &event.name),
            "tool_call_finished" => own.tool.clear(),
            "user_question" | "permission_request" => {
                own.run.goes = Goes::Waits;
                let who = if own.run.who.is_empty() { locale.t("agents.assistant").into() } else { own.run.who.clone() };
                let ask = match event.kind == "user_question" {
                    true => Ask { id: event.interaction_id.as_str().into(), who, what: event.question.as_str().into(), choices: event.choices.iter().take(4).map(|own| own.as_str().into()).collect(), leave: None },
                    false => {
                        let what = [&*who, locale.t("agents.wants"), &format!("„{}”", tool(locale, &event.tool_name)), locale.t("agents.of"), package(&event.addon_id)].join(" ");
                        Ask { id: event.interaction_id.as_str().into(), who, what: what.into(), choices: Vec::new(), leave: Some(key(&event.tool_name).into()) }
                    }
                };
                self.waits.retain(|waits| waits.ask.id != ask.id);
                self.waits.push(Waits { run: id, ask });
            }
            "interaction_resolved" => {
                self.waits.retain(|waits| *waits.ask.id != *event.interaction_id);
                if own.run.goes == Goes::Waits {
                    own.run.goes = Goes::Works;
                }
            }
            _ => {}
        }
        let own = &mut self.runs[at];
        own.run.doing = match own.tool.is_empty() {
            true => locale.t("agents.thinks").into(),
            false => format!("{} · {}", locale.t("agents.tool"), own.tool).into(),
        };
        own.run.steps.extend(step(locale, event, now));
    }

    /// The first one who waits for the person.
    pub fn asks(&self) -> Option<&Ask> {
        self.waits.first().map(|waits| &waits.ask)
    }

    /// The person answered; whoever asked goes on.
    pub fn answers(&mut self, ask: &str, says: &str) -> Option<Reply> {
        let at = self.waits.iter().position(|waits| *waits.ask.id == *ask)?;
        let Waits { run, ask } = self.waits.remove(at);
        if let Some(own) = self.runs.iter_mut().find(|own| *own.run.id == *run).filter(|own| own.run.goes == Goes::Waits) {
            own.run.goes = Goes::Works;
        }
        Some(match ask.leave {
            None => Reply::Words { run, question: ask.id.to_string(), answer: says.into() },
            Some(_) => {
                let decision = match says {
                    "once" => "allow_once",
                    "run" => "allow_for_run",
                    "always" => "always",
                    _ => "deny",
                };
                Reply::Leave { run, request: ask.id.to_string(), decision }
            }
        })
    }

    pub fn stopped(&mut self, id: &str, now: i64) {
        if let Some(own) = self.runs.iter_mut().find(|own| *own.run.id == *id) {
            (own.run.goes, own.run.until) = (Goes::Stopped, Some(now));
        }
    }

    /// The runs to show. The one that writes the answer is told of beside it, so
    /// there is something to see only while somebody works behind.
    pub fn shown(&self) -> Vec<Run> {
        let busy = self.runs.iter().any(|own| own.given && !own.run.goes.is_over());
        let of = |run: &Run| Run { who: if run.who.is_empty() { "-".into() } else { run.who.clone() }, ..run.clone() };
        if busy { self.runs.iter().filter(|own| own.given).map(|own| of(&own.run)).collect() } else { Vec::new() }
    }

    /// Everything given away is over, and something of it waits to be told.
    pub fn is_ready(&self) -> bool {
        self.came && self.given.is_empty()
    }

    /// An answer that begins now reads whatever came so far.
    pub fn is_read(&mut self) {
        self.came &= !self.given.is_empty();
    }
}

/// One line about what is done right now, for the answer that waits for it.
fn says(locale: &Locale, event: &AgentRunEvent) -> Option<String> {
    Some(match event.kind.as_str() {
        // A number of a turn says nothing to a reader: the model thinks again.
        "iteration_started" => locale.t("agents.thinks").into(),
        "tool_call_started" => format!("{} · {}", locale.t("agents.tool"), tool(locale, &event.name)),
        "child_spawned" => format!("{} · {}", locale.t("agents.child"), event.agent),
        "user_question" => locale.t("agents.question").into(),
        "permission_request" => locale.t("agents.leave").into(),
        "compaction" => locale.t("agents.compact").into(),
        _ => return None,
    })
}

/// The same for the list of what a run did.
fn step(locale: &Locale, event: &AgentRunEvent, at: i64) -> Option<Step> {
    let one = |tone, kind: &'static str, says: String| Some(Step { tone, kind: locale.t(kind).into(), says: says.into(), at });
    let went = |fine: bool| if fine { Tone::Good } else { Tone::Bad };
    match event.kind.as_str() {
        "iteration_started" if event.max > 0 => one(Tone::Accent, "agents.turn", format!("{}/{}", event.n, event.max)),
        "iteration_started" => one(Tone::Accent, "agents.turn", event.n.to_string()),
        "tool_call_started" => one(Tone::Accent, "agents.tool", tool(locale, &event.name)),
        "tool_call_finished" => one(went(event.status == "ok"), "agents.tool", format!("{} · {}", tool(locale, &event.name), event.status)),
        "compaction" => one(Tone::Info, "agents.compact", block(&event.node_id).into()),
        "tools_unavailable" => one(Tone::Warn, "agents.without", block(&event.node_id).into()),
        "router_decision" => one(Tone::Info, "agents.router", format!("{} - {}", event.selected, event.reason)),
        "child_spawned" => one(Tone::Accent, "agents.child", event.agent.clone()),
        "child_finished" => one(if event.status == "completed" { Tone::Good } else { Tone::Warn }, "agents.child", locale.t(match goes(&event.status) {
            Goes::Done => "agent.done",
            Goes::Failed => "agent.failed",
            Goes::Stopped => "agent.stopped",
            Goes::Waits => "agent.waits",
            Goes::Works => "agent.works",
        }).into()),
        "user_question" => one(Tone::Warn, "agents.question", event.question.clone()),
        "permission_request" => one(Tone::Warn, "agents.leave", tool(locale, &event.tool_name)),
        "interaction_resolved" => one(Tone::Info, "agents.resolved", event.outcome.clone()),
        "node_started" => one(Tone::Accent, "agents.node", if event.node_type.is_empty() { block(&event.node_id).into() } else { event.node_type.clone() }),
        "node_finished" => one(if event.status == "error" { Tone::Bad } else { Tone::Good }, "agents.node", [block(&event.node_id), event.status.as_str()].into_iter().filter(|one| !one.is_empty()).collect::<Vec<_>>().join(" · ")),
        _ => None,
    }
}
