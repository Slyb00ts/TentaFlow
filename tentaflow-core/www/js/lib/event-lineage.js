// ============ File: event-lineage.js - Reconstruct calls from recorded identities without pairing parallel steps by position. ============

function unique(index, key, value) {
  if (key) index.set(key, index.has(key) ? null : value);
}

function identity(row) {
  if (row.callId) return `id/${row.callId}`;
  if (row.kind === 'turn_start' || row.kind === 'turn_end') {
    return row.payload?.turn != null ? JSON.stringify(['turn', row.nodeId, row.payload.turn]) : '';
  }
  return row.nodeId ? `node/${row.nodeId}` : '';
}

const startsCall = new Set(['step_start', 'turn_start', 'tool_call']);

function endsCall(row) {
  return ['step_end', 'turn_end', 'tool_result'].includes(row.kind) || (row.kind === 'error' && row.nodeId);
}

function sameCall(start, closing) {
  if (!start || !closing || start.seq >= closing.seq || start.nodeId !== closing.nodeId) return false;
  if (start.kind === 'tool_call') return closing.kind === 'tool_result';
  if (start.kind === 'turn_start') {
    return closing.kind === 'turn_end' && start.payload?.turn === closing.payload?.turn;
  }
  return closing.kind === 'step_end' || closing.kind === 'error';
}

// This is called once per run. A legacy node without an invocation id is
// unambiguous only when it has a single start, end and I/O in this run.
export function linkInvocations(rows) {
  const starts = new Map();
  const ends = new Map();
  const bodies = new Map();
  for (const row of rows) {
    row.startKey = null;
    row.endKey = null;
    row.parentKey = null;
    row.unassigned = false;
    row.io = null;
    const id = identity(row);
    if (startsCall.has(row.kind)) unique(starts, id, row);
    if (endsCall(row)) unique(ends, id, row);
    if (row.kind === 'step_io') unique(bodies, id, row);
  }
  for (const row of rows) {
    const id = identity(row);
    if (startsCall.has(row.kind)) {
      if (!id || starts.get(id) !== row) row.unassigned = true;
      const parent = row.payload?.parent_call_id;
      if (parent) {
        const owner = starts.get(`id/${parent}`);
        const closed = ends.get(`id/${parent}`);
        if (owner && owner.seq < row.seq && (!closed || closed.seq > row.seq)) row.parentKey = owner.key;
        else row.unassigned = true;
      }
    }
    if (endsCall(row)) {
      const start = starts.get(id);
      if (ends.get(id) !== row || !sameCall(start, row)) {
        row.unassigned = true;
        continue;
      }
      row.startKey = start.key;
      start.endKey = row.key;
      row.parentKey = start.parentKey;
    }
    if (row.callId && (row.kind === 'first_token' || row.kind === 'assistant_message')) {
      const step = starts.get(id);
      if (step?.kind === 'step_start' && step.nodeId === row.nodeId && step.seq < row.seq
          && (!ends.get(id) || ends.get(id).seq > row.seq)) row.parentKey = step.key;
      else row.unassigned = true;
    }
    if (row.kind !== 'step_io') continue;
    const closing = ends.get(id);
    if (bodies.get(id) !== row || !closing?.startKey || closing.nodeId !== row.nodeId
        || closing.seq >= row.seq || starts.get(id)?.kind !== 'step_start') {
      row.unassigned = true;
      continue;
    }
    row.startKey = closing.startKey;
    closing.io = {
      seq: row.seq,
      inputBytes: row.payload?.input_bytes ?? 0,
      outputBytes: row.payload?.output_bytes ?? 0,
      truncated: row.payload?.truncated === true,
      metadataOnly: row.payload?.metadata_only === true,
      model: row.payload?.model ?? null,
      servedModel: row.payload?.served_model ?? null,
      promptTokens: row.payload?.prompt_tokens ?? null,
      completionTokens: row.payload?.completion_tokens ?? null,
    };
  }
}

// Return all rows exactly once. Unknown or repeated identities stay inspectable.
export function callTree(rows, attempts) {
  const children = [];
  const detached = [];
  const starts = new Map();
  const stepIds = new Map();
  const byKey = new Map(rows.map((row) => [row.key, row]));
  for (const start of rows) {
    if (start.startKey) continue;
    const row = byKey.get(start.endKey) ?? start;
    const node = { id: start.key, start, row, children: [] };
    const parent = starts.get(start.parentKey);
    if (start.unassigned || (start.parentKey && !parent)) detached.push(node);
    else if (parent) parent.children.push(node);
    else children.push(node);
    if (startsCall.has(start.kind)) {
      starts.set(start.key, node);
      unique(stepIds, start.callId, node);
    }
  }
  const operations = new Map();
  for (const attempt of attempts) {
    const key = `${attempt.taskId}/${attempt.operationId}`;
    let operation = operations.get(key);
    if (!operation) {
      operation = { id: `op/${key}`, operation: attempt, children: [] };
      operations.set(key, operation);
    }
    operation.children.push({ id: `attempt/${attempt.attemptId}`, attempt, index: operation.children.length + 1, children: [] });
  }
  const parentOf = ({ operation: { taskId, parentOperationId } }) => parentOperationId
    && operations.get(`${taskId}/${parentOperationId}`);
  // Calls that name each other as the parent have no root to hang from.
  const circular = (operation) => {
    const seen = new Set();
    for (let at = parentOf(operation); at && !seen.has(at); at = parentOf(at)) {
      if (at === operation) return true;
      seen.add(at);
    }
    return false;
  };
  for (const operation of operations.values()) {
    const { stepId, parentOperationId } = operation.operation;
    const parent = parentOf(operation);
    const target = stepId && stepIds.get(stepId);
    if (parent && !circular(operation)) parent.children.push(operation);
    else if (parentOperationId) detached.push(operation);
    else if (target) target.children.push(operation);
    else if (stepId) detached.push(operation);
    else children.push(operation);
  }
  // The check of an input is made before the model is asked, whichever was recorded first.
  const startOf = ({ attempt, operation }) => Date.parse((attempt ?? operation).startedAt);
  for (const operation of operations.values()) operation.children.sort((a, b) => startOf(a) - startOf(b));
  if (detached.length) children.push({ id: `unassigned/${rows[0]?.runId}`, unassigned: true, children: detached });
  return children;
}

/**
 * From the start of a recorded call to the end of all that was done for it: its
 * attempts and the calls that name it as their parent, such as the checks of its
 * input and answer. One of them still open leaves the end open.
 */
export function callSpan({ attempt, operation, children }) {
  const { startedAt, finishedAt } = attempt ?? operation;
  if (!children.length) return { startedAt, finishedAt };
  const parts = children.map(callSpan);
  const inOrder = (key) => parts.map((part) => part[key]).sort((a, b) => Date.parse(a) - Date.parse(b));
  return {
    startedAt: inOrder('startedAt')[0],
    finishedAt: parts.every((part) => part.finishedAt) ? inOrder('finishedAt').at(-1) : null,
  };
}
