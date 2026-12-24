// ===== File: modules/models/story.js - the events of a model as sentences a person reads =====
//
// Nothing here touches the page: events go in, steps come out (`page.js` draws them).

import { uiLocale } from '/js/lib/date-format.js';
import { dateTimeFormat } from '/js/lib/intl-cache.js';
import { who } from '/js/lib/who-when.js';
import { T, better, mainResult, measurement, number, shown } from './results.js';

const ICONS = {
  data: 'database', import: 'download', training: 'cpu', tuning: 'settings', evaluation: 'check-circle',
  export: 'save', deployment: 'play', publication: 'share', withdrawal: 'ban',
};

/** Where a model comes from, in a few words. */
export function origin({ origin: from, source }) {
  if (from === 'provider') return T('origin_provider', { source });
  if (from === 'service') return T(source === 'ONNX' ? 'origin_file' : 'origin_service');
  return T('origin_trained');
}

/** What was written down later from old records does not always say who did it. */
export const person = ({ actor, reconstructed }) => (!actor && reconstructed ? T('nobody_known') : who(actor));

/** The version a reader is most likely after: the one in use, or else the newest. */
export const shownVersion = ({ versions }) => versions.find(({ state }) => state === 'in_use') ?? versions[0];

/** "Trafność 94,2%, o 3,1 punktu lepsza niż w wersji 1." */
function evaluation(event, { model, events }) {
  const result = mainResult(event.metrics);
  if (!result) return [T('says_evaluated')];
  const place = model.versions.findIndex(({ id }) => id === event.versionId);
  // The versions come newest first.
  const earlier = model.versions.slice(place + 1).find(({ id }) => events.some((other) => other.versionId === id && other.moment.stage === 'evaluation'));
  const before = earlier && mainResult(events.find((other) => other.versionId === earlier.id && other.moment.stage === 'evaluation').metrics);
  const says = [T(`result_${result.says}`, { value: shown(result) })];
  const base = new Map(event.metrics).get('base_eval_loss');
  if (result.name === 'eval_loss' && base != null) says.push(T('result_base', { before: shown({ value: base }) }));
  if (before?.name !== result.name) return says;
  if (shown(result) === shown(before)) says.push(T('result_same', { version: earlier.number }));
  else says.push(T(better(result, before) ? 'result_better' : 'result_worse', { version: earlier.number, before: shown(before) }));
  return says;
}

const LISTED = 3;

function data(event) {
  const total = Number(event.dataTotal ?? event.data.length);
  const says = event.data.slice(0, LISTED).map((item) => (item.rows == null
    ? T('says_data', { name: item.name })
    : T('says_data_rows', { name: item.name, rows: number(Number(item.rows)), count: Number(item.rows) })));
  if (total > LISTED) says.push(T('says_data_more', { count: total - LISTED }));
  const lost = event.data.filter(({ state }) => state !== 'current');
  if (lost.length) says.push(T(lost.every(({ state }) => state === 'removed') ? 'says_data_removed' : 'says_data_changed'));
  return {
    icon: ICONS.data,
    title: T('stage_data'),
    says,
    warning: lost.length ? T('data_gone') : '',
    atEpoch: event.data[0].createdAtEpoch,
    more: event.data.flatMap((item) => [
      { key: T('more_data'), value: item.name },
      { key: T('more_version'), value: item.versionId },
      { key: T('more_digest'), value: item.digest },
    ]),
    moreLabel: T('data_details'),
  };
}

function length(seconds) {
  const total = Number(seconds);
  return total < 60 ? T('took_seconds', { count: Math.max(total, 1) }) : T('took_minutes', { count: Math.round(total / 60) });
}

function taken({ versionId, seconds }, { model }) {
  if (model.versions.find(({ id }) => id === versionId)?.state === 'training') return T('says_still_training');
  return seconds == null ? '' : length(seconds);
}

function sentences(event, answer) {
  const { stage } = event.moment;
  switch (stage) {
    case 'import':
      if (event.source === 'archive') return [T('says_from_archive')];
      return event.source ? [T(answer.model.origin === 'provider' ? 'says_from_provider' : 'says_from', { source: event.source })] : [];
    case 'training':
      return [event.algorithm && T('says_method', { method: event.algorithm }), taken(event, answer)].filter(Boolean);
    case 'tuning':
      return event.compared.length
        ? [T('says_compared', { count: event.compared.length, method: event.algorithm })]
        : [event.algorithm && T('says_taught', { model: event.algorithm }), taken(event, answer)].filter(Boolean);
    case 'evaluation':
      return evaluation(event, answer);
    case 'export':
      return [event.source === 'archive' ? T('says_to_archive') : T('says_to_file', { format: event.source })];
    case 'deployment':
      return [event.server ? T('says_runs_on', { service: event.service, server: event.server }) : T('says_runs', { service: event.service })];
    case 'publication':
      return [event.servedAs ? T('says_offered', { name: event.servedAs }) : T('says_reads_texts')];
    default: {
      // Another version took the same place at the same moment.
      const next = answer.events.find((other) => other.versionId !== event.versionId && other.moment.atEpoch === event.moment.atEpoch
        && ['deployment', 'publication'].includes(other.moment.stage) && other.servedAs === event.servedAs);
      const version = next && answer.model.versions.find(({ id }) => id === next.versionId);
      if (version) return [T('says_replaced', { version: version.number })];
      return [event.service ? T('says_stopped', { service: event.service }) : event.servedAs ? T('says_not_offered', { name: event.servedAs }) : T('says_reads_no_more')];
    }
  }
}

/** A setting kept as a 32-bit number reads 0.0003000000142492354. */
const plain = (value) => (/^-?\d+\.\d{8,}(e-?\d+)?$/.test(value) ? number(Number(value), { maximumSignificantDigits: 6 }) : value);

// Settings our own trainings write down. Those of a service somebody else made keep their own names.
const SETTINGS = new Set(['target', 'task', 'engine', 'feature_count', 'train_rows', 'class_labels', 'attribute', 'source_class',
  'variant', 'epochs', 'batch_size', 'grad_accum', 'learning_rate', 'image_size', 'early_stopping', 'freeze_backbone', 'real_repeat',
  'synthetic_per_epoch', 'method', 'objective', 'teacher_model', 'merge_adapter', 'num_gpus', 'multi_rig', 'max_seq_len', 'language',
  'samples', 'seed']);
const SAME_SETTING = { values: 'class_labels', resolution: 'image_size', grad_accum_steps: 'grad_accum' };
const SETTING_VALUES = { true: 'on', false: 'off', classification: 'task_classification', regression: 'task_regression' };

function setting([name, value]) {
  const known = SAME_SETTING[name] || name;
  if (!SETTINGS.has(known)) return { key: name, value: plain(value) };
  const says = ['task', 'early_stopping', 'freeze_backbone', 'merge_adapter', 'multi_rig'].includes(known) && SETTING_VALUES[value];
  return { key: T(`setting_${known}`), value: says ? T(`setting_${says}`) : plain(value) };
}

/** Everything a step has beside its sentence, for whoever looks closer. */
function more(event) {
  return [
    event.algorithmVersion && { key: T('more_program'), value: event.algorithmVersion },
    ...event.compared.map((method, i) => ({ key: `${i + 1}`, value: method })),
    ...event.parameters.map(setting),
    ...(event.metrics.length > 1 ? event.metrics.map(([name, value]) => measurement(name, value)) : []),
  ].filter(Boolean);
}

/** The steps of one version, the oldest first. The data a training used is a step of its own. */
export function story(answer, versionId) {
  return answer.events.filter((event) => event.versionId === versionId).flatMap((event) => {
    const { stage } = event.moment;
    return [
      ...(event.data.length ? [data(event)] : []),
      {
        icon: ICONS[stage],
        title: T(`stage_${stage}`),
        says: sentences(event, answer),
        warning: '',
        atEpoch: event.moment.atEpoch,
        moment: event.moment,
        more: more(event),
        moreLabel: T(stage === 'evaluation' ? 'all_results' : event.compared.length ? 'all_methods' : 'all_settings'),
        taskId: event.data.length ? event.taskId : null,
      },
    ];
  });
}

// The day and the size tell one edition of the same data from another.
function learnedFrom({ name, rows, createdAtEpoch }) {
  const date = dateTimeFormat(uiLocale(), { dateStyle: 'medium' }).format(new Date(Number(createdAtEpoch) * 1000));
  return rows == null
    ? T('learned_from', { name, date })
    : T('learned_from_rows', { name, date, rows: number(Number(rows)), count: Number(rows) });
}

/** The step a version began with, and in a few words what it is. */
export function madeBy({ model, events }, versionId) {
  const made = events.find((event) => event.versionId === versionId);
  if (model.origin !== 'trained') return { made, says: versionId };
  return { made, says: [made.algorithm, made.data.length && learnedFrom(made.data[0])].filter(Boolean).join(', ') };
}
