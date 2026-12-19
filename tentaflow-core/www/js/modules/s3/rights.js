// ===== File: modules/s3/rights.js - the server's answer about rights, as buttons and sentences =====
//
// `BucketRights` and `KeyRights` say what a person or a key may do and why
// (S3-7-KOMUNIKATY.md §4). The page never works a right out from a role: what
// the answer does not allow is missing, or switched off with the reason.

import { T, fmtDay, fmtList, folderName } from '/js/modules/s3/format.js';

/** Why somebody has a right or lacks it. */
export const GROUNDS = [
  'owner', 'org_admin', 'acl', 'acl_deny', 'policy', 'policy_deny', 'policy_no_lock', 'role', 'key_scope', 'key_address',
  'no_grant', 'person_only', 'not_administrator', 'compliance_never',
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
 * tags }`, each `null` (not shown) or `{ off }` with the reason it cannot be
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
    // A delete marker hides a protected file too, but the server keeps the screen's promise: protection first.
    remove: !gone && may('delete') ? { off: guard.on ? T('file.locked_first') : '' } : null,
    restore: (gone ? entry.deleted.lastVersionId : old) && may('write') ? on : null,
    purge: gone && may('delete') ? on : null,
    protect: !gone && may('write') ? on : null,
    tags: !gone && may('write') ? on : null,
  };
}

function groundText(reason) {
  const code = reason?.code;
  const p = reason?.params || {};
  if (!GROUNDS.includes(code)) return '';
  if ((code === 'acl' || code === 'acl_deny') && p.via === 'group') return T(`ground.${code}_group`, { group: p.group || '' });
  return T(`ground.${code}`);
}

/** "czytanie i zapis", "czytanie", "pełne prawa", "nic": what the rights to files add up to in the whole bucket. */
export function levelText({ read, write, settings }) {
  if (read?.allowed && write?.allowed) return T(settings?.allowed ? 'level.full' : 'level.write');
  if (read?.allowed) return T('level.read');
  return write?.allowed ? T('level.write_only') : T('level.none');
}

/** "Teraz: czytanie i zapis, bo należy do grupy Zakład Radiologii." */
export function nowText(rights) {
  const r = byAction(rights);
  const main = r.settings?.allowed ? r.settings : r.write?.allowed ? r.write : r.read;
  const why = groundText(main?.reason);
  const folders = !r.read?.allowed && r.read?.folders?.length ? ` ${T('access.now_folders', { list: fmtList(r.read.folders.map(folderName)) })}` : '';
  return T(why ? 'access.now_because' : 'access.now', { level: levelText(r), why }) + folders;
}

/** What a reader may do in a bucket of the list: "czytanie", "czytanie, folder gold". */
export function placeText({ read, write }) {
  if (read.allowed || write.allowed || !(read.folders || []).length) return levelText({ read, write });
  const rw = (write.folders || []).length > 0 && read.folders.every((f) => write.folders.includes(f));
  return T('level.in_folders', { level: T(rw ? 'level.write' : 'level.read'), n: read.folders.length, list: fmtList(read.folders.map(folderName)) });
}
