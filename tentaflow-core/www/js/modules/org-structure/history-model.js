// =============================================================================
// File: modules/org-structure/history-model.js
// Description: What the history of the structure says in words: the state of a
//   planned change, the title of an audit entry, the days on which something
//   changed, and the stored operations of a plan in the shape the editor
//   builds them in. No DOM and no transport.
// =============================================================================

import { I18n } from '/js/i18n.js';
import { formatDay, isIsoDay } from '/js/lib/date-format.js';

const ht = (key, params) => I18n.t(`org_structure.history.${key}`, params);

/** A plan sent back by the other administrator is a draft with the reason in it. */
export const planState = (plan) => (plan.state === 'draft' && plan.rejectReason ? 'rejected' : plan.state);

const pad = (n) => String(n).padStart(2, '0');

/** A written-at stamp (`YYYY-MM-DD HH:MM:SS`, UTC) as the local day and hour. */
export function stampText(stamp) {
  const at = new Date(`${String(stamp).replace(' ', 'T').replace(/Z$/, '')}Z`);
  if (Number.isNaN(at.getTime())) return '';
  return `${formatDay(`${at.getFullYear()}-${pad(at.getMonth() + 1)}-${pad(at.getDate())}`)} ${pad(at.getHours())}:${pad(at.getMinutes())}`;
}

const actionKey = (action) => String(action ?? '').replace(/^org\./, '').replaceAll('.', '_');

const isBatch = (entry) => actionKey(entry.action) === 'structure_batch' && Boolean(entry.ops?.length);

/** How many changes an entry stands for. */
const changesIn = (entry) => (isBatch(entry) ? entry.ops.length + (entry.hiddenOps ?? 0) : 1);

const firstChange = (entry) => (isBatch(entry)
  ? ht(`op.${actionKey(entry.ops[0].action)}`, { name: entry.ops[0].targetName || '' })
  : ht(`action.${actionKey(entry.action)}`, {
    name: entry.targetName || '', unit: entry.unitName || '', person: entry.subjectName || '', position: entry.positionName || '', count: entry.ops?.length ?? 0,
  }));

const andMore = (first, count) => (count ? ht('and_more', { first, count }) : first);

/** What an audit entry did; a set of changes saved at once is named by its first one. */
export const entryTitle = (entry) => andMore(firstChange(entry), changesIn(entry) - 1);

const weight = (entry) => (/unit_type|role/.test(actionKey(entry.action)) ? 0 : changesIn(entry));

/** What a day of changes is called: its largest entry, and how many more there are. */
export function dayTitle(entries) {
  const largest = entries.reduce((best, x) => (weight(x) > weight(best) ? x : best));
  return andMore(firstChange(largest), entries.reduce((sum, x) => sum + changesIn(x), 0) - 1);
}

/** The key of a step in the life of a plan (`change_set_submit`). */
export const planStep = (entry) => actionKey(entry.action);

// Work on a plan changes nothing until it is approved.
const PLAN_WORK = new Set(['change_set_create', 'change_set_update', 'change_set_submit', 'change_set_withdraw', 'change_set_reject']);

/** The days up to today on which the structure changed, the last first: `{ day, entries, authors }`. */
export function savedDays(entries, today) {
  const days = new Map();
  for (const entry of entries) {
    const day = isIsoDay(entry.effectiveDate) ? entry.effectiveDate : String(entry.at).slice(0, 10);
    if (day > today || PLAN_WORK.has(actionKey(entry.action))) continue;
    if (!days.has(day)) days.set(day, []);
    days.get(day).push(entry);
  }
  return [...days].sort(([a], [b]) => b.localeCompare(a))
    .map(([day, own]) => ({ day, entries: own, authors: [...new Set(own.map((x) => x.actorName).filter(Boolean))] }));
}

const lowerFirst = (name) => name.charAt(0).toLowerCase() + name.slice(1);

/**
 * The operations a change set stores (`OrgWriteOp`: `{ temp_id, request: { UnitMoveRequest: { ... } } }`) as the
 * `{ kind, tempId?, ...camelCaseFields }` list `orgBatchRequest` and `orgChangeSetSaveRequest` take - the shape
 * the edit mode builds and reads. `kind` is the request without "Request" and with a lower-case first letter.
 */
export function opsFromWire(ops) {
  return (ops ?? []).map((op) => {
    const request = op.request ?? {};
    const [variant, wire] = Object.entries(request)[0] ?? ['', {}];
    const out = { kind: lowerFirst(variant.replace(/Request$/, '')) };
    if (op.tempId) out.tempId = op.tempId;
    // Two writes have a field called `kind` of their own; the shape of an operation names it otherwise.
    const { kind, ...fields } = wire;
    const name = { orderSet: 'target', reportingLineSet: 'lineKind' }[out.kind];
    if (name) fields[name] = kind;
    return Object.assign(out, fields);
  });
}
