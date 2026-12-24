// ===== File: modules/models/results.js - what was measured of a model, and which version did best =====
//
// Nothing here touches the page: events go in, values come out.

import { I18n } from '/js/i18n.js';
import { uiLocale } from '/js/lib/date-format.js';

export const T = (key, params) => I18n.t(`model_register.${key}`, params);

export const number = (value, options) => new Intl.NumberFormat(uiLocale(), options).format(value);

// Measures by how much they tell about a model. `says` names the sentence of one that can stand for
// all the rest. `share` is a part of one, shown in percent; with `lower` the smaller value is the
// better one. A `count` is never rounded.
const MEASURES = [
  { name: 'accuracy', label: 'accuracy', says: 'accuracy', share: true },
  { name: 'val_acc', label: 'accuracy', says: 'accuracy', share: true },
  { name: 'val_exact_real', label: 'read_real', says: 'accuracy', share: true },
  { name: 'val_exact_synth', label: 'read_made', says: 'accuracy', share: true },
  { name: 'map50', label: 'found', says: 'found', share: true },
  { name: 'map50_95', label: 'found_exactly', share: true },
  { name: 'rmse', label: 'error', says: 'error', lower: true },
  { name: 'r2', label: 'fit', says: 'fit', share: true },
  { name: 'eval_loss', label: 'loss', says: 'loss', lower: true },
  { name: 'base_eval_loss', label: 'loss_before', lower: true },
  { name: 'f1_macro', label: 'even', share: true },
  { name: 'val_macro_f1', label: 'even', share: true },
  { name: 'holdout_rows', label: 'checked_on', count: true },
];

export const shown = ({ share, count, value }) => (share
  ? number(value, { style: 'percent', maximumFractionDigits: 1 })
  : number(value, count ? {} : { maximumSignificantDigits: 3 }));

/** One measured value with the name it goes by here, or with its own when it is not known. */
export function measurement(name, value) {
  const measure = MEASURES.find((one) => one.name === name);
  return measure
    ? { key: T(`measure_${measure.label}`), value: shown({ ...measure, value }) }
    : { key: name, value: number(value, { maximumSignificantDigits: 4 }) };
}

/** Whether `one` is a better value of the same measure than `other`. */
export const better = (one, other) => (one.lower ? one.value < other.value : one.value > other.value);

/** What tells most about a model, the first one that was measured. */
export function mainResult(metrics) {
  const measured = new Map(metrics);
  const measure = MEASURES.find(({ name, says }) => says && measured.has(name));
  return measure && { ...measure, value: measured.get(measure.name) };
}

function caution(learned) {
  const differ = (field) => new Set(learned.map((data) => data.map((item) => item[field]).sort().join())).size > 1;
  if (!differ('versionId')) return '';
  // Of one dataset that changed between the trainings, its name is worth saying.
  return learned.every(({ length }) => length === 1) && !differ('assetId')
    ? T('quality_other_editions', { name: learned[0][0].name })
    : T('quality_other_data');
}

const measuredIn = ({ events }, versionId) => events.find((event) => event.versionId === versionId && event.metrics.length);

/**
 * The results of all versions side by side, the newest version first: `{ measures, rows, best,
 * caution }`. `best` is the version that did best, when there is something to choose from, and
 * `caution` is the sentence for versions that did not learn from the same data.
 */
export function results(answer) {
  const measured = answer.model.versions
    .map((version) => ({ version, metrics: measuredIn(answer, version.id)?.metrics }))
    .filter(({ metrics }) => metrics);
  const measures = MEASURES.filter(({ name }) => measured.some(({ metrics }) => metrics.some(([other]) => other === name)));
  const rows = measured.map(({ version, metrics }) => {
    const values = new Map(metrics);
    return { version, cells: measures.map((measure) => (values.has(measure.name) ? shown({ ...measure, value: values.get(measure.name) }) : '')) };
  });
  const main = measured.map(({ version, metrics }) => ({ version, ...mainResult(metrics) }));
  // Values of different measures say nothing about each other.
  const comparable = main.length > 1 && main.every(({ name }) => name && name === main[0].name);
  const learned = measured.map(({ version }) => answer.events.filter(({ versionId }) => versionId === version.id).flatMap(({ data }) => data));
  return {
    measures: measures.map(({ label }) => T(`measure_${label}`)),
    rows,
    best: comparable ? main.reduce((one, other) => (better(other, one) ? other : one)).version : null,
    caution: caution(learned),
  };
}
