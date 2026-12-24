// ===== File: flow_engine/step_trial.rs - a trial run that stops before every block =====
//
// The run is a real one: it writes, sends and calls as any other. What it has on
// top is a person who lets the blocks go one by one and reads what each of them
// was given and handed on. That content lives in this process and in the window
// of the person only: it is never stored. A trial nobody goes on with ends by
// itself, and so does one whose window went away.

use std::collections::HashMap;
use std::sync::{Arc, LazyLock};
use std::time::{Duration, Instant};

use parking_lot::Mutex;
use serde_json::Value;
use tokio::sync::{mpsc, oneshot};
use tokio_util::sync::CancellationToken;

use crate::flow_engine::types::FlowNode;

/// How long a trial waits before one block.
pub const LONGEST_PAUSE: Duration = Duration::from_secs(30 * 60);
/// What a run ends with when nobody went on with it for that long.
pub(crate) const FORGOTTEN: &str = "flow.trial_forgotten: nobody went on with the trial";
/// A preview is read by a person, in a window.
const PREVIEW_BYTES: usize = 64 * 1024;

/// The trials of this process by the id of their run.
static TRIALS: LazyLock<Mutex<HashMap<String, Arc<StepTrial>>>> = LazyLock::new(Mutex::default);

/// What a block does outside the run, told before it is let go.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Effect {
    Sends,
    Writes,
    Calls,
    /// It starts other steps, and those may do any of the above.
    Runs,
    /// A block this list does not know, one of an addon among them.
    Unknown,
}

impl Effect {
    pub fn as_str(self) -> &'static str {
        match self {
            Effect::Sends => "sends",
            Effect::Writes => "writes",
            Effect::Calls => "calls",
            Effect::Runs => "runs",
            Effect::Unknown => "unknown",
        }
    }

    /// `None` is a block that only reads, counts or asks a model. A type missing
    /// here is `Unknown`, so a new block is never called harmless by omission.
    pub fn of(node: &FlowNode) -> Option<Self> {
        let set = |key: &str| node.config.get(key).and_then(Value::as_str);
        match node.node_type.as_str() {
            "bus_publish" | "camera_alert" | "send_email" => Some(Effect::Sends),
            "external_service" => Some(Effect::Calls),
            "file" if set("action") == Some("write") => Some(Effect::Writes),
            "vector" if set("op") == Some("search") => None,
            "memory" if set("mode") != Some("store") => None,
            "vector" | "memory" | "store" | "persist_turn" | "document_create"
            | "tentagraf_build" => Some(Effect::Writes),
            "agent" | "spawn" | "subflow" | "loop" | "map" | "tool_exec" | "exec_command"
            | "delegate_cli" | "patch_review" => Some(Effect::Runs),
            "trigger"
            | "bus_consume"
            | "bus_transform"
            | "hl7_message"
            | "data_watch"
            | "fhir_resource"
            | "file"
            | "on_subagent_complete"
            | "output"
            | "flow_result"
            | "activity_result"
            | "combine"
            | "condition"
            | "pii_filter"
            | "data_protection"
            | "llm"
            | "stt"
            | "tts"
            | "tts_clean"
            | "sentence_buffer"
            | "embeddings"
            | "reranker"
            | "embed_chunks"
            | "chunk"
            | "vision_llm"
            | "vision_ocr"
            | "vision_classify"
            | "vision_parse"
            | "vision_parse_pages"
            | "document_parse"
            | "document_router"
            | "document_merge"
            | "text_extract"
            | "pdf_rasterize"
            | "excel_extract"
            | "word_extract"
            | "pptx_extract"
            | "page_detect"
            | "page_detect_pages"
            | "table_structure"
            | "graphic_elements"
            | "ocr"
            | "ocr_pages"
            | "platform_switch"
            | "camera_verdict"
            | "agent_context"
            | "agent_router"
            | "workspace_context"
            | "session_context"
            | "speaker_context"
            | "conversation_history"
            | "compact_context"
            | "knowledge_search"
            | "rag_subqueries"
            | "rag_followup"
            | "rag_query_seed"
            | "rag_accumulate"
            | "rag_finalize"
            | "tentagraf_openie"
            | "ask_user"
            | "await_subagents"
            | "subagent_status"
            | "interval"
            | "critic_gate"
            | "task_gate" => None,
            _ => Some(Effect::Unknown),
        }
    }
}

/// One side of a block as its author sees it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Preview {
    Text {
        text: String,
        cut: bool,
    },
    /// The run read private documents: their content stays out of every preview.
    Hidden,
}

impl Preview {
    pub(crate) fn of(mut text: String) -> Self {
        let end = text.floor_char_boundary(PREVIEW_BYTES);
        let cut = end < text.len();
        text.truncate(end);
        Preview::Text { text, cut }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StepState {
    /// The run stands before the block until it is let go.
    Waiting,
    Done,
    Failed,
    Skipped,
}

impl StepState {
    pub fn as_str(self) -> &'static str {
        match self {
            StepState::Waiting => "waiting",
            StepState::Done => "ok",
            StepState::Failed => "error",
            StepState::Skipped => "skipped",
        }
    }
}

/// Where a trial stands, for the window of its author.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StepReport {
    pub node_id: String,
    /// The other blocks of a repeated part, which runs as one step.
    pub together: Vec<String>,
    pub state: StepState,
    pub effect: Option<Effect>,
    pub input: Option<Preview>,
    pub output: Option<Preview>,
}

/// What the author of a trial asks for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Command {
    /// Let this block go and stop before the one after it. It names the block
    /// so that a second click never lets go of a block nobody has seen.
    Next {
        node_id: String,
    },
    /// Run to the end without stopping.
    Finish,
    Stop,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CommandError {
    /// No such trial, or not this person's: which of the two is not said.
    NotFound,
    /// The trial does not wait before the block that was named.
    NotWaiting,
}

/// Why a trial that waited did not go on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Ended {
    Cancelled,
    Forgotten,
}

enum Pace {
    Running,
    Waiting {
        node_id: String,
        go: oneshot::Sender<()>,
    },
    /// The rest runs without stopping.
    Free,
}

pub struct StepTrial {
    owner: String,
    cancel: CancellationToken,
    /// Emptied when the trial closes, which is how its reader learns of the end.
    reports: Mutex<Option<mpsc::Sender<StepReport>>>,
    pace: Mutex<Pace>,
}

/// Keeps a trial open for commands; closing it is dropping this.
pub struct OpenTrial {
    run_id: String,
    pub trial: Arc<StepTrial>,
}

impl Drop for OpenTrial {
    fn drop(&mut self) {
        TRIALS.lock().remove(&self.run_id);
        self.trial.reports.lock().take();
    }
}

/// Opens the trial of the run `run_id`, steered by `owner` alone. `cancel` is
/// what stops the run.
pub fn open(
    run_id: &str,
    owner: &str,
    cancel: CancellationToken,
) -> (OpenTrial, mpsc::Receiver<StepReport>) {
    let (reports, received) = mpsc::channel(16);
    let trial = Arc::new(StepTrial {
        owner: owner.to_owned(),
        cancel,
        reports: Mutex::new(Some(reports)),
        pace: Mutex::new(Pace::Running),
    });
    TRIALS.lock().insert(run_id.to_owned(), trial.clone());
    let run_id = run_id.to_owned();
    (OpenTrial { run_id, trial }, received)
}

/// Passes a command of `user` to the trial of the run `run_id`.
pub fn command(run_id: &str, user: &str, command: Command) -> Result<(), CommandError> {
    let trial = TRIALS.lock().get(run_id).cloned();
    let trial = trial
        .filter(|trial| trial.owner == user)
        .ok_or(CommandError::NotFound)?;
    trial.obey(command)
}

impl StepTrial {
    fn obey(&self, command: Command) -> Result<(), CommandError> {
        let mut pace = self.pace.lock();
        let next = match command {
            Command::Stop => {
                self.cancel.cancel();
                return Ok(());
            }
            Command::Finish => Pace::Free,
            Command::Next { node_id } => match &*pace {
                Pace::Waiting { node_id: at, .. } if *at == node_id => Pace::Running,
                _ => return Err(CommandError::NotWaiting),
            },
        };
        if let Pace::Waiting { go, .. } = std::mem::replace(&mut *pace, next) {
            // The other end is gone only when the run has just ended.
            let _ = go.send(());
        }
        Ok(())
    }

    /// Whether the blocks go one at a time; a run let go to its end takes its
    /// branches side by side again.
    pub(crate) fn one_by_one(&self) -> bool {
        !matches!(*self.pace.lock(), Pace::Free)
    }

    /// Waits until the author lets the block go. Returns how long that took,
    /// which is not time of the run.
    pub(crate) async fn before(
        &self,
        report: StepReport,
        cancel: &CancellationToken,
    ) -> Result<Duration, Ended> {
        let since = Instant::now();
        let going = {
            let mut pace = self.pace.lock();
            if matches!(*pace, Pace::Free) {
                return Ok(Duration::ZERO);
            }
            let (go, going) = oneshot::channel();
            let node_id = report.node_id.clone();
            *pace = Pace::Waiting { node_id, go };
            going
        };
        self.tell(report).await;
        tokio::select! {
            biased;
            _ = cancel.cancelled() => Err(Ended::Cancelled),
            // `go` lives in the pace of this trial, so it is sent and never dropped.
            _ = going => Ok(since.elapsed()),
            _ = tokio::time::sleep(LONGEST_PAUSE) => Err(Ended::Forgotten),
        }
    }

    /// A window that went away reads no reports; the run learns that from its
    /// cancel token.
    pub(crate) async fn tell(&self, report: StepReport) {
        let reports = self.reports.lock().clone();
        if let Some(reports) = reports {
            let _ = reports.send(report).await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::flow_engine::cache::CompiledFlow;
    use crate::flow_engine::dispatcher::build_registry_for_test;
    use crate::flow_engine::envelope::{FlowEnvelope, FlowExecutionOutcome, FlowValue};
    use crate::flow_engine::executor::execute_blocking;
    use crate::flow_engine::node_adapter::test_support::stub_ctx;
    use serde_json::json;
    use tokio::task::JoinHandle;

    /// Start, a condition that lets "go" through, and a block on each of its branches.
    /// The empty flow id keeps the run out of the database.
    fn start(
        run_id: &str,
        private: bool,
    ) -> (
        OpenTrial,
        mpsc::Receiver<StepReport>,
        JoinHandle<FlowExecutionOutcome>,
    ) {
        let graph = json!({
            "nodes": [
                {"id": "t", "type": "trigger"},
                {"id": "ask", "type": "condition",
                 "config": {"field": "input", "operator": "equals", "value": "go"}},
                {"id": "yes", "type": "combine"},
                {"id": "no", "type": "combine"}
            ],
            "edges": [
                {"from": "t", "to": "ask", "from_port": "text", "to_port": "in"},
                {"from": "ask", "to": "yes", "from_port": "true", "to_port": "in"},
                {"from": "ask", "to": "no", "from_port": "false", "to_port": "in"}
            ]
        });
        let registry = Arc::new(build_registry_for_test());
        let compiled = CompiledFlow::from_json("", &graph.to_string(), &registry).unwrap();
        let mut ctx = stub_ctx();
        if private {
            ctx.settle.protect_documents();
        }
        let (open, steps) = open(run_id, "author", ctx.cancel_token.clone());
        ctx.trial = Some(open.trial.clone());
        let input = FlowEnvelope::with_payload(FlowValue::Text("go".into()));
        let db = crate::db::init(std::path::Path::new(":memory:")).unwrap();
        let run = tokio::spawn(async move {
            let run = execute_blocking(db, Arc::new(compiled), input, ctx, registry);
            run.await.unwrap()
        });
        (open, steps, run)
    }

    fn next(node_id: &str) -> Command {
        Command::Next {
            node_id: node_id.into(),
        }
    }

    async fn seen(steps: &mut mpsc::Receiver<StepReport>) -> (String, StepState) {
        let step = steps.recv().await.unwrap();
        (step.node_id, step.state)
    }

    #[tokio::test]
    async fn each_block_waits_for_its_author_and_shows_both_sides() {
        let (_open, mut steps, run) = start("trial-steps", false);
        let go = || Preview::of("go".into());

        assert_eq!(seen(&mut steps).await, ("t".into(), StepState::Done));
        let waiting = steps.recv().await.unwrap();
        assert_eq!(
            (&*waiting.node_id, waiting.state),
            ("ask", StepState::Waiting)
        );
        assert_eq!((waiting.input, waiting.output), (Some(go()), None));
        assert_eq!(
            command("trial-steps", "somebody else", next("ask")),
            Err(CommandError::NotFound)
        );
        // A second click names the block before, which is behind already.
        assert_eq!(
            command("trial-steps", "author", next("t")),
            Err(CommandError::NotWaiting)
        );
        assert!(steps.try_recv().is_err(), "nothing goes on by itself");

        command("trial-steps", "author", next("ask")).unwrap();
        let done = steps.recv().await.unwrap();
        assert_eq!((&*done.node_id, done.state), ("ask", StepState::Done));
        assert_eq!((done.input, done.output), (Some(go()), Some(go())));
        assert_eq!(seen(&mut steps).await, ("no".into(), StepState::Skipped));
        assert_eq!(seen(&mut steps).await, ("yes".into(), StepState::Waiting));

        command("trial-steps", "author", Command::Finish).unwrap();
        assert_eq!(seen(&mut steps).await, ("yes".into(), StepState::Done));
        let outcome = run.await.unwrap();
        assert_eq!(outcome.error, None);
        assert_eq!(outcome.final_envelope.payload.as_text(), Some("go"));
    }

    #[tokio::test]
    async fn a_stopped_trial_runs_nothing_more_and_a_closed_one_takes_no_command() {
        let (open, mut steps, run) = start("trial-stop", false);
        seen(&mut steps).await;
        seen(&mut steps).await;
        command("trial-stop", "author", Command::Stop).unwrap();
        let outcome = run.await.unwrap();
        assert_eq!(outcome.error.as_deref(), Some("cancelled"));
        assert_eq!(outcome.trace.len(), 1, "only the start ran");
        drop(open);
        assert_eq!(
            command("trial-stop", "author", Command::Finish),
            Err(CommandError::NotFound)
        );
        assert!(steps.recv().await.is_none(), "the window learns of the end");
    }

    #[tokio::test(start_paused = true)]
    async fn a_forgotten_trial_ends_by_itself() {
        let (_open, mut steps, run) = start("trial-forgotten", false);
        seen(&mut steps).await;
        seen(&mut steps).await;
        let since = tokio::time::Instant::now();
        assert_eq!(run.await.unwrap().error.as_deref(), Some(FORGOTTEN));
        assert!(since.elapsed() >= LONGEST_PAUSE);
    }

    #[tokio::test]
    async fn a_run_over_private_documents_shows_no_content() {
        let (_open, mut steps, _run) = start("trial-private", true);
        let start = steps.recv().await.unwrap();
        assert_eq!(
            (start.input, start.output),
            (Some(Preview::Hidden), Some(Preview::Hidden))
        );
    }

    #[test]
    fn a_block_says_what_it_does_outside_the_run() {
        let effect = |kind: &str, config: Value| {
            let node = json!({"id": "n", "type": kind, "config": config});
            Effect::of(&serde_json::from_value(node).unwrap())
        };
        assert_eq!(effect("vector", json!({"op": "search"})), None);
        assert_eq!(
            effect("vector", json!({"op": "upsert"})),
            Some(Effect::Writes)
        );
        assert_eq!(effect("addon.mail.send", json!({})), Some(Effect::Unknown));
        for kind in build_registry_for_test().node_types() {
            assert_ne!(effect(kind, json!({})), Some(Effect::Unknown), "{kind}");
        }
    }
}
