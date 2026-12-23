// ===== File: modules/s3/search-model.js - what is looked for: in the address of the page, and as the server is asked =====

import { endOfDay, parseSize } from '/js/modules/s3/format.js';

const PLAIN = ['name', 'kind', 'bucket', 'from', 'to', 'min', 'max'];
const FIELD = 'meta.';
/** A size typed without a unit. */
export const SIZE_UNIT = 'MiB';

/** `{ name, kind, bucket, from, to, min, max, versions, fields }` of an address; days as `YYYY-MM-DD`, sizes as they were typed. */
export function readFind(text) {
  const params = new URLSearchParams(text || '');
  // Somebody may have written the address by hand: what cannot be asked for is left out.
  for (const k of ['from', 'to']) if (!/^\d{4}-\d{2}-\d{2}$/.test(params.get(k) || '')) params.delete(k);
  for (const k of ['min', 'max']) if (Number.isNaN(parseSize(params.get(k), SIZE_UNIT))) params.delete(k);
  return {
    ...Object.fromEntries(PLAIN.map((k) => [k, params.get(k) || ''])),
    versions: params.get('versions') === '1',
    fields: Object.fromEntries([...params].filter(([k, v]) => k.startsWith(FIELD) && v).map(([k, v]) => [k.slice(FIELD.length), v])),
  };
}

export function writeFind(find) {
  const params = new URLSearchParams();
  for (const k of PLAIN) if (find[k]) params.set(k, find[k]);
  if (find.versions) params.set('versions', '1');
  for (const [name, value] of Object.entries(find.fields)) if (value) params.set(FIELD + name, value);
  return params.toString();
}

/** Whether anything besides the name and the kind is asked for: those stand in the closed part of the form. */
export const asksMore = (find) => Boolean(find.bucket || find.from || find.to || find.min || find.max || find.versions || Object.keys(find.fields).length);

const startOfDay = (iso) => { const [y, m, d] = iso.split('-').map(Number); return new Date(y, m - 1, d).getTime(); };

/** The fields of the form that make no sense, each with the code of what is wrong. */
export function wrongIn(find) {
  const sizes = ['min', 'max'].filter((k) => Number.isNaN(parseSize(find[k], SIZE_UNIT))).map((k) => [k, 'size']);
  const [min, max] = [parseSize(find.min, SIZE_UNIT), parseSize(find.max, SIZE_UNIT)];
  if (!sizes.length && min && max && min > max) sizes.push(['max', 'less']);
  return Object.fromEntries([...sizes, ...(find.from && find.to && find.from > find.to ? [['to', 'earlier']] : [])]);
}

/** `S3FileQuery`; the last day is asked for whole. */
export function queryOf(find) {
  return {
    name: find.name.trim() || null,
    bucket: find.bucket || null,
    kind: find.kind || null,
    fromMs: find.from ? startOfDay(find.from) : null,
    toMs: find.to ? endOfDay(find.to) + 1 : null,
    minSize: parseSize(find.min, SIZE_UNIT),
    maxSize: parseSize(find.max, SIZE_UNIT),
    fields: Object.entries(find.fields).map(([name, value]) => ({ name, value })),
    tags: [],
    versions: find.versions,
  };
}
