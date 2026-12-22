// ============ File: place.js - Tells catalogue entries of one name apart by where the server says each is kept. ============

import { assetName, plain, t, when } from './widgets.js';

/// The most assets one question may name.
const BATCH = 512;
/// How long a page waits for places before it is drawn without them.
const SOON = 300;
const LONG = 48;

/// Both ends of a long name: similar ones often differ only in the last words.
function short(part) {
  const letters = [...part];
  return letters.length > LONG ? `${letters.slice(0, LONG - 18).join('')}…${letters.slice(-17).join('')}` : part;
}

/// Which of the keys stand more than once.
function repeated(keys) {
  const counts = new Map();
  for (const key of keys) counts.set(key, (counts.get(key) ?? 0) + 1);
  return keys.map((key) => counts.get(key) > 1);
}

export const placeName = (place) => place.join(' › ');

/// Tells when an entry changed last, `exact` to the fraction of a second.
export const changedAt = (at) => (exact) => `${t('updated_at')}: ${when(at, exact)}`;

/// Entries under one name are told apart by their place and, where that is unknown or the same, by a
/// hint, which gives a time to the fraction of a second once the second is not enough. The `note`
/// joins the two; `kept` and `dated` hold them for a list that has a column of its own for times.
export function apart(entries) {
  const twins = repeated(entries.map(({ label }) => label));
  const marks = entries.map(({ place = [], gone }) => [placeName(place.map(short)), gone].filter(Boolean).join(' · '));
  const alike = repeated(entries.map(({ label }, at) => JSON.stringify([label, marks[at]])));
  const lost = entries.map((_, at) => twins[at] && (alike[at] || !marks[at]));
  const hints = entries.map(({ hint }, at) => (lost[at] && hint?.(false)) || '');
  const together = repeated(entries.map(({ label }, at) => JSON.stringify([label, hints[at]])));
  return entries.map((entry, at) => {
    const dated = hints[at] && (together[at] ? entry.hint(true) : hints[at]);
    const note = [marks[at], dated].filter(Boolean).join(' · ');
    return { ...entry, kept: marks[at], dated, note, description: [entry.description, note].filter(Boolean).join(' · ') };
  });
}

/// The listed assets this reader may see, `label` being the name each has on the screen and `place`
/// the names that lead to it, as far as the reader may open them at this moment. The answer is for
/// one drawing only: by the next one a place may be closed to them.
export async function assetLabels(view, ids) {
  const labels = new Map();
  const wanted = [...new Set(ids)];
  if (!wanted.length || !view.can('catalog.read')) return labels;
  for (let start = 0; start < wanted.length; start += BATCH) {
    const { assets } = await view.send('AssetLabels', { assetIds: wanted.slice(start, start + BATCH) });
    for (const { assetId: value, name, kind, place, updatedAt, removed } of assets) {
      const parts = place.map((part) => part.split('/').map(plain).filter(Boolean).join('/'));
      labels.set(value, {
        value, kind, label: assetName(name, kind), place: parts.filter((part) => part && part !== plain(name)),
        gone: removed ? t('removed') : '', hint: changedAt(updatedAt),
      });
    }
  }
  return labels;
}

/// Entries, `value` being the asset, each with the place it has now and a `note` that tells it apart.
/// A place that cannot be read is left out. A slow answer does not hold the entries back: they come
/// without places, and `again` gets them with these later.
export async function told(view, entries, again) {
  const tell = (labels) => apart(entries.map((entry) => {
    const label = labels.get(entry.value);
    return { ...label, ...entry, place: label?.place ?? [] };
  }));
  const reading = assetLabels(view, entries.map(({ value }) => value)).then(tell, (error) => {
    if (!view.signal.aborted) console.warn('[governance] places of assets', error);
    return tell(new Map());
  });
  const first = await Promise.race([reading, new Promise((resolve) => { setTimeout(resolve, SOON); })]);
  if (first) return first;
  reading.then(again);
  return tell(new Map());
}

/// The notes of entries that have been told apart, by asset.
export const notesOf = (entries) => new Map(entries.map(({ value, note }) => [value, note]));

/// Reads the notes of one page. `draw` gets them each time, with the entries they come from, and
/// never those of a reading that a later one has replaced.
export function placeNotes(view, draw) {
  let turn = 0;
  return async (entries) => {
    const own = ++turn;
    const put = (known) => {
      if (own === turn && !view.signal.aborted) draw(notesOf(known), known);
    };
    put(await told(view, entries, put));
  };
}
