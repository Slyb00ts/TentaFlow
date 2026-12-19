// ===== File: modules/s3/key-model.js - a key in the words of the console: its state, what it may do, the request that makes one =====

import { T, daysLeft, fmtDay, fmtList, folderName } from '/js/modules/s3/format.js';
import { folderPath, isPattern } from '/js/modules/s3/access-model.js';
import { anywhere } from '/js/modules/s3/rights.js';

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

const foldersOf = (right) => (right.allowed ? [] : right.folders || []);

/** Where and how a key gets in, from `KeyRights`: `[{ bucket, write, folders }]`. */
export const keyPlaces = (buckets) => buckets.map((b) => {
  const write = anywhere(b.write);
  return { bucket: b.bucket, write, folders: foldersOf(write ? b.write : b.read) };
});

/** The same from a whole answer; `null` is "not known": a silent node may hold buckets the key gets into. */
export function placesOfAnswer(answer, id) {
  const places = keyPlaces(answer.keys.get(id) || []);
  return places.length || !(answer.incomplete || answer.away.length) ? places : null;
}

/** "Czyta i zapisuje w cmc-his-fhir i folderze his w lakehouse-bronze" */
export function placesText(places) {
  if (!places.length) return T('key.nowhere');
  const rw = places.filter((p) => p.write);
  const r = places.filter((p) => !p.write);
  if (places.length > NAMED) {
    return rw.length && r.length ? T('key.many_both', { rw: rw.length, r: r.length }) : T(rw.length ? 'key.many_rw' : 'key.many_r', { n: places.length });
  }
  const named = (list, kind) => fmtList(list.map((p) => (p.folders.length ? T(`key.folder_${kind}`, { n: p.folders.length, folders: fmtList(p.folders.map(folderName)), bucket: p.bucket }) : p.bucket)));
  if (rw.length && r.length) return T('key.rw_and_r', { rw: named(rw, 'rw'), r: named(r, 'r') });
  return rw.length ? T('key.rw_in', { list: named(rw, 'rw') }) : T('key.r_in', { list: named(r, 'r') });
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
  return what ? `${owner}, ${what.charAt(0).toLocaleLowerCase()}${what.slice(1)}` : owner;
}

// ---- a new key ----

/**
 * The folders of a new key as the server keeps them, `bucket/folder/`.
 * `typed` are entries of the field: a folder alone belongs to the only chosen
 * bucket, with several it needs the bucket in front. A bucket no entry names
 * is open whole, so it is listed as `bucket/`. `wrong` are entries that name
 * no chosen bucket.
 */
export function keyPrefixes(buckets, typed) {
  const wrong = [];
  const prefixes = [];
  for (const entry of typed) {
    const named = buckets.find((b) => entry.startsWith(`${b}/`) && folderPath(entry.slice(b.length + 1)));
    const folder = folderPath(named ? entry.slice(named.length + 1) : entry);
    const bucket = named || (buckets.length === 1 ? buckets[0] : null);
    if (!bucket || !folder || isPattern(folder)) wrong.push(entry);
    else prefixes.push(`${bucket}/${folder}`);
  }
  if (!prefixes.length) return { prefixes: [], wrong };
  const whole = buckets.filter((b) => !prefixes.some((p) => p.startsWith(`${b}/`))).map((b) => `${b}/`);
  return { prefixes: [...new Set([...prefixes, ...whole])], wrong };
}

/**
 * `KeyCreate` for the form. A program gets its rights as entries of the
 * buckets' access lists (they outlive an exchange of the key); a person's or
 * a project's key has no rights of its own and is only narrowed.
 */
export function keyRequest({ kind, name, projectId, buckets, write, folders, addresses, admin, create, expiresAtMs }) {
  const program = kind === 'service';
  const { prefixes } = keyPrefixes(buckets, folders);
  const actions = write ? ['read', 'write'] : ['read'];
  return {
    spec: {
      kind, name, projectId: kind === 'project' ? projectId : null, expiresAtMs,
      scope: { buckets: program ? [] : buckets, prefixes, actions: program ? [] : actions, createBuckets: program && create, sourceIps: addresses },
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
