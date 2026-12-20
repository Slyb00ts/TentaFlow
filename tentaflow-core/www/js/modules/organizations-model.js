// =============================================================================
// File: modules/organizations-model.js
// Description: What the page "Organizacje" says, as plain values: the state of
//   an organization, what every server holds of it, why it cannot be deleted
//   yet, and how far its deletion is. No DOM and no transport, so the wording
//   is tested against the real locale files.
// =============================================================================

import { T, fmtCount, fmtBytes, fmtDate, fmtDayTime } from '/js/modules/tentabus/format.js';
import { orgDisplayName } from '/js/lib/org-name.js';

export const O = (key, params) => T(`orgs.${key}`, params);

/** Names listed in the delete window before the rest is only counted. */
const NAMES_SHOWN = 12;

const STATE_TONE = { running: 'info', failed: 'err', waiting_node: 'warn', waiting_database: 'warn', done: 'neutral' };

/** `{ tone, label }` of an organization in the list; `deletion` is null while it is in use. */
export function stateOf(deletion) {
  if (!deletion) return { tone: 'ok', label: O('state.active') };
  const state = STATE_TONE[deletion.state] ? deletion.state : 'running';
  return { tone: STATE_TONE[state], label: O(`state.${state}`, { name: deletion.subject || '' }) };
}

/** The organizations still in use or being deleted, and the ones that are gone. */
export function splitOrganizations(orgs) {
  const gone = (org) => org.deletion?.state === 'done';
  return { current: orgs.filter((org) => !gone(org)), deleted: orgs.filter(gone) };
}

/** The name an organization is shown by: the default one in the reader's language, whatever it is called in the database. */
export const nameOf = (org) => orgDisplayName(org.orgId, org.name);

/** The line under the name: when it was added. */
export function sublineOf(org) {
  // The server stores a UTC time without a zone.
  const text = String(org.createdAt || '');
  const at = Date.parse(/[zZ]$|[+-]\d\d:\d\d$/.test(text) ? text : `${text.replace(' ', 'T')}Z`);
  return Number.isFinite(at) ? O('created', { date: fmtDate(at) }) : '';
}

/** A number that may be too low: a server could not read everything, or was cut off while deleting. */
const atLeast = (text) => (text ? O('held.at_least', { what: text }) : O('held.unknown'));

/** "3 topiki, 12 partycji, 331 MB, …" - only what is there. */
export function heldText(data) {
  const count = (key, field) => {
    const n = Number(data?.[field]) || 0;
    return n > 0 ? [O(`held.${key}`, { count: fmtCount(n), n })] : [];
  };
  const bytes = Number(data?.bytes) || 0;
  const parts = [
    ...count('topics', 'topics'),
    ...count('partitions', 'partitions'),
    ...(bytes > 0 ? [fmtBytes(bytes)] : []),
    ...count('groups', 'groups'),
    ...count('bridges', 'bridges'),
    ...count('journal_rows', 'journalRows'),
    ...count('statistics_rows', 'statisticsRows'),
  ];
  if (data?.atLeast) return atLeast(parts.join(', '));
  return parts.length ? parts.join(', ') : O('held.nothing');
}

/**
 * What the numbers of the list lack: the servers that did not answer, and
 * those that run an older version, which cannot say what they hold. Empty
 * when every one answered.
 */
export function unansweredText(orgs) {
  const said = (field, key) => {
    const names = [...new Set(orgs.flatMap((org) => org[field] || []))];
    return names.length ? O(key, { n: names.length, names: names.join(', ') }) : '';
  };
  return [said('unanswered', 'held.unanswered'), said('outdated', 'held.outdated')].filter(Boolean).join(' ');
}

const ROLES = ['org_admin', 'org_operator', 'org_viewer', 'dpo', 'supervisor'];

/** A role by the name a person understands; one this page has no words for, as the server named it. */
export const roleText = (role) => (ROLES.includes(role) ? O(`members.role.${role}`) : role);

/** A member by name: the display name, else the login, else the id of an account this server does not know. */
export const memberName = (member) => member.displayName || member.username || member.userId;

/** The rows deleted from a database so far. */
function rowsDeletedText(database) {
  const n = Number(database.rowsDeleted) || 0;
  const rows = O('held.rows', { count: fmtCount(n), n });
  if (database.rowsAtLeast) return atLeast(n > 0 ? rows : '');
  return n > 0 || database.state === 'done' ? rows : '-';
}

/** Names on one line; past `NAMES_SHOWN` the rest is counted. */
export function namesText(names) {
  const shown = names.slice(0, NAMES_SHOWN).join(', ');
  const rest = names.length - NAMES_SHOWN;
  return rest > 0 ? `${shown} ${O('delete.more', { count: fmtCount(rest), n: rest })}` : shown;
}

const BLOCKERS = ['default', 's3_instance', 's3_data', 's3_kept_keys', 'statistics_bridge', 'node_unsupported'];

/** Why it cannot be deleted yet. A reason this page has no words for is shown as the server named it. */
export function blockerText({ kind, subject }) {
  return BLOCKERS.includes(kind) ? O(`blocker.${kind}`, { name: subject || '' }) : `${kind} ${subject || ''}`.trim();
}

const nodeName = (node) => (node.thisNode ? O('place.this_node', { name: node.label }) : node.label);
const databaseName = (database) => O(`place.${database.kind === 'statistics' ? 'statistics' : 'journal'}`, { name: database.label });
const isMs = (ms) => ms != null && Number(ms) > 0;
const when = (ms) => fmtDayTime(Number(ms));

/** The rows of "Co zostanie usunięte": `{ key, where, place, tone, state, since, what }`; `place` tells two databases of one name apart. */
export function previewRows(preview) {
  const nodes = preview.nodes.map((node) => {
    const row = { key: node.nodeId, where: nodeName(node), place: '', since: '' };
    if (node.answer === 'ok') return { ...row, tone: 'ok', state: O('place.node_ok'), what: heldText(node.data) };
    if (node.answer === 'unsupported') return { ...row, tone: 'warn', state: O('place.node_old'), what: O('place.old_note') };
    return {
      ...row, tone: 'neutral', state: O('place.node_off'), what: O('place.off_note'),
      since: isMs(node.lastSeenMs) ? O('place.off_since', { when: when(node.lastSeenMs) }) : '',
    };
  });
  const databases = preview.databases.map((database) => {
    const n = Number(database.rows) || 0;
    const rows = database.rows == null ? null : O('held.rows', { count: fmtCount(n), n });
    const external = [rows, O('place.database_external')].filter(Boolean).join('. ');
    return {
      key: database.targetId, where: databaseName(database), place: database.place, tone: '', state: '', since: '',
      what: database.managed ? rows ?? O('place.database_silent') : external,
    };
  });
  return [...nodes, ...databases];
}

const DONE = { tone: 'ok', state: 'step.done' };

function nodeStep(node) {
  // A server that is off now and said earlier that it was done stays done.
  if (node.state === 'done') return { ...DONE, note: isMs(node.finishedAtMs) ? O('step.note_finished', { when: when(node.finishedAtMs) }) : '' };
  if (node.answer === 'unsupported') return { tone: 'warn', state: 'step.waiting_node', note: O('place.old_note') };
  if (node.answer !== 'ok') {
    return {
      tone: 'warn', state: 'step.waiting_node', reason: node.error,
      note: isMs(node.lastSeenMs) ? O('step.note_off_since', { when: when(node.lastSeenMs) }) : O('step.note_off'),
    };
  }
  if (node.state === 'failed') return { tone: 'err', state: 'step.failed', note: O('step.note_failed'), reason: node.error };
  if (node.state === 'waiting') return { tone: 'warn', state: 'step.waiting_node', note: O('step.note_not_told') };
  return { tone: 'info', state: 'step.running', note: '' };
}

function databaseStep(database, stillWriting) {
  if (database.state === 'done') return { ...DONE, note: '' };
  if (database.state === 'confirmed') {
    return { ...DONE, note: O('step.note_confirmed', { user: database.confirmedBy || '-', when: when(database.confirmedAtMs) }) };
  }
  // A database the servers may not delete from waits for its administrator; one
  // that keeps failing may be cleared the same way. Only once no server writes
  // there: rows written after the script would stay.
  const script = !stillWriting;
  if (!database.managed && stillWriting) return { tone: 'warn', state: 'step.waiting_node', name: stillWriting, note: O('step.note_script_later'), reason: database.error };
  if (!database.managed) return { tone: 'warn', state: 'step.waiting_database', note: '', reason: database.error, script };
  if (database.state === 'failed') return { tone: 'err', state: 'step.failed', note: O('step.note_failed'), reason: database.error, script };
  return { tone: 'neutral', state: 'step.waiting', note: O('step.note_after_nodes') };
}

/** The rows of the progress: `{ key, where, place, tone, state, removed, note, reason, script }`. */
export function progressRows(progress) {
  const row = (key, where, place, removed, step, name) => ({
    key, where, place, removed, tone: step.tone, state: O(step.state, { name: step.name || name }), note: step.note, reason: step.reason || '', script: step.script === true,
  });
  return [
    ...progress.nodes.map((node) => {
      const removed = node.state === 'done' || (node.answer === 'ok' && node.state !== 'waiting') ? heldText(node.data) : '-';
      return row(node.nodeId, nodeName(node), '', removed, nodeStep(node), node.label);
    }),
    ...progress.databases.map((database) => (
      row(database.targetId, databaseName(database), database.place, rowsDeletedText(database), databaseStep(database, progress.stillWriting), database.label)
    )),
  ];
}

const OVERALL_TONE = { running: 'info', failed: 'danger', waiting_node: 'warning', waiting_database: 'warning', done: 'success' };

/** The line above the progress: `{ tone, title, text }` for a tf-alert. */
export function overallNotice({ state, subject }) {
  const known = OVERALL_TONE[state] ? state : 'running';
  const name = subject || '';
  return { tone: OVERALL_TONE[known], title: O(`progress.${known}_title`, { name }), text: O(`progress.${known}_text`, { name }) };
}

export function requestedText({ requestedBy, requestedAtMs }) {
  const at = when(requestedAtMs);
  return requestedBy ? O('progress.requested', { user: requestedBy, when: at }) : O('progress.requested_nobody', { when: at });
}

const ERRORS = [
  'not_found', 'not_here', 'name_invalid', 'name_taken', 'name_mismatch', 'blocked', 'still_writing', 'database_not_waiting',
  'deleted', 'role_unknown', 'user_not_found', 'member_self',
];

/**
 * A refusal in plain words: the server starts its message with
 * `organizations.<code>`, and the client puts `protocol error <Code>: ` before it.
 */
export function errorText(err) {
  const message = String(err?.message || err || '');
  const code = /(?:^|: )organizations\.([a-z_]+)/.exec(message)?.[1];
  return ERRORS.includes(code) ? O(`errors.${code}`) : message;
}
