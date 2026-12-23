// ===== File: modules/s3/keep-model.js - how long files stay in a bucket and what comes then, as a person sets and reads it =====

import { T, fmtDay, fmtWhenIn, isSoon } from '/js/modules/s3/format.js';
import { cleanupOf } from '/js/modules/s3/cleanup-model.js';
import { kindName, termText } from '/js/modules/s3/describe-model.js';

const DAY_MS = 86_400_000;
const HOUR_MS = 3_600_000;
/** In days; 0 = for as long as nobody deletes them. */
export const TERMS = [30, 60, 90, 0];
export const termOptions = () => TERMS.map((d) => [String(d), termText(d)]);

/** The moment a file goes: the server looks at them every full hour. */
const goesAt = (writtenMs, days, startsMs) => Math.max(startsMs, Math.ceil((writtenMs + days * DAY_MS) / HOUR_MS) * HOUR_MS);

// ---- a bucket ----

const thenText = (keeping) => (keeping.archive ? T('keep.then_archive', { name: keeping.archive }) : T('keep.then_deleted'));

/** "90 dni, potem do archiwum: archiwum-obrazow" */
export function keepText({ keeping, cleanup }) {
  if (keeping) return keeping.days ? `${termText(keeping.days)}, ${thenText(keeping)}` : T('keep.forever');
  // A rule of the cleanup that came before this setting is told where a person looks for it.
  const { expireDays } = cleanupOf(cleanup);
  return expireDays == null ? T('keep.forever') : `${termText(expireDays)}, ${T('keep.then_deleted')}`;
}
/** "Inny czas: DICOM bez terminu", empty when every file has the same. */
export function kindsText({ keeping }) {
  if (!keeping?.kinds.length) return '';
  const list = keeping.kinds.map((k) => `${kindName(k.kind)} ${termText(k.days)}`).join(', ');
  return T('keep.others', { list: !keeping.days && keeping.kinds.some((k) => k.days) ? `${list}, ${thenText(keeping)}` : list });
}

/**
 * What the window holds: `{ days, kinds: [{ kind, days }], then: 'remove' | 'archive' | '', archive }`. `days` is
 * `null` for a rule of the cleanup whose term is none of these.
 */
export function formOf({ keeping, cleanup }) {
  if (keeping) return { days: keeping.days, kinds: keeping.kinds.map((k) => ({ ...k })), then: keeping.archive ? 'archive' : 'remove', archive: keeping.archive || '' };
  const { expireDays } = cleanupOf(cleanup);
  if (expireDays == null) return { days: 0, kinds: [], then: '', archive: '' };
  return { days: TERMS.includes(expireDays) ? expireDays : null, kinds: [], then: 'remove', archive: '' };
}
/** `S3Keeping` as it is sent. */
export const keepingOf = (form) => ({ days: form.days, kinds: form.kinds, archive: form.then === 'archive' && form.archive ? form.archive : null });

/** The longest of some times: 0 has no end. */
const longest = (all) => (all.includes(0) ? 0 : Math.max(...all));
/** A file nobody has looked into yet may be of any kind, so it stays as long as the one that stays longest. */
const termOf = (form, file) => file.days ?? (file.kind ? form.kinds.find((k) => k.kind === file.kind)?.days ?? form.days : longest([form.days, ...form.kinds.map((k) => k.days)]));
/** Whether any file goes: only then a person has to say where. */
export const goesAny = (form, files) => Boolean(form.days || form.kinds.some((k) => k.days) || files.some((f) => f.days));

/**
 * What a setting does to the files that are here: `{ files, first, locked, sealed }`. `files` go, the first of them
 * at `first`; the others would, but are kept from deletion, or no copy of them can be made.
 */
export function whatGoes(form, files, startsMs) {
  const out = { files: 0, first: null, locked: 0, sealed: 0 };
  for (const f of files) {
    const days = termOf(form, f);
    if (!days) continue;
    const n = Number(f.files);
    if (f.locked) { out.locked += n; continue; }
    if (f.sealed && form.then === 'archive') { out.sealed += n; continue; }
    out.files += n;
    const at = goesAt(Number(f.oldestMs), days, Number(startsMs));
    if (out.first == null || at < out.first) out.first = at;
  }
  return out;
}
/** "jutro o 17:00", and the day alone when it is further away. */
export const whenText = (ms, nowMs = Date.now()) => (isSoon(ms, nowMs) ? fmtWhenIn(ms, nowMs) : fmtDay(ms));

/** Whether a rule of the cleanup takes finished files away: once this is set it does so no more. */
export const stopsCleanup = ({ keeping, cleanup }) => !keeping && cleanup.some((r) => r.enabled && (r.expireDays != null || r.expireDateMs != null));

/** The buckets that can be an archive of `name`: they keep earlier versions, so no copy takes the place of another. */
export const archivesFor = (name, buckets) => buckets.filter((b) => b.name !== name && b.versioning === 'enabled');

/** The kinds without a time of their own; those that are in the bucket come first. */
export function kindsLeft(form, files, all) {
  const here = [...new Set(files.map((f) => f.kind).filter((k) => all.includes(k)))];
  return [...here, ...all.filter((k) => !here.includes(k))].filter((k) => !form.kinds.some((x) => x.kind === k));
}

// ---- one file ----

/** What a person reads of a file that gets the time `days` now: also when that is over, nothing happens to it sooner than a day from now. */
export function newTermText(keeping, writtenMs, days) {
  if (!days) return T('keep.file_stays');
  return T(keeping.archive ? 'keep.file_archive' : 'keep.file_delete', { day: fmtDay(goesAt(writtenMs, days, Number(keeping.startsMs))) });
}

/** What the page of a file says of its time. */
export function fileText(keeping, nowMs = Date.now()) {
  if (keeping.dueMs == null) return T('keep.file_forever');
  const due = Number(keeping.dueMs);
  if (due > nowMs) return T(keeping.archive ? 'keep.file_archive' : 'keep.file_delete', { day: fmtDay(due) });
  if (keeping.locked) return T('keep.file_locked');
  return T(keeping.archive ? 'keep.file_waits' : 'keep.file_deleting');
}
