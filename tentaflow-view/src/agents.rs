// =============================================================================
// File: tentaflow-view/src/agents.rs
// Purpose: What agents do right now: who works, on what, for how long, who asked
//          whom for help, and what one of them waits for. The owner tells about
//          every run with `Put`, and gets `cancel` and `open` with its number.
// =============================================================================

use crate::data::{Tone, Value};
use crate::locale::Locale;
use crate::node::{boxed, icon, text, Kind, Node, On, Place, Str};
use crate::parts::{self, Button, Weight};
use crate::run::{Control, Cx};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mood {
    Idle,
    Listens,
    Thinks,
    Speaks,
}

/// The small face of an agent: two eyes that show what it does.
pub fn eyes<M: 'static>(mood: Mood) -> Node<M> {
    boxed("tv-eyes")
        .attr("aria-hidden", "true")
        .attr("data-mood", match mood {
            Mood::Idle => "idle",
            Mood::Listens => "listens",
            Mood::Thinks => "thinks",
            Mood::Speaks => "speaks",
        })
        .child(boxed("tv-eyes__one"))
        .child(boxed("tv-eyes__one"))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Goes {
    Works,
    /// For a person, or for another agent.
    Waits,
    Done,
    Stopped,
    Failed,
}

impl Goes {
    fn tone(self) -> Tone {
        match self {
            Goes::Works => Tone::Accent,
            Goes::Waits => Tone::Warn,
            Goes::Done => Tone::Good,
            Goes::Stopped => Tone::Plain,
            Goes::Failed => Tone::Bad,
        }
    }

    fn word(self) -> &'static str {
        match self {
            Goes::Works => "agent.works",
            Goes::Waits => "agent.waits",
            Goes::Done => "agent.done",
            Goes::Stopped => "agent.stopped",
            Goes::Failed => "agent.failed",
        }
    }

    pub fn is_over(self) -> bool {
        !matches!(self, Goes::Works | Goes::Waits)
    }
}

/// One agent at one task.
#[derive(Clone, Debug, PartialEq)]
pub struct Run {
    pub id: Str,
    /// The run that asked for this one.
    pub above: Option<Str>,
    pub who: Str,
    pub goes: Goes,
    pub doing: Str,
    pub since: i64,
    pub until: Option<i64>,
    pub tokens: u64,
    /// Somebody else began it, and it cannot be stopped from here.
    pub fixed: bool,
    /// What it did so far, one after another; seen when the run is opened.
    pub steps: Vec<Step>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Step {
    pub tone: Tone,
    /// What kind of a thing it was: `narzędzie`.
    pub kind: Str,
    pub says: Str,
    pub at: i64,
}

#[derive(Clone, Debug, PartialEq)]
pub enum RunsMsg {
    Put(Run),
    Gone(Str),
    /// All of them, in the place of those that were shown.
    Set(Vec<Run>),
    Fold,
    Cancel(Str),
    Open(Str),
    Tick,
}

pub struct Runs {
    locale: Locale,
    runs: Vec<Run>,
    open: bool,
    ticking: bool,
    /// The run whose steps are seen.
    shown: Option<Str>,
}

impl Runs {
    pub fn new(locale: Locale) -> Runs {
        Runs { locale, runs: Vec::new(), open: false, ticking: false, shown: None }
    }

    pub fn open(mut self) -> Runs {
        self.open = true;
        self
    }

    pub fn with(mut self, run: Run) -> Runs {
        self.runs.push(run);
        self
    }

    pub fn is_quiet(&self) -> bool {
        self.runs.iter().all(|run| run.goes.is_over())
    }

    /// Whole seconds, because it is looked at while it grows.
    fn took(&self, run: &Run) -> String {
        let to = run.until.or(self.locale.present()).unwrap_or(run.since);
        let seconds = ((to - run.since) / 1000).max(0);
        match (seconds / 3600, seconds / 60 % 60, seconds % 60) {
            (0, 0, s) => format!("{s}\u{a0}s"),
            (0, m, s) => format!("{m}\u{a0}min {s:02}\u{a0}s"),
            (h, m, _) => format!("{h}\u{a0}h {m:02}\u{a0}min"),
        }
    }

    /// Runs with how deep they lie, each under the one that asked for it.
    fn tree(&self) -> Vec<(usize, &Run)> {
        fn under<'a>(runs: &'a [Run], above: Option<&Str>, deep: usize, all: &mut Vec<(usize, &'a Run)>) {
            for run in runs {
                let is_here = match (&run.above, above) {
                    (Some(own), Some(above)) => own == above,
                    // One whose parent is not known here stands at the top.
                    (Some(own), None) => !runs.iter().any(|other| other.id == *own),
                    (None, above) => above.is_none(),
                };
                if is_here && all.len() <= runs.len() {
                    all.push((deep, run));
                    under(runs, Some(&run.id), deep + 1, all);
                }
            }
        }
        let mut all = Vec::new();
        under(&self.runs, None, 0, &mut all);
        all
    }

    fn head(&self) -> Node<RunsMsg> {
        let l = &self.locale;
        // Somebody who waits matters more than somebody who works.
        let main = self.runs.iter().find(|run| run.goes == Goes::Waits).or_else(|| self.runs.iter().rev().find(|run| run.goes == Goes::Works)).or(self.runs.first());
        let busy = self.runs.iter().filter(|run| !run.goes.is_over()).count();
        let mood = match main.map(|run| run.goes) {
            Some(Goes::Works) => Mood::Thinks,
            Some(Goes::Waits) => Mood::Listens,
            _ => Mood::Idle,
        };
        let says = main.map(|run| if run.doing.is_empty() || run.goes.is_over() { l.t(run.goes.word()).into() } else { run.doing.clone() });
        Node::new(Kind::Button, "tv-runs__head")
            .attr("aria-expanded", if self.open { "true" } else { "false" })
            .child(eyes(mood))
            .maybe(main.map(|run| text("tv-runs__who", run.who.clone())))
            .maybe(says.map(|says| text(if busy > 0 { "tv-runs__doing is-live" } else { "tv-runs__doing" }, says)))
            .maybe(main.map(|run| text("tv-runs__time", self.took(run))))
            .maybe((busy > 1).then(|| text("tv-count", format!("+{}", busy - 1)).attr("title", l.count("agent.others", busy - 1))))
            .child(icon("chevron-down"))
            .sends(On::Press, RunsMsg::Fold)
    }

    fn row(&self, deep: usize, run: &Run) -> Node<RunsMsg> {
        let l = &self.locale;
        let goes = if run.doing.is_empty() || run.goes.is_over() { l.t(run.goes.word()).into() } else { run.doing.clone() };
        let class = format!("tv-run{}{}", if deep > 0 { " is-under" } else { "" }, if run.goes == Goes::Works { " is-live" } else { "" });
        boxed(class)
            .key(run.id.clone())
            .attr("role", "treeitem")
            .attr("aria-level", (deep + 1).to_string())
            .attr("data-tone", run.goes.tone().name())
            .place(Place::Var("--deep", deep.min(6).to_string()))
            .child(boxed("tv-dot"))
            .child(
                Node::new(Kind::Button, "tv-run__who")
                    .attr("title", l.t("agent.open"))
                    .attr_if(!run.steps.is_empty(), "aria-expanded", if self.shown.as_ref() == Some(&run.id) { "true" } else { "false" })
                    .child(text("", run.who.clone()))
                    .sends(On::Press, RunsMsg::Open(run.id.clone())),
            )
            .child(text("tv-run__doing", goes))
            .child(text("tv-run__facts", if run.tokens > 0 { format!("{} · {}", self.took(run), l.count("agent.tokens", run.tokens as usize)) } else { self.took(run) }))
            .child(boxed("tv-run__does").maybe((!run.goes.is_over() && !run.fixed).then(|| Button::new(l.t("files.stop")).icon("stop").bare().small().weight(Weight::Quiet).sends(RunsMsg::Cancel(run.id.clone())))))
    }

    fn steps(&self, deep: usize, run: &Run) -> Node<RunsMsg> {
        let one = |step: &Step| {
            boxed("tv-run__step")
                .attr("data-tone", step.tone.name())
                .child(boxed("tv-dot"))
                .child(text("tv-run__kind", step.kind.clone()))
                .child(text("tv-run__says", step.says.clone()))
                .child(text("tv-run__at", self.locale.day_and_clock(step.at).1))
        };
        boxed("tv-run__steps").key(format!("steps {}", run.id)).place(Place::Var("--deep", deep.min(6).to_string())).all(run.steps.iter().map(one))
    }

    /// The clock goes only while there is something to count.
    fn tick_on(&mut self, cx: &mut Cx<RunsMsg>) {
        if !self.ticking && !self.is_quiet() {
            self.ticking = true;
            cx.after(1000, RunsMsg::Tick);
        }
    }
}

impl Control for Runs {
    type Msg = RunsMsg;

    fn view(&self) -> Node<RunsMsg> {
        if self.runs.is_empty() {
            return boxed("tv-runs is-none");
        }
        boxed(if self.open { "tv-runs is-open" } else { "tv-runs" })
            .child(self.head())
            .child(boxed("tv-runs__fold").child(boxed("tv-runs__in").attr("role", "tree").attr("aria-label", self.locale.t("agent.runs")).all(self.tree().into_iter().flat_map(|(deep, run)| {
                let steps = (self.shown.as_ref() == Some(&run.id) && !run.steps.is_empty()).then(|| self.steps(deep, run));
                std::iter::once(self.row(deep, run)).chain(steps)
            }))))
    }

    fn update(&mut self, message: RunsMsg, cx: &mut Cx<RunsMsg>) {
        match message {
            RunsMsg::Put(run) => match self.runs.iter_mut().find(|own| own.id == run.id) {
                Some(own) => *own = run,
                None => self.runs.push(run),
            },
            RunsMsg::Gone(id) => self.runs.retain(|run| run.id != id),
            RunsMsg::Set(runs) => {
                self.runs = runs;
                self.open &= !self.runs.is_empty();
            }
            RunsMsg::Fold => self.open = !self.open,
            RunsMsg::Cancel(id) => cx.emit("cancel", vec![("id".into(), Value::Text(id))]),
            RunsMsg::Open(id) => {
                self.shown = (self.shown.as_ref() != Some(&id)).then(|| id.clone());
                cx.emit("open", vec![("id".into(), Value::Text(id))]);
            }
            RunsMsg::Tick => self.ticking = false,
        }
        self.tick_on(cx);
    }
}

/// What an agent wants to know, or wants to be allowed.
#[derive(Clone, Debug, PartialEq)]
pub struct Ask {
    pub id: Str,
    pub who: Str,
    pub what: Str,
    /// Answers to choose from; there may be none.
    pub choices: Vec<Str>,
    /// It asks for leave to do this: the name of the tool and what it would do.
    pub leave: Option<Str>,
}

/// Answers to a question about leave, in the order they stand.
pub const LEAVES: [(&str, &str); 4] = [("no", "agent.allow.no"), ("once", "agent.allow.once"), ("run", "agent.allow.run"), ("always", "agent.allow.always")];

/// The question with its answers. `own` is the place for an answer in one's own
/// words, when there is one here.
pub fn asked<M: 'static>(locale: &Locale, ask: &Ask, choose: impl Fn(usize) -> M + Clone + 'static, own: Option<Node<M>>) -> Node<M> {
    let card = boxed("tv-asks")
        .key(ask.id.clone())
        .attr("role", "group")
        .attr("aria-label", ask.what.clone())
        .child(
            boxed("tv-asks__head")
                .child(icon(if ask.leave.is_some() { "shield" } else { "question" }))
                .child(text("tv-asks__title", locale.t(if ask.leave.is_some() { "agent.leave" } else { "agent.asks" })))
                .child(text("tv-asks__who", ask.who.clone())),
        )
        .child(text("tv-asks__what", ask.what.clone()).attr("role", "status"));
    if let Some(what) = &ask.leave {
        let buttons = LEAVES.iter().enumerate().map(|(at, (_, says))| {
            let choose = choose.clone();
            Button::new(locale.t(says)).weight([Weight::Quiet, Weight::Plain, Weight::Plain, Weight::Main][at]).node(move || choose(at))
        });
        return card.child(text("tv-asks__code", what.clone())).child(parts::line(buttons));
    }
    let choices = ask.choices.iter().enumerate().map(|(at, says)| {
        let choose = choose.clone();
        Node::new(Kind::Button, "tv-asks__one").child(text("tv-key", (at + 1).to_string())).child(text("tv-asks__says", says.clone())).on(On::Press, move |_| Some(choose(at)))
    });
    card.maybe((!ask.choices.is_empty()).then(|| boxed("tv-asks__all").all(choices))).maybe(own)
}
