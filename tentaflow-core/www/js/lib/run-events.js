// =============================================================================
// File: lib/run-events.js
// Description: Stored run-event rows → timeline records. This is the ONE
//   derivation shared by every host of <tf-run-timeline>: the Zdarzenia
//   browser (modules/events.js) and the Code Studio session tab
//   (modules/code-studio-panes.js). A second copy would drift, and two screens
//   showing different durations for the same run is worse than one screen.
//
//   The server returns STORED ROWS, not bars. Every span is a DIFFERENCE
//   BETWEEN TWO EVENTS derived here:
//     model band  request_started → request_finished, split at first_token
//                 into TTFT and decoding. ONE closing rule: when the run has
//                 a request_finished row it is the only closer (an `error`
//                 row can be one failed step of a run that went on, and a
//                 flow with no LLM has no assistant_message). A run with no
//                 request_finished - written before that row existed, or its
//                 tail lost - falls back to assistant_message | error,
//     tool band   tool_call → tool_result paired by call_id (never by tool
//                 name - two concurrent calls to one tool must not cross),
//     step band   step_start → step_end paired by the block (node id), so two
//                 blocks of one type running side by side keep their own
//                 spans. Steps that overlap in time - a block and the
//                 steps that ran inside it, or parallel branches - get
//                 separate rows,
//     turn        turn_start → turn_end, drawn as a boundary by the widget.
//                 A row after a turn_end belongs to no turn: each stretch of a
//                 run (before, inside and after its turns) is a `segment`.
//   An opener with no closer among the loaded rows keeps `duration: null`, so
//   the widget draws a start marker instead of a bar. No end is ever guessed,
//   substituted with "now", or dropped.
//
//   Labels come from the `events.*` i18n namespace because they name event
//   kinds, not screen chrome - the same event reads the same on every host.
// =============================================================================

import { I18n } from '/js/i18n.js';

function t(key, vars) { return I18n.t(`events.${key}`, vars ?? null); }

// -----------------------------------------------------------------------------
// Wire rows
// -----------------------------------------------------------------------------

export function normalizeRow(raw) {
  const runId = String(raw.runId ?? '');
  const seq = Number(raw.seq ?? 0);
  const payloadJson = String(raw.payloadJson ?? '');
  let payload = null;
  try {
    payload = payloadJson ? JSON.parse(payloadJson) : null;
  } catch (_) {
    // A payload this build cannot parse stays visible as raw text in the
    // inspector; dropping the row would hide an event that WAS recorded.
    payload = null;
  }
  return {
    key: `${runId}#${seq}`,
    runId,
    seq,
    atMs: Number(raw.atMs ?? 0),
    kind: String(raw.kind ?? ''),
    origin: String(raw.origin ?? ''),
    actorKind: String(raw.actorKind ?? ''),
    actorId: raw.actorId ?? null,
    actorUserId: raw.actorUserId ?? null,
    actorName: raw.actorName ?? null,
    actorUserName: raw.actorUserName ?? null,
    sessionLabel: raw.sessionLabel ?? null,
    flowName: raw.flowName ?? null,
    orgId: raw.orgId ?? null,
    correlationId: raw.correlationId ?? null,
    sessionId: raw.sessionId ?? null,
    nodeId: raw.nodeId ?? null,
    // A block of the run's own flow, and the name that flow gives it. A step
    // of an agent's inner flow has neither; `parentName` (deriveTimeline) then
    // says which agent it ran inside.
    flowBlock: raw.flowBlock === true,
    nodeLabel: raw.nodeLabel ?? null,
    parentName: null,
    callId: raw.callId ?? null,
    payload,
    payloadJson,
    // Filled by deriveTimeline().
    turn: null,
    segment: 0,
    bandId: null,
    durationMs: null,
  };
}

// -----------------------------------------------------------------------------
// Row text
// -----------------------------------------------------------------------------

// An id is never shown as a label: a row whose actor cannot be resolved (a
// deleted user or key) says what kind of actor it was instead.
export function actorLabel(row) {
  if (row.actorName) return row.actorName;
  const kind = t(`actor_kind_${row.actorKind}`);
  return row.actorId ? t('actor_unresolved', { kind }) : kind;
}

function truncate(text, max = 160) {
  const s = String(text ?? '');
  return s.length > max ? `${s.slice(0, max)}…` : s;
}

/** A block type in the reader's language; the raw type when it has no name. */
function blockTypeName(type) {
  if (!type) return '';
  const key = `flows.node_names.${type}`;
  const name = I18n.t(key);
  return name && name !== key ? name : type;
}

/** The step type a step row or a failed step's `error` row carries. */
function stepType(row) {
  const p = row.payload ?? {};
  return row.kind === 'error' ? p.stage : p.step;
}

/**
 * A step named for a person: the block's own label, else its type, prefixed
 * with the agent it ran inside. A node id (`m1`, `k1`) is never the name - it
 * repeats in every agent and says nothing.
 */
export function stepName(row) {
  const own = row.nodeLabel || blockTypeName(stepType(row)) || row.nodeId || '';
  return row.parentName ? `${row.parentName} › ${own}` : own;
}

/** The model / tool / step this row is about, for the ledger's name column. */
export function rowName(row) {
  const p = row.payload ?? {};
  switch (row.kind) {
    case 'request_started':
    case 'first_token':
    case 'assistant_message':
      return p.model ?? '';
    case 'tool_call':
    case 'tool_result':
      return p.name ?? row.callId ?? '';
    case 'step_start':
    case 'step_end':
    case 'error':
      return stepName(row);
    default:
      return '';
  }
}

const FINISH_STATUSES = new Set(['completed', 'failed', 'cancelled']);

/** The label of a `request_finished` status; an unknown status stays visible as text. */
export function finishStatusLabel(status) {
  return FINISH_STATUSES.has(status) ? t(`status_${status}`) : String(status ?? '');
}

/**
 * How a run ended, read from its `request_finished` row: `{ status,
 * durationMs }`, or `null` when the run has none (older run, lost tail, or
 * simply not loaded yet - never guessed from other rows). The duration is the
 * difference between the closing row and the run's `request_started` when both
 * are loaded, otherwise what the closing row itself stated.
 */
export function runOutcome(rows, runId) {
  let start = null;
  let finish = null;
  for (const row of rows) {
    if (row.runId !== runId) continue;
    if (row.kind === 'request_started' && (start === null || row.seq < start.seq)) start = row;
    if (row.kind === 'request_finished' && (finish === null || row.seq > finish.seq)) finish = row;
  }
  if (!finish) return null;
  const stated = finish.payload?.duration_ms;
  const durationMs = start
    ? Math.max(0, finish.atMs - start.atMs)
    : (typeof stated === 'number' ? stated : null);
  return { status: String(finish.payload?.status ?? ''), durationMs };
}

function assistantBody(p) {
  const body = p.body;
  if (!body || typeof body !== 'object') return '';
  if (typeof body.text === 'string') return truncate(body.text);
  if (typeof body.omitted === 'string') return t('body_omitted', { reason: body.omitted });
  return '';
}

function toolArguments(p) {
  const args = p.arguments;
  if (!args || typeof args !== 'object') return '';
  return truncate(Object.entries(args).map(([k, v]) => `${k}=${v}`).join(' · '));
}

/** One line describing what the row records, built from its stored payload. */
export function rowDetail(row) {
  const p = row.payload ?? {};
  switch (row.kind) {
    case 'request_started':
      return [p.service_type, p.modality, row.flowName].filter(Boolean).join(' · ');
    case 'first_token':
      return t('detail_first_token');
    case 'assistant_message': {
      const parts = [assistantBody(p)];
      if (typeof p.tokens === 'number') parts.push(t('detail_tokens', { count: p.tokens }));
      return parts.filter(Boolean).join(' · ');
    }
    case 'tool_call': {
      const parts = [toolArguments(p)];
      if (row.callId) parts.push(t('detail_call', { id: row.callId }));
      return parts.filter(Boolean).join(' · ');
    }
    case 'tool_result': {
      const status = p.ok === false ? t('result_failed') : t('result_ok');
      return [status, truncate(p.summary ?? '')].filter(Boolean).join(' · ');
    }
    case 'step_start':
      return row.nodeLabel ? blockTypeName(p.step) : '';
    case 'step_end':
      // The type only where the name is the block's own label, not the type.
      return [row.nodeLabel ? blockTypeName(p.step) : null, p.status].filter(Boolean).join(' · ');
    case 'turn_start':
      return t('detail_turn', { turn: p.turn ?? '?' });
    case 'turn_end':
      return [t('detail_turn', { turn: p.turn ?? '?' }), p.status].filter(Boolean).join(' · ');
    case 'error':
      return [p.stage, truncate(p.message ?? '')].filter(Boolean).join(' · ');
    case 'request_finished':
      return finishStatusLabel(p.status);
    default:
      return '';
  }
}

// -----------------------------------------------------------------------------
// Rows → timeline records
// -----------------------------------------------------------------------------

function newBand(row, lane, name) {
  return {
    id: row.key,
    run: row.runId,
    seq: row.seq,
    start: row.atMs,
    duration: null,
    lane,
    kind: row.kind,
    origin: row.origin,
    actor: actorLabel(row),
    actorKind: row.actorKind,
    name,
    detail: rowDetail(row),
    turn: row.turn,
    ttft: null,
    error: false,
    status: null,
    row: 0,
  };
}

/**
 * Walks every loaded row of every run and pairs the openers with their closers.
 * Returns the timeline records; each row is annotated in place with the band it
 * belongs to and with the duration THIS row states (a first_token states the
 * TTFT, an assistant_message the decode leg, a closer the whole span).
 */
export function deriveTimeline(rows) {
  const byRun = new Map();
  for (const row of rows) {
    row.turn = null;
    row.parentName = null;
    row.bandId = null;
    row.durationMs = null;
    if (!byRun.has(row.runId)) byRun.set(row.runId, []);
    byRun.get(row.runId).push(row);
  }

  const records = [];
  for (const runRows of byRun.values()) {
    runRows.sort((a, b) => a.seq - b.seq);
    let turn = null;
    let turnStart = null;
    let segment = 0;
    let request = null;
    const openTools = new Map();
    const openSteps = new Map();
    const openAgents = [];
    const stepBands = [];
    // The closing rule is decided per run, before the walk: a run that has a
    // request_finished row is closed by it alone.
    const finishClosesRequest = runRows.some((r) => r.kind === 'request_finished');

    for (const row of runRows) {
      const p = row.payload ?? {};
      if (row.kind === 'turn_start') {
        turn = p.turn ?? null;
        turnStart = row;
        segment += 1;
      }
      row.turn = turn;
      row.segment = segment;

      // A step that is not a block of the run's flow ran inside the agent
      // block open at that moment.
      const isStep = row.kind === 'step_start' || row.kind === 'step_end' || (row.kind === 'error' && row.nodeId);
      if (isStep && !row.flowBlock && openAgents.length) {
        row.parentName = openAgents[openAgents.length - 1].name;
      }
      if (row.flowBlock && stepType(row) === 'agent') {
        if (row.kind === 'step_start') {
          openAgents.push({ nodeId: row.nodeId, name: stepName(row) });
        } else if (isStep) {
          const at = openAgents.findLastIndex((a) => a.nodeId === row.nodeId);
          if (at >= 0) openAgents.splice(at, 1);
        }
      }

      switch (row.kind) {
        case 'request_started': {
          // A previous request with no closer stays in flight on purpose: the
          // log has no end for it and the next request does not supply one.
          const band = newBand(row, 'model', p.model ?? row.flowName ?? t('unknown_model'));
          records.push(band);
          request = band;
          row.bandId = band.id;
          break;
        }
        case 'first_token': {
          if (request) {
            request.ttft = row.atMs - request.start;
            row.bandId = request.id;
            row.durationMs = request.ttft;
          }
          break;
        }
        case 'assistant_message': {
          if (request) {
            const span = row.atMs - request.start;
            row.bandId = request.id;
            // The decode leg when a first_token was recorded, otherwise the
            // whole request - never a difference from an event that is absent.
            row.durationMs = request.ttft === null ? span : span - request.ttft;
            if (!finishClosesRequest) {
              request.duration = span;
              request = null;
            }
          }
          break;
        }
        case 'tool_call': {
          const band = newBand(row, 'tools', p.name ?? t('unknown_tool'));
          records.push(band);
          row.bandId = band.id;
          // No call_id means no way to pair it - the band stays open rather
          // than borrowing the end of a same-named call.
          if (row.callId) openTools.set(row.callId, band);
          break;
        }
        case 'tool_result': {
          const band = row.callId ? openTools.get(row.callId) : null;
          if (band) {
            band.duration = row.atMs - band.start;
            band.error = p.ok === false;
            row.bandId = band.id;
            row.durationMs = band.duration;
            openTools.delete(row.callId);
          }
          break;
        }
        case 'step_start': {
          const band = newBand(row, 'messages', stepName(row) || t('unknown_step'));
          records.push(band);
          stepBands.push(band);
          row.bandId = band.id;
          const stepKey = row.nodeId ?? p.step;
          if (stepKey) openSteps.set(stepKey, band);
          break;
        }
        case 'step_end': {
          const stepKey = row.nodeId ?? p.step;
          const band = stepKey ? openSteps.get(stepKey) : null;
          if (band) {
            band.duration = row.atMs - band.start;
            band.error = p.status === 'error' || p.status === 'failed';
            row.bandId = band.id;
            row.durationMs = band.duration;
            openSteps.delete(stepKey);
          }
          break;
        }
        case 'turn_end': {
          if (turnStart && turnStart.turn === (p.turn ?? null)) {
            row.durationMs = row.atMs - turnStart.atMs;
          }
          // What follows is outside the turn: its own stretch of the run.
          turn = null;
          turnStart = null;
          segment += 1;
          break;
        }
        case 'request_finished': {
          const status = String(p.status ?? '');
          if (request) {
            request.duration = row.atMs - request.start;
            request.status = status;
            request.error = status === 'failed';
            row.bandId = request.id;
            row.durationMs = request.duration;
            request = null;
          } else if (typeof p.duration_ms === 'number') {
            // The opening row is not among the loaded rows: state only what
            // the closing row itself recorded.
            row.durationMs = p.duration_ms;
          }
          break;
        }
        case 'error': {
          // Without a request_finished in the run, an error closes the open
          // request; with one it is just an event (a step failed, the run may
          // have gone on) and the run's own end decides. With no open request
          // it is an instant of its own and gets no band.
          if (request && !finishClosesRequest) {
            request.duration = row.atMs - request.start;
            request.error = true;
            row.bandId = request.id;
            row.durationMs = request.duration;
            request = null;
          }
          break;
        }
        default:
          break;
      }
    }

    // A step takes the first row that is free when it starts, so a block
    // sits above the steps that ran inside it and parallel branches sit on
    // rows of their own. An open step keeps its row for good.
    const rowEnds = [];
    for (const band of stepBands) {
      const end = band.duration === null ? Infinity : band.start + band.duration;
      let placed = rowEnds.findIndex((last) => last <= band.start && last < end);
      if (placed < 0) placed = rowEnds.length;
      rowEnds[placed] = end;
      band.row = placed;
    }
  }

  // The row that OPENED a band states the whole span, the way the prototype's
  // ledger does. Done after the walk because the closer may arrive many rows
  // later - or never, in which case the cell stays "-".
  const bandById = new Map(records.map((band) => [band.id, band]));
  for (const row of rows) {
    const band = row.bandId ? bandById.get(row.bandId) : null;
    if (band && band.id === row.key) {
      row.durationMs = band.duration;
    }
  }
  return records;
}

/**
 * The epoch a set of rows is plotted against (start=0 on the run clock) and the
 * records shifted onto it. `records` come back with `start` relative to the
 * epoch, which is what <tf-run-timeline> expects.
 */
export function plotFrom(rows) {
  const records = deriveTimeline(rows);
  const epoch = rows.length ? Math.min(...rows.map((r) => r.atMs)) : 0;
  return { epoch, records, shifted: records.map((r) => ({ ...r, start: r.start - epoch })) };
}
