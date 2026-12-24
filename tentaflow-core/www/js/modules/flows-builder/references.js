// =============================================================================
// File: modules/flows-builder/references.js
// Description: Options and names behind the config fields of a block that point
//              at something else (an agent, a flow, a prompt, a project...). One
//              list per source is loaded for the whole editor, so the canvas and
//              the inspector always show the same name, and an id of such a
//              reference is never put on the screen: until the list is there,
//              and when the element is gone or not visible to the user, a
//              neutral text stands in its place.
//              A model is the exception: it is stored under its own name, which
//              says more than any stand-in text, so that name stays readable.
// Example:
//   await loadOptions('agents');
//   referenceName('agents', node.config.agent_id);   // -> 'RAG Dopytanie'
// =============================================================================

import { I18n } from '/js/i18n.js';
import { ApiBinary } from '/js/protocol/api-binary-shim.js';
import { ModelModalities } from '/js/modules/flows-builder/model-modalities.js';
import { processDistinctLabels } from './bpmn.js';
import { promptName } from '../prompts/common.js';
import { connectData } from '../governance/api.js';
import { label, named } from '../governance/widgets.js';
import { userTopics } from '../tentabus/model.js';
import { nodeEnvironment, otherEnvironment } from '../tentabus/topic-environment.js';

// Seedowane aliasy CV (seed_camera_cv_aliases) - fallback dropdowna gdy
// katalog jest chwilowo niedostepny albo pusty.
const CV_SEED_ALIASES = [
  'tentavision-detect',
  'tentavision-stan',
  'tentavision-ocr',
  'tentavision-action',
];

// Sources whose values are ids. Models, aliases, topics, CV services and
// reasoning levels are stored under the name people know them by, so those stay
// readable even when they are missing from the list.
const ID_SOURCES = new Set([
  'agents', 'flows', 'prompts', 'document_purposes', 'knowledge_sources',
  'bus_instances', 'bus_service_accounts', 'external_services', 'file_places',
]);

// Some adapters read a reference their params_schema does not declare
// (`vector.tentagraf_filter_agent_id`); the key still says what it points at.
const KEY_SOURCES = [
  [/(^|_)agent_ids?$/, 'agents'],
  [/(^|_)flow_id$/, 'flows'],
  [/(^|_)prompt_id$/, 'prompts'],
];

const ID_VALUE = /^(?:[a-z][a-z0-9_]*[:_-])?(?:[0-9a-f]{8}-(?:[0-9a-f]{4}-){3}[0-9a-f]{12}|[0-9a-f]{32}|[0-9a-f]{64})$/i;

/** `<source>:<category>` -> { options, failed, forbidden, pending, answered, promise }. */
const cache = new Map();

/** How long an answer needs no second question: one click on a block draws its form twice. */
const FRESH_MS = 2000;

/**
 * Forgets every loaded list. Called when the editor opens and when the rights
 * of the signed-in person change, so a renamed, removed or newly shared element
 * shows as it is now, and nothing read under other rights survives.
 */
export function resetReferences() {
  cache.clear();
}

/**
 * The options of a source: [{ value, label, inactive? }]. Concurrent callers
 * share one request; a failed load is reported to them and tried again by the
 * next call.
 */
export function loadOptions(source, category = '') {
  const known = cache.get(`${source}:${category}`);
  return known && (known.pending || !known.failed) ? known.promise : ask(source, category, loadOptions);
}

/**
 * `loadOptions` for a form that is being opened. What a list says may have
 * changed since it was read: a right, an instance, the environment of this node,
 * the list itself. So it is asked for again, together with the lists it is made
 * of, and until the answer comes the form keeps showing what was known.
 */
export function refreshOptions(source, category = '') {
  const known = cache.get(`${source}:${category}`);
  const answer = known && (!known.failed || known.forbidden);
  if (known?.pending || (answer && Date.now() - known.answered < FRESH_MS)) return known.promise;
  return ask(source, category, refreshOptions, known);
}

function ask(source, category, load, { options = null, failed = false, forbidden = false } = {}) {
  const entry = { options, failed, forbidden, pending: true, answered: 0, promise: null };
  const settle = (state) => Object.assign(entry, { options: null, failed: false, forbidden: false, pending: false, answered: Date.now() }, state);
  entry.promise = fetchOptions(source, category, load).then(
    (list) => { settle({ options: list }); return list; },
    (error) => { settle({ failed: true, forbidden: !!error.forbidden }); throw error; },
  );
  cache.set(`${source}:${category}`, entry);
  return entry.promise;
}

/** What is known of a source by now: { options, failed, forbidden }, or null before it was asked for. */
export function loadedOptions(source, category = '') {
  return cache.get(`${source}:${category}`) ?? null;
}

/** Which source names what a config field points at, or '' for a plain value. */
export function referenceSource(key, def) {
  const declared = def?.dynamic_enum?.source;
  if (declared) return isIdSource(declared) || declared === 'models' ? declared : '';
  return KEY_SOURCES.find(([pattern]) => pattern.test(key))?.[1] ?? '';
}

function isIdSource(source) {
  return ID_SOURCES.has(source);
}

/** True while the names of a source were not asked for yet or are on their way. */
export function referencePending(source) {
  const entry = cache.get(`${source}:`);
  return !entry || (!entry.options && !entry.failed);
}

/** What to call the element `value` points at, never the id itself. */
export function referenceName(source, value) {
  const own = isIdSource(source) || ID_VALUE.test(value) ? '' : String(value);
  if (referencePending(source)) return own || I18n.t('common.loading');
  const { options, failed } = cache.get(`${source}:`);
  if (failed) return own || I18n.t('references.name_not_loaded');
  const known = options.find((option) => option.value === String(value))?.label;
  if (known) return known;
  if (!own) return I18n.t(`references.unavailable.${source}`);
  // It may be one of the aliases that could not be read, so nothing is claimed.
  if (source === 'models' && loadedOptions('model_aliases')?.failed) return own;
  return I18n.t('flows_config.dynamic_stale', { value: own });
}

/**
 * What a picker lists: everything that is switched on, plus the saved `values`,
 * which stay visible (and say so) when they are switched off, removed or out of
 * the user's reach. `options` is null when the list could not be loaded.
 */
export function pickerRows(source, options, values) {
  const rows = (options || []).filter((o) => !o.inactive || values.includes(String(o.value)))
    .map((o) => ({ value: o.value, label: o.inactive ? I18n.t('references.inactive', { name: o.label }) : o.label }));
  for (const value of values) {
    if (rows.some((o) => String(o.value) === value)) continue;
    rows.push({ value, label: referenceName(source, value) });
  }
  return rows;
}

/** The caption of a reference field: its schema title, else the kind of element. */
export function referenceCaption(source, def) {
  if (def?.title_key) return I18n.t(def.title_key);
  return def?.title || I18n.t(`references.kind.${source}`);
}

/**
 * A config value as one line of text, in words where the schema gives them:
 * a switch, a choice of the list, or a value of a free field that has a name of
 * its own (`known`: a line break used as a separator, what a block reports). A
 * value that is nothing but an id (a document set, a session) tells the reader
 * only that something is set.
 */
export function configValueText(value, def) {
  if (def?.type === 'boolean') return I18n.t(value ? 'common.yes' : 'common.no');
  const choice = [...(def?.enum ?? []), ...(def?.known ?? [])].find((option) => option?.value === value);
  if (choice?.label_key) return I18n.t(choice.label_key);
  if (choice?.label) return choice.label;
  if (Array.isArray(value) && value.length && value.every((item) => typeof item === 'string' && ID_VALUE.test(item))) {
    return I18n.t('references.set_count', { count: value.length });
  }
  const hideId = (_key, item) => (typeof item === 'string' && ID_VALUE.test(item) ? I18n.t('references.set') : item);
  const text = (item) => (item && typeof item === 'object' ? JSON.stringify(item, hideId) : String(hideId('', item)));
  if (Array.isArray(value)) return value.map(text).join(', ');
  // Pairs the author typed (headers, which variable goes under which heading).
  if (value && typeof value === 'object') return Object.entries(value).map(([key, item]) => `${text(key)}: ${text(item)}`).join(', ');
  return text(value);
}

// Two elements may carry one name. `handle` (the unique technical name an agent
// has beside its display name) tells them apart; without one they are numbered
// in the order of their ids, which does not change between two openings.
export function distinctOptions(options) {
  const count = new Map();
  for (const { label } of options) count.set(label, (count.get(label) || 0) + 1);
  const named = options.map(({ handle, ...option }) => (count.get(option.label) > 1 && handle && handle !== option.label
    ? { ...option, label: `${option.label} (${handle})` } : option));
  const labels = processDistinctLabels([...named].sort((a, b) => (a.value < b.value ? -1 : 1))
    .map((option) => [option.value, option.label]));
  return named.map((option) => ({ ...option, label: labels.get(option.value) }));
}

// Rows of an id source as options. A row without a name says so, because its id
// would be the only other thing to show.
function idOptions(rows, toOption) {
  return distinctOptions((Array.isArray(rows) ? rows : []).map((row) => {
    const option = toOption(row);
    return { ...option, value: String(option.value || ''), label: option.label || I18n.t('references.unnamed') };
  }).filter((option) => option.value));
}

function fallbackTargets({ fallbackTargets: raw }) {
  try {
    const targets = JSON.parse(raw || '[]');
    return Array.isArray(targets) ? targets : [];
  } catch {
    return [];
  }
}

// `load` reads the lists this one is made of: as they are known, or anew.
async function fetchOptions(source, category, load) {
  if (category && (source === 'models' || source === 'model_ids')) {
    // Narrowed from the whole list, so a model has one name in every picker.
    const wanted = category.toLowerCase();
    return (await load(source)).filter((option) => option.category === wanted);
  }
  if (source === 'model_ids') {
    const models = await ApiBinary.list('modelListRequest', { arrayKey: 'models' });
    return distinctOptions(models.filter((m) => m.modelName).map((m) => {
      const shown = [m.displayName, m.modelName].find((name) => name && !ID_VALUE.test(name)) || I18n.t('references.unnamed');
      return {
        value: m.modelName,
        label: m.engineId ? `${shown} (${m.engineId})` : shown,
        handle: ID_VALUE.test(m.modelName) ? '' : m.modelName,
        category: (m.category || '').toLowerCase(),
      };
    }));
  }
  if (source === 'model_aliases') {
    const aliases = await ApiBinary.list('modelAliasListRequest', { arrayKey: 'aliases' });
    return aliases.filter((a) => a.alias).map((a) => ({
      value: a.alias, label: a.alias, inactive: a.isActive === false,
      targets: [a.targetModel, ...fallbackTargets(a)].filter(Boolean),
    }));
  }
  if (source === 'models') {
    // Aliases that cannot be read leave the models themselves on the list.
    const [models, aliases] = await Promise.all([load('model_ids'), load('model_aliases').catch(() => [])]);
    const byName = new Map(models.map((model) => [model.value, model]));
    return [...models, ...aliases.filter((alias) => !alias.inactive && byName.has(alias.targets[0])).map((alias) => {
      const target = byName.get(alias.targets[0]);
      return { value: alias.value, label: `↪ ${alias.value} → ${target.label}`, category: target.category };
    })];
  }
  if (source === 'bus_topics') {
    // Topics of the instance `category`. The server lists only those the caller
    // may read, so one the flow may only write to is typed by hand.
    // One of another environment than this node's stays on the list, marked and
    // not to be picked: a flow running here can neither read nor write it.
    const [answer, here] = await Promise.all([ApiBinary.action('busTopicListRequest', { instanceId: category }), nodeEnvironment()]);
    return userTopics(answer?.payload?.TopicListResponse?.topics).map((topic) => {
      const elsewhere = otherEnvironment(topic, here);
      return {
        value: topic.name,
        label: topic.name,
        ...(elsewhere && { elsewhere, disabled: true, description: I18n.t('flows_config.topic_note.elsewhere_short', elsewhere) }),
      };
    }).sort((a, b) => a.label.localeCompare(b.label));
  }
  if (source === 'cv_services') {
    // Zunifikowany katalog (serwisy + aliasy + flow) zawezony klientowo do
    // surface `camera_cv` - ten sam endpoint co zakladka Models w Services.
    const entries = await ApiBinary.list('catalogListRequest', { arrayKey: 'entries' }).catch(() => []);
    const cv = (Array.isArray(entries) ? entries : []).filter((e) => {
      const surfaces = e?.serviceSurfaces || [];
      return Array.isArray(surfaces) && surfaces.includes('camera_cv');
    });
    // Aliasy najpierw (z celem po strzalce, jak przy modelach), potem
    // bezposrednie wpisy serwisow/flow.
    const aliasOpts = [];
    const directOpts = [];
    for (const e of cv) {
      if (!e?.id) continue;
      const aliasKind = e.kind?.Alias;
      if (aliasKind) {
        const target = aliasKind.target || '';
        aliasOpts.push({ value: e.id, label: target ? `↪ ${e.id} → ${target}` : e.id });
      } else {
        directOpts.push({ value: e.id, label: e.id });
      }
    }
    const opts = [...aliasOpts, ...directOpts];
    if (opts.length) return opts;
    return CV_SEED_ALIASES.map((a) => ({ value: a, label: a }));
  }
  if (source === 'prompts') {
    const rows = await ApiBinary.list('promptsListRequest', { arrayKey: 'prompts' });
    return idOptions(rows, (p) => ({ value: p.id, label: promptName(p), version: p.versionId }));
  }
  if (source === 'flows') {
    // Self-reference is not filtered here: the subflow runtime guard rejects a
    // flow that calls itself.
    const rows = await ApiBinary.list('flowListRequest', { arrayKey: 'flows' });
    return idOptions(rows, (f) => ({ value: f.id, label: f.name, inactive: !f.enabled }));
  }
  if (source === 'agents') {
    // The response carries a JSON string (agentsJson), not a structured array.
    const { agentsJson } = await ApiBinary.one('agentsListRequest', {});
    return idOptions(JSON.parse(agentsJson || '[]'), (a) => ({
      value: a.id, label: a.display_name || a.name, handle: a.name, inactive: a.is_enabled === false,
    }));
  }
  if (source === 'document_purposes') {
    // Document block: the purposes the editing user may generate with.
    const { purposes } = await ApiBinary.one('documentsPurposesListRequest', {});
    return idOptions(purposes, (p) => ({ value: p.id, label: p.name, inactive: p.enabled === false }));
  }
  if (source === 'reasoning_levels') {
    // What an `agent` block may ask of its agent: every level some model of
    // the catalog declares, plus the explicit switch-off.
    await ModelModalities.load();
    return [...ModelModalities.allReasoningLevels(), 'none'].map((level) => ({ value: level, label: level }));
  }
  if (source === 'knowledge_sources') {
    // Knowledge source picker (knowledge_search node): the value is the opaque
    // handle the block takes (`project:<id>`). Projects are the only kind
    // today; the server returns only projects the caller is a member of.
    const { projects } = await ApiBinary.one('projectStudioProjectsListRequest', { includeArchived: true });
    return idOptions(projects, (p) => ({
      value: p.projectId && `project:${p.projectId}`, label: p.name, inactive: p.status === 'archived',
    }));
  }
  if (source === 'bus_instances') {
    // TentaBus instance picker (`bus_publish`/`bus_consume`/`bus_transform`):
    // the same `appsListRequest` roster the sidebar tiles are built from,
    // narrowed to this one package. A disabled instance is not addressable
    // (`app_gate`'s `AppUnavailable`), so it is only named, never offered.
    const apps = await ApiBinary.list('appsListRequest', { arrayKey: 'apps' });
    return idOptions(apps.filter((a) => a.packageId === 'tentabus'), (a) => ({
      value: a.addonId, label: (a.titleKey && I18n.t(a.titleKey)) || a.title, inactive: a.enabled === false,
    }));
  }
  if (source === 'bus_service_accounts') {
    // Service-account picker of a `bus_consume` node: the active general API
    // keys, by uid and name (`ServiceAccountListRequest`, PowerUser - the full
    // key list is Admin-only and carries far more than a picker needs).
    const accounts = await ApiBinary.list('serviceAccountListRequest', { arrayKey: 'accounts' });
    return idOptions(accounts, (a) => ({ value: a.keyId, label: a.name }));
  }
  if (source === 'external_services') {
    // Only the services the editing person may use; an administrator sees all.
    const { services } = await ApiBinary.action('externalServiceRequest', { action: 'List', fields: {} });
    return idOptions(services, (s) => ({ value: s.serviceId, label: s.name, inactive: !s.enabled, address: s.baseUrl, hasOpenapi: s.hasOpenapi, soap: s.soap }));
  }
  if (source === 'file_places') {
    // The folders and buckets an administrator lets flows use: one setting of
    // this node, which only a person who may read the settings is shown.
    const { entries } = await ApiBinary.one('settingsListRequest');
    const stored = (entries || []).find((entry) => entry.key === 'flows.file_places')?.value;
    return idOptions(JSON.parse(stored || '[]'), (place) => ({ value: place.id, label: place.name, writable: !!place.writable }));
  }
  if (source === 'release_profiles') {
    // Where the protection policy lets anonymised data out. Only a person who
    // manages that policy may list it; for anyone else this is a refusal and not
    // an empty policy.
    const api = await connectData();
    if (!api.can('policy.manage')) throw Object.assign(new Error('policy.manage'), { forbidden: true });
    const [{ releases, datasets, services }, buses] = await Promise.all([
      api.send('Policy'), load('bus_instances').catch(() => null),
    ]);
    const scopes = [...new Set(releases.filter((rule) => rule.destination === 'bus').map((rule) => rule.scope))];
    const names = new Map([
      ...datasets.map(([id, name]) => [id, named(name, 'dataset')]),
      ...services.map(([id, name]) => [id, named(name, 'service')]),
      ...pickerRows('bus_instances', buses, scopes).map((bus) => [bus.value, bus.label]),
    ]);
    // The topics come from the lists the TentaBus blocks offer, so a profile and
    // a topic say the same. An instance that is switched off or out of this
    // person's reach is not asked: it would only refuse. Where no answer came,
    // nothing is held against the profile.
    const topics = new Map(await Promise.all(scopes
      .filter((scope) => buses?.some((bus) => bus.value === scope && !bus.inactive))
      .map(async (scope) => [scope, await load('bus_topics', scope).catch(() => [])])));
    const obstacle = (rule) => {
      if (rule.destination === 'external_service') {
        const [, , address] = services.find(([id]) => id === rule.scope) ?? [];
        return address === rule.target ? null : { obstacle: address === undefined ? 'service_gone' : 'service_moved', disabled: true };
      }
      if (rule.destination !== 'bus' || !buses) return null;
      const bus = buses.find((option) => option.value === rule.scope);
      if (!bus || bus.inactive) return { obstacle: bus ? 'instance_off' : 'instance_missing', disabled: true };
      const { elsewhere, disabled, description } = topics.get(rule.scope).find((topic) => topic.value === rule.target) ?? {};
      return elsewhere ? { obstacle: 'elsewhere', elsewhere, disabled, description } : null;
    };
    return distinctOptions(releases.map((rule) => ({
      value: releaseKey(rule.destination, rule.scope, rule.target), inactive: !rule.enabled, rule, ...obstacle(rule),
      label: `${names.get(rule.scope) ?? named('', PROFILE_PLACES[rule.destination])} · ${rule.destination === 'training' ? label('training_', rule.target) : rule.target}`,
    })));
  }
  return [];
}

/** What each kind of release profile names, in the words for a name nobody may see. */
const PROFILE_PLACES = { bus: 'instance', external_service: 'service', training: 'dataset' };

/** One release profile of the policy: a destination has at most one per place and target. */
export const releaseKey = (destination, scope, target) => JSON.stringify([destination, scope, target]);
