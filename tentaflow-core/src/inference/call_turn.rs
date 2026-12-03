// ===== File: inference/call_turn.rs - whether a model call is still waiting for its engine or already runs =====
//
// A block's per-call timer starts when the block sends the call, but an engine
// that runs one generation at a time (the MLX bridge) keeps the next call
// waiting until the running one ends. A call that timed out while it still
// waited has said nothing about its own input; one that timed out after it
// started has. The caller opens a turn around the call, the engine marks it
// queued when the call joins its queue and started when generation begins,
// and the caller reads it once its timer fired.
//
// The turn travels as a task-local, so an engine reached through a spawned
// task never sees it and the turn stays `unknown` - which the caller treats
// exactly like a call that started.
//
// Example:
//   let turn = CallTurn::new();
//   let result = call_turn::scope(turn.clone(), engine_call).await;
//   if turn.still_queued() { /* the engine never took the call */ }

use std::future::Future;
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::Arc;

const UNKNOWN: u8 = 0;
const QUEUED: u8 = 1;
const STARTED: u8 = 2;

/// Where one model call is on its way through the engine.
#[derive(Debug, Default)]
pub struct CallTurn {
    state: AtomicU8,
}

impl CallTurn {
    pub fn new() -> Arc<Self> {
        Arc::new(Self::default())
    }

    /// The call joined the engine's queue. A call that already started stays
    /// started.
    pub fn mark_queued(&self) {
        let _ = self
            .state
            .compare_exchange(UNKNOWN, QUEUED, Ordering::AcqRel, Ordering::Acquire);
    }

    /// The engine took the call and is about to compute it.
    pub fn mark_started(&self) {
        self.state.store(STARTED, Ordering::Release);
    }

    /// The call is in the engine's queue and has not started.
    pub fn still_queued(&self) -> bool {
        self.state.load(Ordering::Acquire) == QUEUED
    }
}

tokio::task_local! {
    static TURN: Arc<CallTurn>;
}

/// Runs `call` with `turn` visible to the engine it reaches.
pub async fn scope<F: Future>(turn: Arc<CallTurn>, call: F) -> F::Output {
    TURN.scope(turn, call).await
}

/// The turn of the call this task runs, if its caller opened one.
pub fn current() -> Option<Arc<CallTurn>> {
    TURN.try_with(Arc::clone).ok()
}

#[cfg(test)]
mod tests {
    use super::{current, scope, CallTurn};

    #[tokio::test]
    async fn an_engine_inside_the_scope_reports_to_the_caller() {
        let turn = CallTurn::new();
        assert!(current().is_none(), "no turn outside a scope");
        scope(turn.clone(), async {
            current().expect("the caller's turn").mark_queued();
        })
        .await;
        assert!(turn.still_queued());
        scope(turn.clone(), async {
            let engine_turn = current().expect("the caller's turn");
            engine_turn.mark_started();
            engine_turn.mark_queued();
        })
        .await;
        assert!(!turn.still_queued(), "a started call never goes back to the queue");
    }
}
