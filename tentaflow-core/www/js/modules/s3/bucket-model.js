// ===== File: modules/s3/bucket-model.js - what the list and the page of a bucket say about it =====

import { T, fmtSize, fmtUsed } from '/js/modules/s3/format.js';

/** The kinds of data a new bucket is made for, in the order of the window; the server's templates have the same ids. */
export const KINDS = ['dicom', 'descriptions', 'histopathology', 'omics', 'his-fhir', 'bronze', 'silver', 'gold', 'projects', 'export', 'other'];

/** From this part of its limit a bucket is said to be running out of room. */
const FULL_FROM = 0.9;

/** The kind of data a bucket was made for; empty for one made by a program. */
export const kindText = (kind) => (KINDS.includes(kind) ? T(`kind.${kind}`) : '');

const bytes = (v) => (v == null ? null : Number(v));

/** `{ used, limit, share }`: `used` is what counts toward the limit, old versions too; `null` while the node of the bucket has not said. */
export function roomOf(info) {
  const used = bytes(info.used?.bytes);
  const limit = bytes(info.quota?.bytes);
  return { used, limit, share: used != null && limit ? used / limit : null };
}

export function roomText(info) {
  const { used, limit } = roomOf(info);
  if (limit) return used == null ? T('size.limit', { limit: fmtSize(limit) }) : used === 0 ? T('size.empty_limit', { limit: fmtSize(limit) }) : fmtUsed(used, limit);
  return used == null ? '' : used === 0 ? T('size.empty') : fmtSize(used);
}

/**
 * Whether the node of a bucket can serve it: `{ down, name }`. `store` is what
 * the console read about the instance (`hosts`, `addresses`).
 */
export function nodeOf(nodeId, store) {
  const address = store.addresses.find((a) => a.nodeId === nodeId);
  const host = (store.hosts || []).find((h) => h.nodeId === nodeId);
  const known = Boolean(address || host);
  const free = host?.freeBytes == null ? null : Number(host.freeBytes);
  // `encrypted`, `not_encrypted`, `unknown`; null when the console was not told (not an administrator, or an older node).
  const encryption = host?.volumeEncryption || null;
  const away = host?.online === false;
  // The node answers and the store on it does not work; only an administrator is told the two apart.
  const stopped = known && host?.online === true && (host.enabled === false || address?.running === false);
  return { name: address?.name || host?.name || '', known, free, encryption, stopped, down: known && (away || address?.running === false || stopped) };
}

/** A limit no disk can hold: more than is used now and free on the node together. */
export const overFree = (limit, used, free) => Boolean(limit) && free != null && limit > (used || 0) + free;

/** Kinds of data that hold patients' data: they belong on a node whose disk is encrypted. */
export const PATIENT_KINDS = ['dicom', 'descriptions', 'histopathology', 'omics', 'his-fhir', 'bronze', 'silver'];

/**
 * Where a new bucket goes: `{ nodeId, say, warn }`. `chosen` is the node the
 * person picked, '' for "wybierz za mnie". For patients' data "wybierz za
 * mnie" means the encrypted disk with the most room; when no disk is known
 * to be encrypted, or the picked one is not, it is said, not hidden. `nodes`
 * are `[{ id, name, free, encryption }]` of the nodes that answer.
 */
export function placeOf(nodes, kind, chosen) {
  const told = nodes.some((n) => n.encryption);
  if (!PATIENT_KINDS.includes(kind) || !told) return { nodeId: chosen || null, say: '', warn: '' };
  if (chosen) {
    const n = nodes.find((x) => x.id === chosen);
    if (!n || n.encryption === 'encrypted') return { nodeId: chosen, say: '', warn: '' };
    return { nodeId: chosen, say: '', warn: T(n.encryption === 'not_encrypted' ? 'bucket.node_plain' : 'bucket.node_unsure', { name: n.name }) };
  }
  const safe = nodes.filter((n) => n.encryption === 'encrypted').sort((a, b) => (b.free ?? -1) - (a.free ?? -1));
  if (!safe.length) return { nodeId: null, say: '', warn: T('bucket.node_none_encrypted') };
  return { nodeId: safe[0].id, say: T('bucket.node_goes', { name: safe[0].name }), warn: '' };
}

const isSilent = (info, store, away) => nodeOf(info.homeNode, store).down || away.some((n) => n.nodeId === info.homeNode);

/**
 * `ok`, `damaged` (files came damaged this week and were refused), `full`
 * (running out of room), `silent` (its node does not answer),
 * `stopped` (the store does not work on its node) or `off` (its settings do
 * not read, so the store lets nobody in). `away` are the nodes that did not
 * answer when the list was read.
 */
export function stateOf(info, store, away = []) {
  if (nodeOf(info.homeNode, store).stopped) return 'stopped';
  if (isSilent(info, store, away)) return 'silent';
  if (info.unreadable) return 'off';
  // Who sent such a file has to send it again; room runs out slower than that.
  if (Number(info.damaged || 0)) return 'damaged';
  const { share } = roomOf(info);
  return share != null && share >= FULL_FROM ? 'full' : 'ok';
}

/** Nodes that do not answer, with the buckets they hold: `[{ name, buckets: n }]`. */
export const silentNodes = (buckets, store, away = []) => holders(buckets, store, away, 'silent');
/** The same for nodes that answer and on which the store does not work. */
export const stoppedNodes = (buckets, store, away = []) => holders(buckets, store, away, 'stopped');

function holders(buckets, store, away, state) {
  const out = new Map();
  for (const b of buckets) {
    if (stateOf(b, store, away) !== state) continue;
    const name = nodeOf(b.homeNode, store).name || away.find((n) => n.nodeId === b.homeNode)?.name || b.homeNode;
    out.set(b.homeNode, { name, buckets: (out.get(b.homeNode)?.buckets || 0) + 1 });
  }
  return [...out.values()];
}

/** The name a bucket may have, checked as it is typed: lowercase letters, digits, dots and hyphens, 3 to 63 of them. */
export const isBucketName = (name) => /^[a-z0-9][a-z0-9.-]{1,61}[a-z0-9]$/.test(name) && !name.includes('..') && !/^\d+\.\d+\.\d+\.\d+$/.test(name);
