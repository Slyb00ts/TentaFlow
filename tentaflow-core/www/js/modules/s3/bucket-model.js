// ===== File: modules/s3/bucket-model.js - what the list and the page of a bucket say about it =====

import { T, fmtSize, fmtUsed } from '/js/modules/s3/format.js';

/** The kinds of data a new bucket is made for, in the order of the window; the server's templates have the same ids. */
export const KINDS = ['dicom', 'histopathology', 'omics', 'his-fhir', 'bronze', 'silver', 'gold', 'projects', 'export', 'other'];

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
  return { name: address?.name || '', known, free, down: known && (host?.online === false || address?.running === false) };
}

const isSilent = (info, store, away) => nodeOf(info.homeNode, store).down || away.some((n) => n.nodeId === info.homeNode);

/**
 * `ok`, `full` (running out of room), `silent` (its node does not answer) or
 * `off` (its settings do not read, so the store lets nobody in). `away` are
 * the nodes that did not answer when the list was read.
 */
export function stateOf(info, store, away = []) {
  if (isSilent(info, store, away)) return 'silent';
  if (info.unreadable) return 'off';
  const { share } = roomOf(info);
  return share != null && share >= FULL_FROM ? 'full' : 'ok';
}

/** Nodes that do not answer, with the buckets they hold: `[{ name, buckets: n }]`. */
export function silentNodes(buckets, store, away = []) {
  const out = new Map();
  for (const b of buckets) {
    if (!isSilent(b, store, away)) continue;
    const name = nodeOf(b.homeNode, store).name || away.find((n) => n.nodeId === b.homeNode)?.name || b.homeNode;
    out.set(b.homeNode, { name, buckets: (out.get(b.homeNode)?.buckets || 0) + 1 });
  }
  return [...out.values()];
}

/** The name a bucket may have, checked as it is typed: lowercase letters, digits, dots and hyphens, 3 to 63 of them. */
export const isBucketName = (name) => /^[a-z0-9][a-z0-9.-]{1,61}[a-z0-9]$/.test(name) && !name.includes('..') && !/^\d+\.\d+\.\d+\.\d+$/.test(name);
