// ============ File: flows-builder/data-protection.js - What a data protection block does, told the same way on the canvas, in its form and before a save. ============

import { I18n } from '/js/i18n.js';
import { escapeAttr, escapeHtml, fmtDuration } from '/js/utils.js';
import { whileShown } from '/js/lib/session-rights.js';
import { chip, formatName, href, label, t } from '../governance/widgets.js';
import { loadedOptions, referenceName, referencePending, refreshOptions, releaseKey, resetReferences } from './references.js';

const SHARED = ['format', 'private_fields', 'public_fields'];
// The settings each action reads (node_adapters/data_protection.rs).
const SETTINGS = {
  detect: SHARED,
  pseudonymize: ['target', 'purpose', 'ttl_seconds', ...SHARED],
  anonymize: ['profile', 'scope', 'target', 'purpose'],
};
const KNOWN = new Set(Object.values(SETTINGS).flat());
const RESTORE_SECONDS = 900;
/// The lists that name the place each kind of release profile leads to.
const PLACES = { bus: 'bus_instances', external_service: 'external_services' };

const actionOf = (config) => (Object.hasOwn(SETTINGS, config.mode) ? config.mode : 'detect');
const hint = (copy) => `<p class="fb-field-hint">${escapeHtml(copy)}</p>`;

/**
 * The change of `config` that `patch` stands for. A setting the action does not
 * read is removed, so a saved block never carries the recipient or the purpose
 * of something it no longer does: one key names a model for one action and a
 * topic for another.
 */
export function protectionPatch(config, patch) {
  const next = { ...config, ...patch };
  const action = actionOf(next);
  if (action !== actionOf(config)) {
    Object.assign(next, { mode: action, scope: undefined, target: undefined, purpose: undefined });
    next.profile = 'bus';
    next.ttl_seconds = RESTORE_SECONDS;
  } else if (next.profile !== config.profile && !Object.hasOwn(patch, 'scope')) {
    Object.assign(next, { scope: undefined, target: undefined });
  } else if (next.profile === 'external_service' && next.scope !== config.scope && !Object.hasOwn(patch, 'target')) {
    // The approval is for the service at the address it has now.
    next.target = loadedOptions('external_services')?.options?.find((option) => option.value === next.scope)?.address;
  }
  if (next.format !== 'json') Object.assign(next, { private_fields: undefined, public_fields: undefined });
  const changed = {};
  for (const key of new Set([...Object.keys(config), ...Object.keys(next)])) {
    const value = KNOWN.has(key) && !SETTINGS[action].includes(key) ? undefined : next[key];
    if (value !== config[key]) changed[key] = value;
  }
  return changed;
}

/** The settings the block still needs before it can be saved, by the names its form uses. */
export function protectionMissing(config) {
  const given = (key) => typeof config[key] === 'string' && config[key].trim();
  const action = actionOf(config);
  if (action === 'anonymize') return ['profile', 'scope', 'target', 'purpose'].every(given) ? [] : [t('release_profile')];
  if (action === 'detect') return [];
  return [['target', 'receiving_model'], ['purpose', 'purpose']].filter(([key]) => !given(key)).map(([, name]) => t(name));
}

/** Why the server would refuse the block called `name`, or '' when it would not. */
export function protectionProblem(name, config) {
  const missing = protectionMissing(config);
  if (missing.length) return t('flow_incomplete', { name, fields: missing.join(', ') });
  const paths = [...(config.private_fields ?? []), ...(config.public_fields ?? [])];
  // eslint-disable-next-line no-control-regex
  const wrong = paths.find((path, index) => paths.indexOf(path) !== index || !/^(\/([^/*\x00-\x1f\x7f]+|\*))+$/.test(path));
  return wrong === undefined ? '' : t('flow_bad_path', { name, path: wrong });
}

/** What the outputs of the block mean; the names they are wired by stay as they are. */
export const protectionPort = (name) => t(`port_${name}`);

/** Lists that hold the names this block shows. */
export function protectionSources(config) {
  const action = actionOf(config);
  if (action === 'pseudonymize' && config.target) return ['model_ids'];
  if (action !== 'anonymize' || !config.scope) return [];
  return ['release_profiles', PLACES[config.profile]].filter(Boolean);
}

const chosen = (config) => loadedOptions('release_profiles')?.options
  ?.find((option) => option.value === releaseKey(config.profile, config.scope, config.target));

function ruleState(config, { rule, obstacle }) {
  if (!rule.enabled) return t('profile_off');
  if (obstacle) return t('profile_unavailable');
  return t(rule.purpose !== config.purpose ? 'profile_changed' : 'profile_linked');
}

/** Where an anonymizing block releases data to, for someone who may not list the profiles too. */
const destinationName = ({ profile, scope, target }) => (PLACES[profile] ? `${referenceName(PLACES[profile], scope)} · ${target}`
  : `${label('kind_', 'ml_dataset')} · ${label('training_', target)}`);

function releaseName(config) {
  if (protectionSources(config).some(referencePending)) return I18n.t('common.loading');
  return chosen(config)?.label ?? destinationName(config);
}

/** The block in a few words: [caption, value] of what its action really uses. */
export function protectionSummary(config) {
  const action = actionOf(config);
  const rows = [[t('flow_mode'), t(`flow_${action}`)]];
  if (action === 'anonymize') {
    if (!config.scope || !config.target) return rows;
    rows.push([t('release_profile'), releaseName(config)]);
    const option = chosen(config);
    return option ? [...rows, [t('format'), formatName(option.rule.format)], [t('status'), ruleState(config, option)]] : rows;
  }
  if (action === 'pseudonymize' && config.target) rows.push([t('receiving_model'), referenceName('model_ids', config.target)]);
  rows.push([t('format'), formatName(config.format || 'text')]);
  if (action === 'pseudonymize') {
    const seconds = config.ttl_seconds ?? RESTORE_SECONDS;
    const time = seconds % 60 ? `${seconds} s` : fmtDuration(seconds * 1000, I18n.getLanguage());
    rows.push([t('restorable'), t('restorable_for', { time })]);
  }
  return rows;
}

function byHand(config, field) {
  const bus = config.profile !== 'training';
  if (config.profile === 'external_service') {
    return field('profile', {}, true)
      + field('scope', { title_key: 'governance.external_service', dynamic_enum: { source: 'external_services' } }, true)
      + field('target', { title_key: 'governance.approved_address' }, true)
      + field('purpose', {}, true);
  }
  return field('profile', {}, true)
    + (bus ? field('scope', { title_key: 'governance.bus_instance', dynamic_enum: { source: 'bus_instances' } }, true)
      + field('target', { title_key: 'governance.topic', suggest: { source: 'bus_topics', of: 'scope' } }, true)
      : field('scope', { title_key: 'governance.dataset_id' }, true)
      + field('target', {
        title_key: 'governance.training_engine',
        enum: [{ value: '', label_key: 'governance.choose' }, ...['rust', 'autogluon', 'llm'].map((value) => ({ value, label_key: `governance.training_${value}` }))],
      }, true))
    + field('purpose', {}, true);
}

/** Why nothing leaves this node by the saved profile, and that only the author changes the choice. */
const obstacleText = ({ obstacle, elsewhere }) => `${elsewhere ? I18n.t('flows_config.topic_note.elsewhere', elsewhere) : t(`profile_${obstacle}`)} ${t('profile_kept')}`;

function linked(config, option) {
  const { rule, obstacle } = option;
  const changed = rule.purpose !== config.purpose;
  const state = chip(ruleState(config, option), ...(!rule.enabled || obstacle ? ['warn', 'ban'] : changed ? ['warn', 'alert'] : ['ok', 'check']));
  const facts = [['recipient', escapeHtml(rule.recipient)], ['purpose', escapeHtml(rule.purpose)], ['format', escapeHtml(formatName(rule.format))], ['status', state]];
  return `<div class="fb-release" data-state="${rule.enabled && !changed && !obstacle ? 'ok' : 'warn'}">
      <dl>${facts.filter(([, value]) => value).map(([name, value]) => `<dt>${escapeHtml(t(name))}</dt><dd>${value}</dd>`).join('')}</dl>
      ${rule.enabled ? '' : hint(t('profile_off_hint'))}
      ${obstacle ? hint(obstacleText(option)) : ''}
      ${changed && rule.enabled ? `${hint(t('profile_changed_hint'))}<tf-button variant="secondary" size="sm" icon="refresh" data-release-accept>${escapeHtml(t('profile_accept'))}</tf-button>` : ''}</div>`;
}

const policyLink = () => `<a class="fb-policy-link" href="${escapeAttr(href({ tab: 'policy' }))}">${escapeHtml(t('open_policy'))}</a>`;

function anonymizeForm(config, field) {
  const known = loadedOptions('release_profiles');
  if (!known?.options && !known?.failed) return `<p class="fb-field-hint" role="status">${escapeHtml(I18n.t('common.loading'))}</p>`;
  if (known.failed) return hint(t(known.forbidden ? 'profiles_hidden' : 'profiles_failed')) + byHand(config, field);
  const option = chosen(config);
  const offered = known.options.filter((item) => !item.inactive || item === option);
  const gone = !option && config.scope && config.target;
  if (!offered.length) {
    return `${gone ? `<tf-alert tone="warning" message="${escapeAttr(t('profile_gone', { name: releaseName(config) }))}"></tf-alert>` : ''}
      <div class="fb-release" data-state="none">${hint(t('no_profiles'))}${policyLink()}</div>`;
  }
  return `<div class="fb-field"><tf-select data-release wrap-selected label="${escapeAttr(`${t('release_profile')} *`)}" value="${escapeAttr(option?.value ?? '')}">
      ${option ? '' : `<option value="" selected disabled>${escapeHtml(t('choose'))}</option>`}
      ${offered.map((item) => `<option value="${escapeAttr(item.value)}"${item === option ? ' selected' : item.disabled ? ' disabled' : ''}>${escapeHtml(item.elsewhere ? `${item.label} (${item.description})` : item.label)}</option>`).join('')}</tf-select></div>
    ${option ? linked(config, option) : ''}
    ${gone ? `<tf-alert tone="warning" message="${escapeAttr(t('profile_gone', { name: releaseName(config) }))}"></tf-alert>` : ''}
    ${policyLink()}`;
}

/** The form of the block. `field(key, overrides, required)` draws one setting of its schema. */
export function protectionForm(config, field) {
  const action = actionOf(config);
  const content = () => field('format')
    + (config.format === 'json' ? field('private_fields') + field('public_fields') + hint(t('schema_flow')) : '');
  const body = {
    detect: content,
    pseudonymize: () => field('target', { title_key: 'governance.receiving_model', description_key: 'governance.receiving_model_hint', dynamic_enum: { source: 'model_ids', category: 'llm' } }, true)
      + field('purpose', {}, true) + content() + field('ttl_seconds'),
    anonymize: () => anonymizeForm(config, field),
  }[action];
  return `${field('mode')}${hint(t(`flow_${action}_hint`))}${body()}${hint(t('flow_ports'))}`;
}

/** The state of the list each open form was last drawn from. */
const drawnFrom = new WeakMap();

function profilesState() {
  const { options, failed, forbidden } = loadedOptions('release_profiles') ?? {};
  return JSON.stringify([options, failed, forbidden]);
}

/**
 * Wires what is not a plain field: the list of profiles and the choice made from
 * it. `body` lives as long as the block stays open, so the list is asked for once
 * per opening and the form is redrawn only when the answer says something else.
 */
export function bindProtection(body, config, { change, redraw }) {
  if (actionOf(config) !== 'anonymize') return;
  if (!drawnFrom.has(body)) {
    const read = () => refreshOptions('release_profiles').catch(() => {}).then(() => {
      if (body.isConnected && drawnFrom.get(body) !== profilesState()) redraw();
    });
    // What was listed under the former rights must neither stay on the screen nor be withheld any longer.
    whileShown(body, null, null, () => { resetReferences(); read(); redraw(); });
    read();
  }
  drawnFrom.set(body, profilesState());
  const accept = (option) => {
    if (!option) return;
    const { destination, scope, target, purpose } = option.rule;
    change({ profile: destination, scope, target, purpose });
  };
  body.querySelector('[data-release]')?.addEventListener('change', ({ target }) => {
    accept(loadedOptions('release_profiles').options.find((option) => option.value === target.value));
  });
  body.querySelector('[data-release-accept]')?.addEventListener('click', () => accept(chosen(config)));
}

/** A setting as it is known before a run: '' when an expression replaces it or nothing is set yet. */
export function fixedSetting(config, key) {
  return Object.hasOwn(config?.input_mapping ?? {}, key) ? '' : String(config?.[key] ?? '').trim();
}

/** The models a name can lead to, or null when the loaded lists do not tell. */
function modelsBehind(name) {
  const aliases = loadedOptions('model_aliases')?.options;
  const alias = aliases?.find((option) => option.value === name && !option.inactive);
  if (alias) return alias.targets.length ? alias.targets : null;
  return aliases || loadedOptions('model_ids')?.options?.some((option) => option.value === name) ? [name] : null;
}

/** Pairs of a protection block and the block its result goes straight to, with `node` on either side. */
function directLinks(node, { nodes, edges }) {
  const byId = new Map(nodes.map((item) => [item.id, item]));
  const pairs = new Map(edges
    .filter((edge) => (edge.from_node === node.id || edge.to_node === node.id) && (edge.from_port || 'full') === 'full')
    .map((edge) => [`${edge.from_node} ${edge.to_node}`, { guard: byId.get(edge.from_node), receiver: byId.get(edge.to_node) }]));
  return [...pairs.values()].filter(({ guard, receiver }) => guard?.type === 'data_protection' && receiver);
}

/** The topic of `instance` that a protection block wired straight to `node` releases data to, or ''. */
export function approvedTopic(node, graph, instance) {
  return directLinks(node, graph).map(({ guard }) => guard.config)
    .find((config) => actionOf(config) === 'anonymize' && config.profile === 'bus' && config.scope === instance)?.target ?? '';
}

function modelMismatch(guard, receiver) {
  const used = fixedSetting(receiver.config, 'model');
  const expected = fixedSetting(guard.config, 'target');
  if (!used || !expected || (modelsBehind(used)?.includes(expected) ?? true)) return null;
  return {
    copy: 'flow_model_mismatch', used: referenceName('models', used), expected: referenceName('model_ids', expected),
    action: 'flow_use_model', patch: { model: expected },
  };
}

function topicMismatch(guard, receiver) {
  const { profile, scope, target } = guard.config;
  const [instance, topic] = ['instance_id', 'topic'].map((key) => fixedSetting(receiver.config, key));
  if (!scope || !target || (!instance && !topic)) return null;
  const bus = profile === 'bus';
  if (bus && (!instance || instance === scope) && (!topic || topic === target)) return null;
  const computed = ['instance_id', 'topic'].some((key) => Object.hasOwn(receiver.config.input_mapping ?? {}, key));
  return {
    copy: 'flow_topic_mismatch', expected: destinationName(guard.config),
    used: [instance && referenceName('bus_instances', instance), topic].filter(Boolean).join(' · '),
    action: 'flow_use_topic', patch: bus && !computed ? { instance_id: scope, topic: target } : null,
  };
}

function serviceMismatch(guard, receiver) {
  const { profile, scope, target } = guard.config;
  const used = fixedSetting(receiver.config, 'service_id');
  if (!scope || !target || !used || (profile === 'external_service' && used === scope)) return null;
  return {
    copy: 'flow_service_mismatch', used: referenceName('external_services', used), expected: destinationName(guard.config),
    action: 'flow_use_service', patch: profile === 'external_service' ? { service_id: scope } : null,
  };
}

const RECEIVERS = {
  llm: { action: 'pseudonymize', source: 'models', mismatch: modelMismatch },
  bus_publish: { action: 'anonymize', source: 'bus_instances', mismatch: topicMismatch },
  external_service: { action: 'anonymize', source: 'external_services', mismatch: serviceMismatch },
};

/**
 * Protected data wired straight to a model, a topic or a service other than the approved
 * one, seen from the block `node` on either end of the cable. It only advises:
 * a value the caller or an expression gives at run time is never reported, and
 * the server decides on its own. `pending` lists the names still to be loaded.
 */
export function protectionMismatches(node, graph, names) {
  const pending = new Set();
  const found = [];
  for (const { guard, receiver } of directLinks(node, graph)) {
    const rule = RECEIVERS[receiver.type];
    if (!rule || rule.action !== actionOf(guard.config)) continue;
    for (const source of [rule.source, PLACES[guard.config.profile]]) if (source && referencePending(source)) pending.add(source);
    const problem = rule.mismatch(guard, receiver);
    if (!problem) continue;
    const { copy, used, expected, action, patch } = problem;
    found.push({
      text: t(copy, { guard: names.get(guard.id), receiver: names.get(receiver.id), used, expected }),
      fix: patch && receiver.id === node.id ? { label: t(action), patch } : null,
    });
  }
  return { found, pending: [...pending] };
}
