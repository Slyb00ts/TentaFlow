// =============================================================================
// File: sdk-runtime/apply-transaction.js - all-or-nothing commit of a panel update
// Purpose: a shell or an atomic Batch (§5.3) is applied in two phases. The
//          apply phase changes only what a rollback can put back: every owner
//          of state saves it once before its first change (`journal`), new
//          DOM is built detached, and whatever reaches outside (DOM swaps,
//          collab requests, commands, stylesheet rules) is queued (`defer`).
//          An error a subscriber loop would only log aborts the apply
//          (`rethrowInCommit`). A failed apply restores everything saved,
//          newest first, and drops the queue; a successful one runs the queue
//          in order (`flush`), and an effect that throws there is reported to
//          the caller, which cannot roll back any more and resyncs.
// Example: const tx = runCommit(() => apply(members));
//          if (tx.error) { tx.rollback(); resync(); } else tx.flush();
// =============================================================================

let active = null;

/// True while an apply phase runs (not while it is rolled back).
export function inCommit() {
  return active !== null && !active.discarding;
}

/// True during an apply phase and during its rollback: `defer` then queues
/// or drops, never runs at once.
export function inTransaction() {
  return active !== null;
}

/// Saves `owner`'s state once per commit: `save()` runs before the owner's
/// first change and returns the function that puts that state back.
export function journal(owner, save) {
  if (!inCommit() || active.saved.has(owner)) return;
  active.saved.set(owner, save());
}

/// Per-commit working data of `owner` (`create()` makes it on first use);
/// null outside an apply phase. It is dropped with the commit.
export function commitScope(owner, create) {
  if (!inCommit()) return null;
  let scope = active.scopes.get(owner);
  if (scope === undefined) {
    scope = create();
    active.scopes.set(owner, scope);
  }
  return scope;
}

/// Undo of something the apply phase built (detached DOM it rendered).
export function onRollback(undo) {
  if (inCommit()) active.undo.push(undo);
}

/// An effect outside the transaction's state: queued during an apply phase
/// and run after it committed, dropped by a rollback; run at once outside.
/// For a complete visual projection, `paintTarget` lets the last paint in
/// this commit supersede earlier ones at their original positions. Slot
/// ownership, mounting, disposal and incremental operations stay ordered.
export function defer(effect, paintTarget) {
  if (active === null) {
    effect();
    return;
  }
  if (active.discarding) return;
  if (paintTarget) {
    const paints = commitScope(defer, () => new Map());
    const previous = paints.get(paintTarget);
    if (previous !== undefined) active.effects[previous] = null;
    paints.set(paintTarget, active.effects.length);
  }
  active.effects.push(effect);
}

/// For a catch block that logs and goes on: inside a commit the error is the
/// commit's, so it is thrown on instead of being lost in a log line.
export function rethrowInCommit(error) {
  if (inCommit()) throw error;
}

/// Runs `fn` as the apply phase of one commit. Returns `{ error, rollback,
/// flush }`: `error` is null when everything applied; `rollback()` restores
/// what the commit changed and drops its effects; `flush()` runs them all and
/// returns the first error one of them threw (null when none did).
/// Commits do not nest: the caller queues a commit that arrives meanwhile.
export function runCommit(fn) {
  if (active !== null) throw new Error('runCommit: a commit is already running');
  const tx = { saved: new Map(), undo: [], effects: [], scopes: new Map(), discarding: false };
  active = tx;
  let error = null;
  try {
    fn();
  } catch (e) {
    error = e;
  } finally {
    active = null;
  }
  return {
    error,
    rollback() {
      const steps = [...tx.saved.values(), ...tx.undo].reverse();
      tx.saved.clear();
      tx.undo = [];
      tx.effects = [];
      tx.scopes.clear();
      // Restores notify subscribers; whatever they would queue belongs to
      // the commit being dropped.
      tx.discarding = true;
      active = tx;
      try {
        for (const restore of steps) {
          try {
            restore();
          } catch (e) {
            // eslint-disable-next-line no-console
            console.error('[apply-transaction] restore failed:', e && e.message);
          }
        }
      } finally {
        active = null;
      }
    },
    flush() {
      const effects = tx.effects;
      tx.effects = [];
      tx.scopes.clear();
      let failure = null;
      for (const effect of effects) {
        if (effect === null) continue;
        try {
          effect();
        } catch (e) {
          // eslint-disable-next-line no-console
          console.error('[apply-transaction] effect failed:', e && e.message);
          failure ??= e;
        }
      }
      return failure;
    },
  };
}
