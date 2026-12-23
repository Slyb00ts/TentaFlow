// ===== File: modules/s3/occupancy-model.js - how full a place is day by day, when its room ends, and what takes it =====

import { uiLocale } from '/js/lib/date-format.js';
import { dateTimeFormat } from '/js/lib/intl-cache.js';
import { T, fmtDay, fmtSize } from '/js/modules/s3/format.js';
import { diskOf, nodeState } from '/js/modules/s3/node-model.js';
import { escapeHtml } from '/js/utils.js';

const DAY_MS = 86_400_000;

// ---- whose room ----

/** "node:<id>", "bucket:<name>" and "all", as the address and the list write them: `{ kind, id }`. */
export function readOf(text) {
  const [, kind, id] = /^(node|bucket):(.+)$/.exec(text || '') || [];
  if (kind) return { kind, id };
  return text === 'all' ? { kind: 'all', id: '' } : null;
}

/** What a person may choose: the servers that work, everything together, and the buckets they manage. */
export function placesOf({ admin, hosts }, buckets) {
  const servers = hosts.filter((h) => nodeState(h) === 'ok');
  return [
    ...servers.map((h) => [`node:${h.nodeId}`, T('held.of_server', { name: h.name || T('node.unnamed') })]),
    ...(admin ? [['all', T('held.of_all')]] : []),
    // Who manages a bucket is told its limit, whoever else may use it is not.
    ...buckets.filter((b) => admin || b.quota).map((b) => [`bucket:${b.name}`, T('held.of_bucket', { name: b.name })]),
  ];
}

/** The place shown first: the server with the least room left. */
export function firstPlace({ hosts }, places) {
  const [fullest] = hosts.filter((h) => nodeState(h) === 'ok' && diskOf(h)).sort((a, b) => diskOf(b).share - diskOf(a).share);
  return fullest ? `node:${fullest.nodeId}` : places[0]?.[0] || '';
}

// ---- what is to come ----

const long = (ms, year = true) => dateTimeFormat(uiLocale(), { day: 'numeric', month: 'long', ...(year ? { year: 'numeric' } : {}) }).format(new Date(ms));
const yearOf = (ms) => new Date(ms).getFullYear();
/** "18 marca 2027", without the year next to a day of the same one. */
const besides = (ms, other) => long(ms, yearOf(ms) !== yearOf(other));

/** The sentence at the top and the one under it: `{ title, sub }`. */
export function saidOf({ outlook }, kind) {
  const { state, weekly } = outlook;
  const [first, likely, last, from] = [outlook.firstMs, outlook.likelyMs, outlook.lastMs, outlook.fromMs].map(Number);
  if (state === 'ends') {
    return {
      title: T('held.ends', { day: long(likely) }),
      sub: first === last ? T('held.if_so') : T('held.between', { first: besides(first, likely), last: besides(last, likely) }),
    };
  }
  if (state === 'far') return { title: T('held.far'), sub: T('held.if_so') };
  if (state === 'full') return { title: T('held.full'), sub: T(kind === 'node' ? 'held.full_server' : 'held.full_limit') };
  if (state === 'early') return { title: T('held.early'), sub: T('held.early_from', { day: long(from) }) };
  if (state === 'unsteady') return { title: T('held.unsteady'), sub: T('held.unsteady_why') };
  return { title: weekly == null ? T('held.still') : T('held.weekly', { size: fmtSize(weekly) }), sub: T(kind === 'bucket' ? 'held.open_bucket' : 'held.open_all') };
}

// ---- the chart ----

/** The days with a mark under them: beginnings of months, or some days of a short time. */
function marksOf(from, to) {
  const days = (to - from) / DAY_MS;
  if (days <= 62) {
    const step = Math.max(1, Math.ceil(days / 6)) * DAY_MS;
    return { at: Array.from({ length: Math.floor((to - from) / step) + 1 }, (_, i) => from + i * step), format: { day: 'numeric', month: 'short' } };
  }
  const every = Math.ceil(days / 30.4 / 8);
  const at = [];
  for (const d = new Date(new Date(from).getFullYear(), new Date(from).getMonth() + 1, 1); d.getTime() <= to; d.setMonth(d.getMonth() + every)) at.push(d.getTime());
  return { at, format: { month: 'short', ...(days > 330 ? { year: '2-digit' } : {}) } };
}

/** What `tf-line-chart` draws; `null` while a single day is known. */
export function chartOf({ days, room, outlook }, kind) {
  if (days.length < 2) return null;
  const held = days.map((d) => ({ x: Number(d.atMs), y: Number(d.bytes) }));
  const now = held[held.length - 1];
  const ends = outlook.state === 'ends';
  const [from, to] = [held[0].x, ends ? Number(outlook.lastMs) : now.x];
  const top = room == null ? null : Number(room);
  // Round numbers of the unit people read, not of bytes.
  const unit = 1024 ** Math.max(0, Math.floor(Math.log2(Math.max(1, top || 0, ...held.map((p) => p.y))) / 10));
  const scaled = (points) => points.map((p) => ({ x: p.x, y: p.y / unit }));
  const line = (id, name, tone, style, points, showInLegend = true) => ({ id, name, tone, style, showInLegend, points: scaled(points) });
  const until = (id, ms, tone, shown) => line(id, T(`held.line_${id}`), tone, 'dotted', [now, { x: Number(ms), y: top }], shown);
  const marks = marksOf(from, to);
  const size = (v) => fmtSize(Math.round(v * unit));
  return {
    series: [
      line('held', T('held.line_held'), 'accent', 'solid', held),
      ...(ends ? [until('likely', outlook.likelyMs, 'accent', true), ...(outlook.firstMs === outlook.lastMs ? [] : [until('first', outlook.firstMs, 'muted', false), until('last', outlook.lastMs, 'muted', false)])] : []),
      ...(top == null ? [] : [line('room', T(kind === 'node' ? 'held.line_disk' : 'held.line_limit', { size: fmtSize(top) }), 'warning', 'dashed', [{ x: from, y: top }, { x: to, y: top }])]),
    ],
    xAxis: { scale: 'time', min: from, max: to, tickValues: marks.at, format: (v) => dateTimeFormat(uiLocale(), marks.format).format(new Date(v)) },
    yAxis: { min: 0, ticks: 5, format: size },
    tooltip: { format: (x, items) => [fmtDay(x), ...items.map((i) => `${i.seriesName}: ${size(i.y)}`)].map(escapeHtml).join('<br>') },
  };
}

// ---- what takes the room ----

/** Where a person does something about it. */
const SECTION = { versions: 'protection', old: 'settings', uploads: 'settings' };
export const spareRows = (spare, hrefOf) => spare.map((s) => ({ id: `${s.bucket}:${s.what}`, name: T(`held.spare_${s.what}`), bucket: s.bucket, size: fmtSize(s.bytes), href: hrefOf({ bucket: s.bucket, section: SECTION[s.what] }) }));
