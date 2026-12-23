// =============================================================================
// File: modules/org-structure/edit-draft.js
// Description: The draft of the structure editor: the changes an administrator
//   has made, kept as a list of operations (edit-ops.js) until they are saved
//   ALL in one `orgBatchRequest` - one transaction, nothing half-saved.
//
//   The chart shows the draft, not the database: after every change the whole
//   list runs on the server as a DRY RUN and the structure it answers with is
//   the preview. A change a rule of the structure refuses is not kept.
//
//   Ids. What the draft creates has no real id until it is saved, and every dry
//   run makes new ones, so a creating operation carries a "tmp:" id and the
//   preview is rewritten to use it: a card keeps its id from one preview to the
//   next, and an action taken on it is already in the draft's own terms.
//
//   Undo is a list of the earlier drafts, each with the words for what was done.
//   The draft is stored per administrator after every change, so closing the
//   browser loses nothing.
// =============================================================================

import { addOp, withDay, withoutOp } from '/js/modules/org-structure/edit-ops.js';

/** A rule of the structure refused: `code` is the stable name (`OrgOpError.code`). */
class OrgWriteError extends Error {
  constructor(error) {
    super(error?.message ?? 'write refused');
    this.name = 'OrgWriteError';
    this.code = error?.code ?? 'internal';
    this.field = error?.field ?? null;
    this.entityId = error?.id ?? null;
    this.date = error?.date ?? null;
  }
}

const MAX_UNDO = 100;
const STORE_MS = 400;

/** The dry run's ids for what the draft creates, replaced by the temporary ones everywhere they appear. */
function withTempIds(value, renames) {
  if (!renames.size) return value;
  const walk = (x) => {
    if (typeof x === 'string') return renames.get(x) ?? x;
    if (Array.isArray(x)) return x.map(walk);
    if (x && typeof x === 'object') return Object.fromEntries(Object.entries(x).map(([k, v]) => [k, walk(v)]));
    return x;
  };
  return walk(value);
}

/**
 * @param {object} deps
 * @param {(kind: string, payload: object) => Promise<object>} deps.send the transport (`ApiBinary.one`)
 * @param {string} deps.day the day the changes take effect
 * @param {object | null} [deps.plan] the planned reorganization being edited: `{ id, name, effectiveDate }`
 */
export function createDraft({ send, day, plan = null }) {
  // Everything in a plan happens on its day, so only a draft without one may write into the past.
  const past = !plan;
  let ops = [];
  let steps = [];
  let future = [];
  let preview = null;
  // Changes wait for each other: the next one is built on the preview of the one before.
  let queue = Promise.resolve();
  let storing = 0;
  let closed = false;

  const store = () => send('orgDraftSaveRequest', { payload: ops.length ? JSON.stringify({ ops, plan }) : null }).catch(() => {});

  function storeSoon() {
    clearTimeout(storing);
    storing = setTimeout(store, STORE_MS);
  }

  /** Runs `list` as a dry run; answers what it leaves and which operations were refused. */
  async function dryRun(list) {
    if (!list.length) return { preview: null, refused: [] };
    const answer = await send('orgBatchRequest', { ops: list, dryRun: true });
    if (answer.error) throw new OrgWriteError(answer.error);
    const results = answer.results ?? [];
    const renames = new Map(results.filter((r) => r.tempId && r.createdId).map((r) => [r.createdId, r.tempId]));
    return { preview: withTempIds(answer.preview, renames), refused: results.filter((r) => !r.ok) };
  }

  function enqueue(work) {
    const run = queue.then(work);
    queue = run.catch(() => {});
    return run;
  }

  async function replace(list) {
    const next = await dryRun(list);
    ops = list;
    preview = next.preview;
    storeSoon();
  }

  return {
    get ops() { return ops; },
    get day() { return day; },
    get plan() { return plan; },
    get preview() { return preview; },
    get undoLabel() { return steps[steps.length - 1]?.label ?? null; },
    get redoLabel() { return future[future.length - 1]?.label ?? null; },

    /**
     * Adds the operations `build()` makes from the current preview. A change the structure refuses leaves the
     * draft as it was and is thrown as `OrgWriteError`. With `fresh` they take the place of the whole draft, which
     * undo brings back. Resolves with whether anything was added.
     */
    change(label, build, { fresh = false } = {}) {
      return enqueue(async () => {
        const list = build();
        if (!list.length || closed) return false;
        let next = fresh ? [] : ops;
        for (const op of list) next = addOp(next, withDay(op, day, { past }));
        const answer = await dryRun(next);
        if (answer.refused.length) throw new OrgWriteError(answer.refused[0].error);
        steps.push({ ops, label });
        if (steps.length > MAX_UNDO) steps.shift();
        future = [];
        ops = next;
        preview = answer.preview;
        storeSoon();
        return true;
      });
    },

    undo() {
      return enqueue(async () => {
        const step = steps.pop();
        if (!step) return;
        future.push({ ops, label: step.label });
        await replace(step.ops);
      });
    },

    redo() {
      return enqueue(async () => {
        const step = future.pop();
        if (!step) return;
        steps.push({ ops, label: step.label });
        await replace(step.ops);
      });
    },

    /**
     * Takes a stored draft or the operations of a plan. The structure may have changed since: what no longer fits
     * it is left out. Resolves with the number of operations left out.
     */
    load(list) {
      return enqueue(async () => {
        let kept = list.map((op) => withDay(op, day, { past }));
        for (;;) {
          const answer = await dryRun(kept);
          if (!answer.refused.length) {
            ops = kept;
            preview = answer.preview;
            return list.length - kept.length;
          }
          kept = withoutOp(kept, answer.refused[0].index);
        }
      });
    },

    /** The same changes again on the structure somebody else has just changed. */
    refresh() {
      return enqueue(async () => { if (ops.length) await replace(ops); });
    },

    /** The operations as they would be on another day. */
    opsOn(from) { return ops.map((op) => withDay(op, from, { base: day, past })); },

    /** Saves everything in ONE batch from `from` on. A refusal is thrown and nothing is written. */
    save(from) {
      return enqueue(async () => {
        const answer = await send('orgBatchRequest', { ops: this.opsOn(from), dryRun: false });
        if (answer.applied) return;
        throw new OrgWriteError(answer.error ?? answer.results?.find((r) => !r.ok)?.error);
      });
    },

    /** Ends the work; `keep` leaves the stored draft to come back to. */
    async close({ keep = false } = {}) {
      closed = true;
      clearTimeout(storing);
      if (!keep) ops = [];
      await store();
    },

    /** Stores what the last moments changed; the page is going away. */
    flush() {
      if (closed) return;
      clearTimeout(storing);
      store();
    },
  };
}

/** The stored draft of the signed-in administrator: `{ ops, plan }` or null. */
export async function storedDraft(send) {
  const { payload } = await send('orgDraftGetRequest', {});
  if (!payload) return null;
  try {
    const draft = JSON.parse(payload);
    return Array.isArray(draft.ops) && draft.ops.length ? { ops: draft.ops, plan: draft.plan ?? null } : null;
  } catch {
    return null;
  }
}
