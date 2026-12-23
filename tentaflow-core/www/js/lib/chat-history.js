// =============================================================================
// File: lib/chat-history.js - where the Chat screen keeps conversations in this
// browser: one list per account and organization, so whoever signs in next, or
// the same person in another organization, never sees them.
// =============================================================================

import { uuidFromBytes } from '/js/utils.js';

// Older builds kept one list for everyone who used this browser. It names no
// owner, so it is neither shown nor given to anybody, and never deleted here.
const SHARED_KEY = 'tentaflow_chat_conversations_v1';
const OWNED_PREFIX = 'tentaflow_chat_conversations';

/** Storage key of the signed-in account in its current organization (`authMeRequest`). */
export function historyKey(me) {
  if (me?.userId?.length !== 16) throw new Error('chat history: the session names no account');
  return `${OWNED_PREFIX}:${me.orgId ?? ''}:${uuidFromBytes(me.userId)}`;
}

function read(key) {
  try {
    const list = JSON.parse(localStorage.getItem(key) ?? '[]');
    return Array.isArray(list) ? list : [];
  } catch {
    return [];
  }
}

// What an answer is, besides its place in the conversation. All of it goes when the question is
// asked again and all of it comes back when that brings nothing.
//
// `turnId` is the execution the answer came from, named by this browser. `failed` and `stopped`
// say how its stream ended, `late` that the answer was stored before the stop. The rest is what
// the server knows: `unsaved` - the model will not see the exchange, `unsent` - the question
// never got there, `withheld` - a document of the answer may no longer be read, `past` - the
// question cannot be executed again. `withoutTools` says the model answered without tools.
const ANSWER = [
  'text', 'documents', 'perf', 'runId', 'turnId', 'ts', 'via', 'failed', 'stopped', 'late',
  'unsaved', 'unsent', 'withheld', 'past', 'withoutTools',
];

/** Empties an answer to be written again; what it was stays beside it until the new one is confirmed. */
export function beginRepeat(msg) {
  msg.previous = Object.fromEntries(ANSWER.map((key) => [key, msg[key]]));
  for (const key of ANSWER) msg[key] = undefined;
  delete msg.repeat;
  Object.assign(msg, { text: '', ts: Date.now(), via: 'text' });
}

// Why no new answer came, for the notice under the one that stayed.
function outcomeOf({ failed, stopped, runId }) {
  return { kind: failed?.kind ?? (stopped ? 'stopped' : 'fault'), reason: failed?.reason, runId };
}

const isWhole = (answer) => !answer.failed && !answer.stopped && !answer.withheld;

/** Puts the earlier answer back. */
function takeBack(msg) {
  const { previous, failed } = msg;
  const repeat = outcomeOf(msg);
  delete msg.previous;
  for (const key of ANSWER) msg[key] = previous[key];
  if (isWhole(previous)) msg.repeat = repeat;
  else if (failed) msg.failed = failed;
}

// No execution of the question is known to have answered it, so what the reader saw decides. A
// whole answer gives way only to a whole one, a fragment to a newer fragment.
function endRepeat(msg) {
  const { previous, text } = msg;
  if (!previous) return;
  if (isWhole(msg) || (!isWhole(previous) && (text || !previous.text))) delete msg.previous;
  else takeBack(msg);
}

/** The files of an answer as the conversation keeps them. */
export function answerFiles(documents) {
  if (!documents?.length) return undefined;
  return documents.map((d) => ({
    id: d.id, fileName: d.fileName, format: d.format, title: d.title,
    sizeBytes: Number(d.sizeBytes) || 0, purposeName: d.purposeName || '',
  }));
}

/**
 * Brings an answer to what the server knows of its execution (`ChatTurnStatus`). The stream shows
 * only how far the answer got here; which answer stands, and whether the model will see it, is
 * decided there.
 */
export function applyTurn(msg, { state, answer }) {
  const justEnded = !!msg.check;
  delete msg.check;
  if (state === 'Running') {
    msg.check = 'running';
    return;
  }
  if (state === 'Unknown') {
    // Executions are remembered for a limited time, so a settled answer missing there says
    // nothing. One that has just ended never reached the server.
    if (!justEnded) return;
    if (msg.previous) takeBack(msg);
    else Object.assign(msg, { unsent: true, unsaved: true });
    return;
  }
  if (state === 'Unanswered' || (state === 'Answered' && !answer.stored)) {
    endRepeat(msg);
    msg.unsaved = true;
    return;
  }
  // From here on one answer stands, or its text must go: whatever else is here gives way to it.
  const { previous, turnId, stopped } = msg;
  const standing = answer?.turnId ?? turnId;
  if (previous?.turnId === standing) {
    const repeat = outcomeOf(msg);
    takeBack(msg);
    msg.repeat = repeat;
  } else if (standing !== turnId) {
    // Another window asked the same question again.
    if (previous) msg.repeat = { ...outcomeOf(msg), other: true };
    else delete msg.repeat;
    Object.assign(msg, { turnId: standing, runId: undefined, perf: undefined, late: undefined, withoutTools: undefined });
  } else if (stopped) {
    msg.late = true;
  }
  delete msg.previous;
  Object.assign(msg, { failed: undefined, stopped: undefined, unsent: undefined });
  msg.runId = answer?.runId ?? msg.runId;
  msg.withheld = state === 'Withheld' || undefined;
  msg.unsaved = msg.withheld;
  if (msg.withheld) Object.assign(msg, { text: '', documents: undefined, perf: undefined, late: undefined });
  else if (typeof answer.text === 'string') Object.assign(msg, { text: answer.text, documents: answerFiles(answer.documents) });
}

export function loadHistory(key) {
  const list = read(key);
  // A page that was closed or reloaded mid-answer saved it while streaming. Its stream is gone,
  // but the answer may have been stored, or be written in another window: the server is asked.
  for (const conv of list) {
    for (const msg of conv.messages || []) {
      if (!msg.streaming) continue;
      msg.streaming = false;
      msg.status = '';
      msg.failed = { kind: 'interrupted' };
      if (msg.turnId) msg.check = 'asking';
    }
  }
  return list.sort((a, b) => b.updatedAt - a.updatedAt);
}

function store(key, conversations) {
  try {
    localStorage.setItem(key, JSON.stringify(conversations));
    return true;
  } catch {
    return false;
  }
}

/**
 * Stores the list and returns the one to go on with. When the browser is full, the small copies of
 * pictures go first, all but those of the newest conversation, and only then the older half.
 */
export function saveHistory(key, conversations) {
  if (store(key, conversations)) return conversations;
  const [newest, ...older] = [...conversations].sort((a, b) => b.updatedAt - a.updatedAt);
  for (const conv of older) for (const msg of conv.messages) if (msg.picture) delete msg.picture.preview;
  if (store(key, conversations)) return conversations;
  const recent = [newest, ...older].slice(0, Math.ceil(conversations.length / 2));
  return store(key, recent) ? recent : conversations;
}

/** Whether this browser still holds conversations saved before accounts were kept apart. */
export function hasSharedHistory() {
  return read(SHARED_KEY).some((conv) => conv?.messages?.length > 0);
}
