// ===== File: modules/s3/rights.js - the server's answer about rights, as buttons and sentences =====
//
// `BucketRights` and `KeyRights` say what a person or a key may do and why
// (S3-7-KOMUNIKATY.md §4). The page never works a right out from a role: what
// the answer does not allow is missing, or switched off with the reason.

import { T, fmtDay, fmtList, folderShown } from '/js/modules/s3/format.js';

/** Why somebody has a right or lacks it. */
export const GROUNDS = [
  'owner', 'org_admin', 'acl', 'acl_deny', 'policy', 'policy_deny', 'policy_no_lock', 'role', 'key_scope', 'key_address',
  'no_grant', 'person_only', 'not_administrator', 'compliance_never', 'tables_bucket',
];

const NONE = { allowed: false, folders: [], except: [], reason: { code: 'no_grant', params: {} } };

export const byAction = (rights) => Object.fromEntries((rights || []).map((r) => [r.action, r]));

function matches(entry, key) {
  if (/[*?]/.test(entry)) {
    const re = entry.replace(/[.+^${}()|[\]\\]/g, '\\$&').replace(/\*/g, '[\\s\\S]*').replace(/\?/g, '[\\s\\S]');
    return new RegExp(`^${re}$`).test(key);
  }
  return entry.endsWith('/') ? key.startsWith(entry) : key === entry;
}

/** Whether a right holds for one key or folder: the longest entry that names the place decides, else the whole bucket. */
export function allowedAt(right, key = '') {
  const r = right || NONE;
  let best = { length: -1, allowed: r.allowed === true };
  const look = (entries, allowed) => {
    for (const e of entries || []) if (matches(e, key) && e.length >= best.length) best = { length: e.length, allowed };
  };
  look(r.folders, true);
  look(r.except, false);
  return best.allowed;
}

export const anywhere = (right) => right?.allowed === true || (right?.folders || []).length > 0;

/** What protects a version now: `{ known, until, hold, mode, on }`; a retention that has passed protects nothing. */
export function guardOf(entry, nowMs = Date.now()) {
  const p = entry?.protection || {};
  const until = p.untilMs != null && Number(p.untilMs) > nowMs ? Number(p.untilMs) : null;
  return { known: p.known !== false, until, mode: until ? p.mode : null, hold: p.legalHold === true, on: until != null || p.legalHold === true };
}

/** "Nie można usunąć do 18.12.2027", or the legal hold; empty when nothing protects the file. */
export function guardText(guard) {
  if (guard.hold && guard.until) return T('guard.hold_until', { day: fmtDay(guard.until) });
  if (guard.hold) return T('guard.hold');
  return guard.until ? T('guard.until', { day: fmtDay(guard.until) }) : '';
}

/**
 * The buttons of one file: `{ download, link, remove, restore, purge, protect,
 * tags, describe }`, each `null` (not shown) or `{ off }` with the reason it cannot be
 * pressed now. `rights` is `byAction(...)`.
 */
export function fileButtons(rights, entry, { old = false, nowMs = Date.now() } = {}) {
  const key = entry.key;
  const may = (action) => allowedAt(rights[action], key);
  const guard = guardOf(entry, nowMs);
  const on = { off: '' };
  const gone = Boolean(entry.deleted);
  return {
    download: !gone && may('read') ? on : null,
    link: !gone && !old && may('read') ? on : null,
    // Protection first, also where a delete marker would only hide the file. An older version goes for good, which is a right of its own.
    remove: !gone && may(old ? 'purge' : 'delete') ? { off: guard.on ? T('file.locked_first') : '' } : null,
    restore: (gone ? entry.deleted.lastVersionId : old) && may('write') ? on : null,
    purge: gone && may('purge') ? on : null,
    protect: !gone && may('protect') ? on : null,
    tags: !gone && may('write') ? on : null,
    describe: !gone && may('write') ? on : null,
  };
}

/** Why, in words: "ma taki wpis na liście dostępu". */
export function groundText(reason) {
  const code = reason?.code;
  const p = reason?.params || {};
  if (!GROUNDS.includes(code)) return '';
  if ((code === 'acl' || code === 'acl_deny') && p.via === 'group') return T(`ground.${code}_group`, { group: p.group || '' });
  return T(`ground.${code}`);
}

/** Where one right holds: the whole bucket or some folders, and where it does not. `null` = nowhere. */
export function scopeOf(right) {
  if (!anywhere(right)) return null;
  return { folders: right.allowed ? [] : [...right.folders].sort(), except: [...(right.except || [])].sort() };
}
export const sameScope = (a, b) => JSON.stringify(a) === JSON.stringify(b);
const named = (folders) => ({ n: folders.length, list: fmtList(folders.map(folderShown)) });
/** "folder badania/2026 oprócz robocze", empty for the whole bucket. */
export const scopeText = (scope) => [scope.folders.length ? T('scope.folders', named(scope.folders)) : '', scope.except.length ? T('scope.except', named(scope.except)) : ''].filter(Boolean).join(' ');

/**
 * What may be read and what may be written, each with the place it holds in.
 * One line when both hold in the same place, else two: "czytanie" in a whole
 * bucket and "zapis" in one folder are not "czytanie i zapis".
 */
export function scopeLines({ read, write }) {
  const r = scopeOf(read);
  const w = scopeOf(write);
  const line = (level, scope) => [level, scopeText(scope)].filter(Boolean).join(', ');
  if (r && w && sameScope(r, w)) return [line(T('level.write'), r)];
  return [r ? line(T('level.read'), r) : '', w ? line(T(r ? 'action.write' : 'level.write_only'), w) : ''].filter(Boolean);
}

const everywhere = (right) => right?.allowed === true && !right.except?.length;

/**
 * "Teraz: czytanie i zapis, bo należy do grupy Zakład Radiologii." Who
 * administers a bucket does not see its files by that alone, so the two are
 * said apart unless the person has both.
 */
export function nowText(rights) {
  const r = byAction(rights);
  const files = scopeLines(r);
  const runs = r.settings?.allowed === true;
  const all = runs && everywhere(r.read) && everywhere(r.write);
  const said = (level, reason) => { const why = groundText(reason); return T(why ? 'access.now_because' : 'access.now', { level, why }); };
  // The files are the greater part of it: without that reason the full rights would end.
  if (all) return said(T('level.full'), r.write.reason);
  if (runs && !files.length) return said(T('level.settings_only'), r.settings.reason);
  const main = [r.write, r.read].find((x) => x?.allowed);
  // Rights to some folders only have no one reason; their absence elsewhere is not one.
  const now = said(files.join('; ') || T('level.none'), main || !files.length ? (main || r.read)?.reason : null);
  return runs ? `${now} ${T('access.now_settings')}` : now;
}

/** What a reader may do in a bucket of the list: "czytanie", "czytanie, folder badania/2026". */
export const placeText = (rights) => scopeLines(rights).join('; ') || T('level.none');
