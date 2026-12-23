// ===== File: modules/s3/node-model.js - what "Magazyn danych" says about the nodes that keep its files =====

import { T, fmtSize, fmtUsed } from '/js/modules/s3/format.js';
import { errorText, localError } from '/js/modules/s3/errors.js';

const bytes = (v) => (v == null ? null : Number(v));

/**
 * `ok`, `off` (an administrator turned it off), `broken` (it is on and does
 * not work) or `silent` (it does not answer, so nothing more is known).
 */
export function nodeState(host) {
  if (!host.online) return 'silent';
  if (host.enabled === false) return 'off';
  if (host.running == null) return 'silent';
  return host.running ? 'ok' : 'broken';
}

/** `{ total, free, used, share }` of the disk; null for a node that did not say. */
export function diskOf(host) {
  const total = bytes(host.totalBytes);
  const free = bytes(host.freeBytes);
  if (!total || free == null) return null;
  const used = Math.max(0, total - free);
  return { total, free, used, share: used / total };
}

/** "Zajęte 1,3 z 7,4 GiB, wolne 6,1 GiB" */
export const diskText = (disk) => T('node.disk', { used: fmtUsed(disk.used, disk.total), free: fmtSize(disk.free) });

/** The room of all nodes that work, together: `{ nodes, total, free }`. */
export function together(hosts) {
  const disks = hosts.filter((h) => nodeState(h) === 'ok').map(diskOf).filter(Boolean);
  const sum = (what) => disks.reduce((all, d) => all + d[what], 0);
  return { nodes: disks.length, total: sum('total'), free: sum('free') };
}

/** A problem the server found with a node, as a sentence. */
export const problemText = (problem) => errorText(localError(problem.code, problem.params || {}));

/** The field of the window a problem belongs to; empty for one of the whole. */
export function fieldOf(code) {
  if (code.startsWith('folder_')) return 'folder';
  if (code.startsWith('port_')) return 'port';
  if (code.startsWith('certificate_')) return 'cert';
  if (code.startsWith('index_db_')) return 'index';
  return { address_wrong: 'reach', public_address: 'address' }[code] || '';
}

/** `{ ip, port }` of `0.0.0.0:9000` or `[::]:9000`. */
export function splitBind(bind) {
  const at = String(bind).lastIndexOf(':');
  return { ip: bind.slice(0, at), port: bind.slice(at + 1) };
}

/** The settings with what the window's fields say. */
export function withFields(settings, { folder, port, ip, address, cert, key, index }) {
  const text = (v) => String(v ?? '').trim();
  return {
    ...settings,
    volumePath: text(folder),
    bind: `${ip}:${text(port)}`,
    publicUrl: text(address) || null,
    tlsCertPath: text(cert) || null,
    tlsKeyPath: text(key) || null,
    indexDb: index || null,
  };
}

/** Where the list of files for the search is kept, as the value of a choice; empty for a file on the node. */
export const indexValue = (db) => (db ? JSON.stringify([db.instanceId, db.orgId, db.bridgeId]) : '');
export function indexOf(value) {
  if (!value) return null;
  const [instanceId, orgId, bridgeId] = JSON.parse(value);
  return { instanceId, orgId, bridgeId };
}

export const isPort = (text) => /^\d{1,5}$/.test(String(text).trim()) && Number(text) >= 1 && Number(text) <= 65535;
