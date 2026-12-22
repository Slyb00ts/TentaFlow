// ===== File: modules/s3/cleanup-model.js - the bucket's cleanup rules and its protection, as the few settings a person sees =====
//
// The server keeps a list of rules, some of them made by programs through the
// S3 API. The console shows and changes only what a rule for the whole bucket
// says; every other rule goes back exactly as it came.

const PREVIOUS_ID = 'console-previous-versions';
const UPLOADS_ID = 'console-unfinished-uploads';
const EXPIRE_ID = 'console-expire-files';

/** A rule for every file of the bucket. */
const isWhole = (r) => r.enabled && !r.prefix && !r.tags?.length && r.largerThan == null && r.smallerThan == null;
const TERMS = ['expireDays', 'expireDateMs', 'noncurrentDays', 'noncurrentKeep', 'abortUploadsDays'];
const says = (r) => TERMS.some((t) => r[t] != null) || r.expireDeleteMarkers;
const least = (rules, field) => rules.filter((r) => isWhole(r) && r[field] != null).reduce((a, r) => (a == null ? r[field] : Math.min(a, r[field])), null);

/** `{ noncurrentDays, abortUploadsDays, expireDays, others }`: days that hold for the whole bucket (`null` = never), and how many rules say something else. */
export function cleanupOf(rules) {
  return {
    noncurrentDays: least(rules, 'noncurrentDays'),
    abortUploadsDays: least(rules, 'abortUploadsDays'),
    expireDays: least(rules, 'expireDays'),
    others: rules.filter((r) => r.enabled && (!isWhole(r) || r.expireDateMs != null)).length,
  };
}

/**
 * For how many days a file deleted now can be brought back; `null` when the
 * rules do not promise one number: none says it, or a narrower one that may
 * reach this file takes it sooner.
 */
export function restoreDays(rules, key) {
  const days = least(rules, 'noncurrentDays');
  const sooner = rules.some((r) => r.enabled && r.noncurrentDays != null && r.noncurrentDays < days && key.startsWith(r.prefix || ''));
  return sooner ? null : days;
}

/** Which of the settings a person sees differ between two sets of rules: `[{ field, before, after }]`. */
export function cleanupChanges(before, after) {
  const [a, b] = [cleanupOf(before), cleanupOf(after)];
  const own = (rules) => JSON.stringify(rules.filter((r) => !isWhole(r) || r.expireDateMs != null));
  const days = Object.keys(NEW_ID).filter((f) => a[f] !== b[f]).map((field) => ({ field, before: a[field], after: b[field] }));
  return own(before) === own(after) ? days : [...days, { field: 'others', before: a.others, after: b.others }];
}

const NEW_ID = { noncurrentDays: PREVIOUS_ID, abortUploadsDays: UPLOADS_ID, expireDays: EXPIRE_ID };

/** The rules after one of the three days is set for the whole bucket; `null` takes it away. */
export function withDays(rules, field, days) {
  let placed = false;
  const next = rules.map((r) => {
    if (!isWhole(r) || r[field] == null) return r;
    // Two rules may say the same thing twice; one of them is enough.
    const value = placed ? null : days;
    placed = true;
    return { ...r, [field]: value, ...(field === 'noncurrentDays' && value == null ? { noncurrentKeep: null } : {}) };
  }).filter((r, i) => r === rules[i] || says(r));
  if (!placed && days != null) next.push({ id: freeId(rules, NEW_ID[field]), enabled: true, prefix: '', tags: [], [field]: days });
  return next;
}

function freeId(rules, id) {
  let name = id;
  for (let i = 2; rules.some((r) => r.id === name); i += 1) name = `${id}-${i}`;
  return name;
}

/** A whole number of days from 1 to 36500; `null` = empty, `NaN` = not a number of days. */
export function parseDays(text) {
  const typed = String(text ?? '').trim();
  if (!typed) return null;
  const n = /^\d{1,5}$/.test(typed) ? Number(typed) : NaN;
  return n >= 1 && n <= 36500 ? n : NaN;
}

// ---- "Ochrona" ----

const termOf = (retention) => (retention ? (retention.years ? `y${retention.years}` : `d${retention.days}`) : 'y1');
export const retentionOf = (draft) => ({ mode: draft.mode, years: draft.term[0] === 'y' ? Number(draft.term.slice(1)) : null, days: draft.term[0] === 'd' ? Number(draft.term.slice(1)) : null });

/** What the form shows for the settings of a bucket. */
export function draftOf(config) {
  const days = cleanupOf(config.cleanup).noncurrentDays;
  return {
    versions: config.versioning === 'enabled',
    days: days == null ? '' : String(days),
    lock: config.objectLock && Boolean(config.defaultRetention),
    term: termOf(config.defaultRetention),
    mode: config.defaultRetention?.mode || 'GOVERNANCE',
  };
}

/** The form over settings that somebody has changed meanwhile: what was touched here stays, the rest is theirs. */
export function rebase(before, draft, after) {
  const [was, now] = [draftOf(before), draftOf(after)];
  return Object.fromEntries(Object.keys(now).map((f) => [f, draft[f] === was[f] ? now[f] : draft[f]]));
}

/**
 * What has to be saved, in the order the server takes it: versions before the
 * ban that needs them. Empty when the form says what is already there. Rules
 * are saved with the mark of the ones that were read: no save is made on
 * rules somebody has changed since.
 */
export function protectionSteps(config, draft) {
  const was = draftOf(config);
  const steps = [];
  if (draft.versions !== was.versions) steps.push({ part: 'versions', name: 'BucketVersioningSet', fields: { enabled: draft.versions } });
  if (draft.versions && draft.days !== was.days) steps.push({ part: 'days', name: 'BucketCleanupSet', fields: { rules: withDays(config.cleanup, 'noncurrentDays', parseDays(draft.days)), revision: config.cleanupRevision } });
  const sameTerm = draft.term === was.term && draft.mode === was.mode;
  if (draft.lock !== was.lock || (draft.lock && !sameTerm)) steps.push({ part: 'lock', name: 'BucketLockSet', fields: { objectLock: true, defaultRetention: draft.lock ? retentionOf(draft) : null } });
  return steps;
}

/** What has to be agreed to first: `lock` (it cannot be taken back), `compliance` (nobody can shorten it). */
export function protectionAsks(config, draft) {
  const step = protectionSteps(config, draft).find((s) => s.part === 'lock');
  if (!step || !draft.lock) return null;
  if (draft.mode === 'COMPLIANCE') return 'compliance';
  return config.objectLock ? null : 'lock';
}
