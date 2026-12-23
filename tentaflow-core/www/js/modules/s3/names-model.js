// ===== File: modules/s3/names-model.js - how the files of a bucket are named: "Projekt/Rodzaj badania/Okolica ciała/plik" =====
//
// The storage refuses a file named differently and says a good name
// (`tentaflow-s3/src/store/naming.rs`); this file only shows the same rules
// beforehand and helps to keep them.

import { T } from '/js/modules/s3/format.js';
import { nameFrom } from '/js/modules/s3/fields-window.js';

/** Kinds of buckets whose files are images. */
export const IMAGE_KINDS = ['dicom', 'histopathology'];

const words = (list) => list.split(',').map((s) => s.trim()).filter(Boolean);

/** What the window begins with in a bucket that has no rules yet. */
export function suggestedParts(kind) {
  const project = { label: T('names.project'), values: [] };
  if (kind !== 'dicom') return [project];
  return [project, { label: T('names.study'), values: words(T('names.studies')) }, { label: T('names.body'), values: words(T('names.bodies')) }];
}

/** A folder that fits, as the storage would propose it. */
const folderFor = (part) => part.values[0] || nameFrom(part.label) || 'folder';
export const goodName = (parts) => [...parts.map(folderFor), T('names.file')].join('/');

/** "Projekt / Rodzaj badania / plik", or that any name will do. */
export const namesText = (naming) => (naming.enabled ? [...naming.parts.map((p) => p.label), T('names.any_file')].join(' / ') : T('names.free'));

/** Parts nobody could follow: `{ [index]: message }`, checked before the server says the same in one sentence. */
export function partProblems(parts) {
  const out = {};
  parts.forEach((p, i) => {
    if (!nameFrom(p.label)) out[i] = T('names.no_label');
    else if (parts.findIndex((q) => q.label === p.label) !== i) out[i] = T('names.twice');
    else if (p.values.some((v) => !isFolder(v))) out[i] = T('names.wrong_value');
  });
  return out;
}

/** Whether a word may be a folder. */
export const isFolder = (s) => s.trim() !== '' && !s.includes('/') && s !== '.' && s !== '..';

/**
 * What a file sent into the folder `prefix` still needs: `{ base, left }`.
 * `base` is as much of the folder as the names allow, `left` the parts to be
 * chosen below it. With nothing left the folder is a good one.
 */
export function partsLeft(naming, prefix) {
  const parts = naming?.enabled ? naming.parts : [];
  const folders = prefix.split('/').slice(0, -1);
  const wrong = parts.findIndex((p, i) => i >= folders.length || !(p.values.length ? p.values.includes(folders[i]) : isFolder(folders[i])));
  if (wrong < 0) return { base: prefix, left: [] };
  return { base: folders.slice(0, wrong).map((f) => `${f}/`).join(''), left: parts.slice(wrong) };
}
