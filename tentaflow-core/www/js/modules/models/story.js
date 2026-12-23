// ===== File: modules/models/story.js - the events of a model as sentences a person reads =====
//
// Nothing here touches the page: events go in, steps come out (`models.js` draws them).

import { I18n } from '/js/i18n.js';
import { uiLocale } from '/js/lib/date-format.js';

export const T = (key, params) => I18n.t(`model_register.${key}`, params);

const number = (value, options) => new Intl.NumberFormat(uiLocale(), options).format(value);

// What tells most about a model, the first one that was measured. `share` is a part of
// one, shown in percent; with `lower` the smaller value is the better one.
const RESULTS = [
  { name: 'accuracy', says: 'accuracy', share: true },
  { name: 'val_acc', says: 'accuracy', share: true },
  { name: 'val_exact_real', says: 'accuracy', share: true },
  { name: 'val_exact_synth', says: 'accuracy', share: true },
  { name: 'map50', says: 'found', share: true },
  { name: 'rmse', says: 'error', lower: true },
  { name: 'r2', says: 'fit', share: true },
  { name: 'eval_loss', says: 'loss', lower: true },
];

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

/** The version a reader is most likely after: the one in use, or else the newest. */
export const shownVersion = ({ versions }) => versions.find(({ state }) => state === 'in_use') ?? versions[0];

const resultOf = (metrics) => {
  const measured = new Map(metrics);
  const best = RESULTS.find(({ name }) => measured.has(name));
  return best && { ...best, value: measured.get(best.name) };
};

const shown = ({ share, value }) => (share
  ? number(value, { style: 'percent', maximumFractionDigits: 1 })
  : number(value, { maximumSignificantDigits: 3 }));

/** "Trafność 94,2%, o 3,1 punktu lepsza niż w wersji 1." */
function evaluation(event, { model, events }) {
  const result = resultOf(event.metrics);
  if (!result) return [T('says_evaluated')];
  const place = model.versions.findIndex(({ id }) => id === event.versionId);
  // The versions come newest first.
  const earlier = model.versions.slice(place + 1).find(({ id }) => events.some((other) => other.versionId === id && other.moment.stage === 'evaluation'));
  const before = earlier && resultOf(events.find((other) => other.versionId === earlier.id && other.moment.stage === 'evaluation').metrics);
  const says = [T(`result_${result.says}`, { value: shown(result) })];
  const base = new Map(event.metrics).get('base_eval_loss');
  if (result.name === 'eval_loss' && base != null) says.push(T('result_base', { before: shown({ value: base }) }));
  if (before?.name !== result.name) return says;
  const change = (result.value - before.value) * (result.lower ? -1 : 1);
  if (shown(result) === shown(before)) says.push(T('result_same', { version: earlier.number }));
  else says.push(T(change > 0 ? 'result_better' : 'result_worse', { version: earlier.number, before: shown(before) }));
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

function sentences(event, answer) {
  const { stage } = event.moment;
  switch (stage) {
    case 'import':
      if (event.source === 'archive') return [T('says_from_archive')];
      return event.source ? [T(answer.model.origin === 'provider' ? 'says_from_provider' : 'says_from', { source: event.source })] : [];
    case 'training':
      return [T('says_method', { method: event.algorithm }), event.seconds != null && length(event.seconds)].filter(Boolean);
    case 'tuning':
      return event.compared.length
        ? [T('says_compared', { count: event.compared.length, method: event.algorithm })]
        : [T('says_taught', { model: event.algorithm }), event.seconds != null && length(event.seconds)].filter(Boolean);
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

/** Everything a step has beside its sentence, for whoever looks closer. */
function more(event) {
  return [
    event.algorithmVersion && { key: T('more_program'), value: event.algorithmVersion },
    ...event.compared.map((method, i) => ({ key: `${i + 1}`, value: method })),
    ...event.parameters.map(([key, value]) => ({ key, value })),
    ...(event.metrics.length > 1 ? event.metrics.map(([key, value]) => ({ key, value: number(value, { maximumSignificantDigits: 4 }) })) : []),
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
