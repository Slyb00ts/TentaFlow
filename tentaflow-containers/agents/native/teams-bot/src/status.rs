// ===== File: status.rs - the bot's state shown on its own camera =====
//
// Participants see the bot only through its video tile, so the tile says what
// the bot is doing: waiting, hearing someone, working on an answer (and which
// flow block is running) or speaking. Two sources feed it: the capture loop
// knows whether speech is being heard, the turn worker knows the turn's phase.
// The turn wins: "thinking" stays up while someone keeps talking over it.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

use tokio::sync::watch;

use crate::quic_server::PageSlot;

// The page belongs to Teams. Send only a gesture identifier, never the
// participant transcript, and only after Core has authorized a spoken reply.
pub fn requested_gesture(text: &str) -> &'static str {
    let lower = text.to_lowercase();
    let mut previous = "";
    for word in lower
        .split(|c: char| !c.is_alphabetic() && c != '\'')
        .filter(|s| !s.is_empty())
    {
        if previous != "nie" && previous != "don't" {
            match word {
                "zatańcz" | "zatańczyć" | "tańcz" | "zatańczysz" | "dance" => return "dance",
                "zaśmiej" | "roześmiej" | "śmiej" | "laugh" => return "laugh",
                "zezłość" | "zdenerwuj" | "wkurz" | "złość" | "angry" => return "angry",
                "uśmiechnij" | "smile" => return "smile",
                "zdziw" | "zaskoczenie" | "surprised" => return "surprise",
                "przestań" | "stop" | "wystarczy" => return "stop",
                _ => {}
            }
        }
        previous = word;
    }
    ""
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TurnPhase {
    /// The segment is on its way to Core; `step` is the flow block running.
    Working {
        step: String,
    },
    Speaking {
        gesture: &'static str,
    },
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct Inputs {
    hearing: bool,
    /// Phase of turn `turn` - a later turn replaces it, so a stale reset of an
    /// earlier turn never clears the current one.
    phase: Option<(u64, TurnPhase)>,
}

#[derive(Clone)]
pub struct BotStatus {
    tx: Arc<watch::Sender<Inputs>>,
    next_turn: Arc<AtomicU64>,
}

impl BotStatus {
    /// Starts the task that pushes every change into the page. `lang` picks
    /// the labels; the page has Polish and English.
    pub fn start(page_slot: PageSlot, lang: String) -> Self {
        let (tx, mut rx) = watch::channel(Inputs::default());
        tokio::spawn(async move {
            while rx.changed().await.is_ok() {
                let inputs = rx.borrow_and_update().clone();
                let (state, detail) = match &inputs.phase {
                    Some((_, TurnPhase::Working { step })) => ("think", step.as_str()),
                    Some((_, TurnPhase::Speaking { gesture })) => ("speak", *gesture),
                    None if inputs.hearing => ("listen", ""),
                    None => ("idle", ""),
                };
                let page = page_slot.lock().await.clone();
                let Some(page) = page else { continue };
                let turn = inputs.phase.as_ref().map(|(id, _)| *id);
                let call = format!(
                    "window.__tentaflowSetStatus && window.__tentaflowSetStatus({}, {}, {}, {})",
                    serde_json::Value::from(state),
                    serde_json::Value::from(detail),
                    serde_json::Value::from(lang.as_str()),
                    serde_json::Value::from(turn),
                );
                if let Err(e) = page.evaluate(call).await {
                    tracing::debug!("status push failed: {}", e);
                }
            }
        });
        Self {
            tx: Arc::new(tx),
            next_turn: Arc::new(AtomicU64::new(1)),
        }
    }

    pub fn set_hearing(&self, hearing: bool) {
        self.tx.send_if_modified(|i| {
            let changed = i.hearing != hearing;
            i.hearing = hearing;
            changed
        });
    }

    /// Opens a turn and returns its id for the later phase changes.
    pub fn begin_turn(&self) -> u64 {
        let turn = self.next_turn.fetch_add(1, Ordering::Relaxed);
        self.set_phase(
            turn,
            TurnPhase::Working {
                step: String::new(),
            },
        );
        turn
    }

    pub fn set_phase(&self, turn: u64, phase: TurnPhase) {
        self.tx.send_if_modified(|i| {
            if matches!(i.phase, Some((current, _)) if current > turn) {
                return false;
            }
            let next = Some((turn, phase));
            let changed = i.phase != next;
            i.phase = next;
            changed
        });
    }

    /// Ends turn `turn`, unless a later one already took over.
    pub fn end_turn(&self, turn: u64) {
        self.tx.send_if_modified(|i| match i.phase {
            Some((current, _)) if current == turn => {
                i.phase = None;
                true
            }
            _ => false,
        });
    }
}
