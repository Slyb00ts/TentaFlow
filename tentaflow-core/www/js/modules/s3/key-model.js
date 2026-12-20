// ===== File: modules/s3/key-model.js - a key in the words of the console: its state, what it may do, the request that makes one =====

import { T, daysLeft, fmtDay, fmtList, folderPath, folderShown } from '/js/modules/s3/format.js';
import { isPattern } from '/js/modules/s3/access-model.js';
import { sameScope, scopeOf } from '/js/modules/s3/rights.js';

/** From this many days before its end a key is said to be ending, and an exchange offers a new end. */
export const SOON_DAYS = 30;
/** More buckets than this are counted, not named. */
const NAMED = 3;

const ends = (key) => (key.expiresAtMs == null ? null : Number(key.expiresAtMs));

/** `{ state, text, tone }`; `state` is `ok`, `soon`, `ended` or `off`. */
export function keyState(key, nowMs = Date.now()) {
  const end = ends(key);
  if (key.status !== 'active') return { state: 'off', text: T('key.off'), tone: 'neutral' };
  if (end != null && end <= nowMs) return { state: 'ended', text: T('key.ended'), tone: 'err' };
  const days = end == null ? Infinity : daysLeft(end, nowMs);
  if (days <= SOON_DAYS) return { state: 'soon', text: T('key.soon', { n: days }), tone: 'warn' };
  return { state: 'ok', text: T('key.ok'), tone: 'ok' };
}

export const untilText = (key) => (ends(key) == null ? T('key.no_end') : fmtDay(ends(key)));

/** A key that is not narrowed to buckets, folders or reading may do what its person may. */
export const isFree = (scope) => !scope.buckets.length && !scope.prefixes.length && (!scope.actions.length || (scope.actions.includes('read') && scope.actions.includes('write')));

/** Where a key gets in, from a whole `KeyRights` answer: `[{ bucket, read, write }]`; `null` is "not known": a silent node may hold buckets the key gets into. */
export function placesOfAnswer(answer, id) {
  const places = answer.keys.get(id) || [];
  return places.length || !(answer.incomplete || answer.away.length) ? places : null;
}

const asOne = (sentences) => sentences.filter(Boolean).map((s, i) => (i ? s.charAt(0).toLocaleLowerCase() + s.slice(1) : s)).join(', ');

/**
 * "Czyta i zapisuje w cmc-his-fhir i folderze his w lakehouse-bronze". What is
 * read in one place and written in another is said as two things.
 */
export function placesText(places) {
  if (!places.length) return T('key.nowhere');
  const rw = []; const r = []; const w = [];
  for (const p of places) {
    const [read, write] = [scopeOf(p.read), scopeOf(p.write)];
    const at = (scope) => ({ bucket: p.bucket, ...scope });
    if (read && write && sameScope(read, write)) rw.push(at(read));
    else {
      if (read) r.push(at(read));
      if (write) w.push(at(write));
    }
  }
  if (places.length > NAMED) {
    const both = places.filter((p) => scopeOf(p.read) && scopeOf(p.write)).length;
    const reads = places.filter((p) => scopeOf(p.read) && !scopeOf(p.write)).length;
    const writes = places.length - both - reads;
    const partly = [...rw, ...r, ...w].some((s) => s.folders.length || s.except.length);
    return asOne([both && T('key.many_rw', { n: both }), reads && T('key.many_r', { n: reads }), writes && T('key.many_w', { n: writes }), partly && T('key.partly')]);
  }
  const list = (folders) => fmtList(folders.map(folderShown));
  const named = (all, kind) => fmtList(all.map((s) => (s.folders.length ? T(`key.folder_${kind}`, { n: s.folders.length, folders: list(s.folders), bucket: s.bucket }) : s.bucket)
    + (s.except.length ? ` ${T('scope.except', { n: s.except.length, list: list(s.except) })}` : '')));
  return asOne([rw.length && T('key.rw_in', { list: named(rw, 'rw') }), r.length && T('key.r_in', { list: named(r, 'r') }), w.length && T('key.w_in', { list: named(w, 'rw') })]);
}

/** Whose key it is: `{ mine, person }` in the list and on its page. */
export function ownerText(key, { meId, people, projects }) {
  if (key.kind === 'service') return T('key.of_program');
  if (key.kind === 'project') return T('key.of_project', { name: projects.find((p) => p.id === key.projectId)?.name || key.projectId });
  if (key.userId === meId) return T('key.mine');
  const name = people.find((u) => u.id === key.userId)?.name;
  return name ? T('key.of_person', { name }) : T('key.of_somebody');
}

/** The line under a key's name; `places` is `null` until the server has said what the key may do. */
export function keyNote(key, places, known) {
  if (key.kind === 'service') return places ? placesText(places) : '';
  const owner = ownerText(key, known);
  if (key.kind === 'user' && isFree(key.scope)) return T(key.userId === known.meId ? 'key.mine_free' : 'key.person_free', { owner });
  const what = places ? placesText(places) : '';
  return asOne([owner, what]);
}

// ---- a new key ----

/** Whether one bucket of a new key says where the key gets in: whole, or at least one folder that can be written down. */
export const limitFits = ({ folders }) => !folders || (folders.length > 0 && !folders.some(isPattern));

/**
 * The folders of a new key as the server keeps them, `bucket/folder/`.
 * `places` are `{ bucket, folders }`, `folders: null` for a whole bucket.
 * Beside a bucket with folders a whole one is written as `bucket/`: only
 * because the person chose "whole bucket" for it.
 */
export function keyPrefixes(places) {
  if (places.every((p) => !p.folders)) return [];
  return [...new Set(places.flatMap((p) => (p.folders ? p.folders.map((f) => `${p.bucket}/${folderPath(f)}`) : [`${p.bucket}/`])))];
}

/**
 * `KeyCreate` for the form. A program gets its rights as entries of the
 * buckets' access lists (they outlive an exchange of the key); a person's or
 * a project's key has no rights of its own and is only narrowed.
 */
export function keyRequest({ kind, name, projectId, places, write, addresses, admin, create, expiresAtMs }) {
  const program = kind === 'service';
  const buckets = places.map((p) => p.bucket);
  const actions = write ? ['read', 'write'] : ['read'];
  return {
    spec: {
      kind, name, projectId: kind === 'project' ? projectId : null, expiresAtMs,
      scope: { buckets: program ? [] : buckets, prefixes: keyPrefixes(places), actions: program ? [] : actions, createBuckets: program && create, sourceIps: addresses },
    },
    grants: program ? buckets.map((bucket) => ({ bucket, actions: admin ? [...actions, 'admin'] : actions })) : [],
  };
}

/** The last day of next year: far enough to forget about, near enough to come back to. */
export const suggestedEnd = (nowMs = Date.now()) => `${new Date(nowMs).getFullYear() + 1}-12-31`;

/** The file with a key a person keeps for a program, in the form every S3 tool reads. */
export const keyFile = ({ name, accessKeyId, secret, url, region }) => [
  `[${name}]`, `aws_access_key_id = ${accessKeyId}`, `aws_secret_access_key = ${secret}`, ...(region ? [`region = ${region}`] : []), ...(url ? [`endpoint_url = ${url}`] : []), '',
].join('\n');
