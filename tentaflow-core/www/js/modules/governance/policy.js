// ============ File: policy.js - Install the local detector and configure exact, audited disclosure destinations. ============

import { I18n } from '/js/i18n.js';
import { ApiBinary } from '/js/protocol/api-binary-shim.js';
import { escapeHtml as e, toast } from '/js/utils.js';
import { byId, init as loadManifest } from '../catalog/manifest-store.js';
import { ORIGINS } from '../events.js';
import { TRAINERS, trainerModels } from '../ml-studio-engines.js';
import { userTopics } from '../tentabus/model.js';
import { nodeEnvironment, otherEnvironment } from '../tentabus/topic-environment.js';
import { protectableFormat } from '../tentabus/topic-protection.js';
import { busInstances } from './api.js';
import { activityOptions } from './list.js';
import {
  area, assetName, banner, btn, card, chip, findAssets, formatName, glyph, iconBtn, input, label, lookup, message, modelName, modelVersion,
  named, on, operation, origin, problem, ruleProfile, select, suggestions, t, technical, tr, value,
} from './widgets.js';

const operations = [
  'chat', 'embeddings', 'rerank', 'knowledge.graph', 'speech.transcription', 'speech.synthesis', 'speech.activity', 'document.parse',
  'image.generate', 'service.call', 'benchmark', 'code.delegation', 'document.infer', 'document.summary', 'document_classification', 'ocr', 'detect', 'pseudonymize', 'anonymize',
  'bus.anonymize', 'external_service.anonymize', 'training.anonymize', 'training.rust', 'training.autogluon', 'training.llm',
  'training.recognition', 'training.classifier', 'training.ocr', 'training.speech', 'mlstudio.evaluate',
  'distill.questions', 'distill.teacher', 'distill.rejected', 'vision.ocr', 'vision.detect',
  'vision.classify', 'vision.face', 'vision.emotion', 'vision.person', 'vision.pose',
  'vision.infer', 'vision.depth', 'vision.palm', 'vision.hand', 'vision.vehicle',
];
const engines = ['rust', 'autogluon', 'llm'];
const values = (prefix, items) => items.map((key) => [key, label(prefix, key)]);
const readLines = (row, key) => value(row, key).split(/\r?\n/).map((s) => s.trim()).filter(Boolean);
const field = (row, key) => row.querySelector(`[data-field="${key}"]`);

/// The key ML Studio records the work of an engine under: `mlstudio/<node>/<engine>`.
const trainer = (serviceId) => /^mlstudio\/([^/]+)\/([^/]+)$/.exec(serviceId)?.slice(1) ?? [];
const trainerName = (engine, place) => ['ML Studio', label('training_', engine), place].filter(Boolean).join(' · ');

/// What a deployed training engine can start from. The files of an engine on this
/// node are the ones this build came with, so their digest is the proof of its version.
function trainerEntries(service, node, place) {
  const engine = TRAINERS[service.engineId];
  const manifest = byId(service.engineId);
  const digest = node.isLocal && !service.updateAvailable
    && (service.deployMethod === 'docker' ? manifest?.docker_source_hash : manifest?.native_source_hash);
  const entry = { serviceId: `mlstudio/${node.nodeId}/${engine}`, name: trainerName(engine, place), group: t('group_training') };
  if (engine === 'llm') {
    return [...trainerModels(engine).map(([modelId, label]) => ({ ...entry, modelId, label, source: 'revision' })),
      { ...entry, modelId: '', label: t('other_base'), detail: [t('other_base_detail'), place].filter(Boolean).join(' · '), source: 'revision', other: true }];
  }
  return trainerModels(engine).map(([modelId, label]) => ({
    ...entry, modelId, label, ...(digest ? { source: 'sha256', digest } : { source: 'provider', note: node.isLocal ? 'engine_unproven' : 'engine_remote' }),
  }));
}

/// What the policy refers to by identifier, under the names this reader may see.
/// Each source is asked once per page; a refusal leaves its entries unnamed.
class Directory {
  constructor(policy) {
    this.activities = new Map(policy.activities);
    this.datasets = new Map(policy.datasets);
    this.externals = policy.services;
  }

  /// The external service of a rule as it is now: its name and address, nothing when it is gone.
  external(row) {
    const [, name, address] = this.externals.find(([id]) => id === row.scope) ?? [];
    return { name, address };
  }

  services() {
    this.deployed ??= Promise.all([
      ApiBinary.list('serviceListRequest', { arrayKey: 'services' }),
      ApiBinary.list('meshNodeListRequest', { arrayKey: 'nodes' }),
      loadManifest(),
    ]).then(([services, nodes]) => {
      const found = services.flatMap((service) => {
        const node = nodes.find((n) => service.nodeId ? n.nodeId === service.nodeId : n.isLocal);
        if (service.nodeId && !node) return [];
        const place = node && !node.isLocal ? node.displayName || node.hostname : '';
        if (Object.hasOwn(TRAINERS, service.engineId)) return node ? trainerEntries(service, node, place) : [];
        const serviceId = node && !node.isLocal ? `${node.nodeId}/${service.id}` : String(service.id);
        const name = [service.displayName || service.engineId, place].filter(Boolean).join(' · ');
        return (service.models ?? []).filter((model) => model.modelName).map((model) => ({
          serviceId, modelId: model.modelName, label: modelName(model.modelName), name, group: t('group_models'),
          note: service.deployMethod === 'native_embedded' ? 'self_versioned' : '',
        }));
      });
      // Speech is trained by the node itself, so no service stands for it.
      const here = nodes.find((n) => n.isLocal);
      if (here) {
        found.push(...trainerModels('speech').map(([modelId, label]) => ({
          serviceId: `mlstudio/${here.nodeId}/speech`, modelId, label, name: trainerName('speech'), group: t('group_training'), source: 'revision',
        })));
      }
      // Two services of one engine on one node do the same training work.
      const { models = [], training = [] } = Object.groupBy(new Map(found.map((item) => [`${item.serviceId} ${item.modelId}`, item])).values(),
        ({ group }) => group === t('group_training') ? 'training' : 'models');
      return [...models, ...training];
    });
    return this.deployed;
  }

  buses() {
    this.instances ??= busInstances();
    return this.instances;
  }

  async serviceName(id) {
    const known = (await this.services().catch(() => [])).find((item) => item.serviceId === id);
    const [, engine] = trainer(id);
    const internal = engine ? trainerName(engine) : id.split('/')[0] === 'cli' ? 'Code Studio' : '';
    return named(known?.name ?? internal, 'service');
  }

  async busName(id) {
    return named((await this.buses().catch(() => [])).find((bus) => bus.id === id)?.name, 'instance');
  }
}

const datasetLabel = (name) => name ? assetName(name, 'ml_dataset') : named('', 'dataset');
const pinnedName = (row) => modelName(row.modelId, trainer(row.serviceId ?? '')[1]);

const pin = {
  icon: 'brain',
  async describe(row, directory) {
    const digest = row.modelVersion && (await directory.services().catch(() => []))
      .find((item) => item.serviceId === row.serviceId && item.modelId === row.modelId)?.digest;
    return {
      name: row.modelId ? pinnedName(row) : t('add_models'),
      detail: row.serviceId ? await directory.serviceName(row.serviceId) : t('pick_service'),
      state: digest && digest !== row.modelVersion ? chip(t('engine_newer'), 'warn', 'alert')
        : row.modelVersion ? chip(modelVersion(row.modelId, row.modelVersion), 'ok', 'check') : '',
    };
  },
  form(host, row, { directory }, refresh) {
    host.innerHTML = `<div class="dg-fields">
        <div class="dg-wide">${lookup('deployment')}<div data-services></div></div>
        <div class="dg-wide" data-other hidden>${input('baseModel', row.modelId, `hint="${tr('base_model_hint')}"`, 'base_model')}</div>
        <div data-proof>${select('source', values('proof_', ['revision', 'sha256', 'provider']), row.source || 'revision', 'version_source')}</div>
        <div data-proof>${input('modelVersion', row.modelVersion, 'required')}</div>
        <div class="dg-wide" data-note role="status" hidden></div></div>
      <tf-disclosure class="dg-technical" label="${tr('manual_service')}">
        ${message(t('provider_path_hint'))}
        <div class="dg-fields">${input('serviceId', row.serviceId, 'required') + input('modelId', row.modelId, 'required')}</div></tf-disclosure>`;
    const picker = field(host, 'deployment');
    const manual = host.querySelector('tf-disclosure');
    let items = [];
    const explain = () => field(host, 'modelVersion').setAttribute('hint', t('version_hint_' + value(host, 'source')));
    /// Shows what the chosen entry asks for. The version of an engine whose files
    /// are known is not a question, unless the reader wants to enter all by hand.
    function settle(item) {
      const proven = !!item?.digest && value(host, 'modelVersion') === item.digest;
      host.querySelector('[data-other]').hidden = !item?.other;
      host.querySelectorAll('[data-proof]').forEach((part) => { part.hidden = proven && !manual.open; });
      const note = proven ? 'version_from_engine' : item?.digest ? 'engine_changed' : item?.note;
      const line = host.querySelector('[data-note]');
      line.hidden = !note;
      line.innerHTML = note ? message(t(note), note === 'engine_changed' ? 'warning' : '') : '';
      explain();
    }
    let current = null;
    directory.services().then((found) => {
      if (!host.isConnected) return;
      items = found;
      picker.options = items.map((item, index) => ({ value: String(index), label: item.label, description: item.detail ?? item.name, group: item.group }));
      const held = items.filter((item) => item.serviceId === row.serviceId);
      current = held.find((item) => item.modelId === row.modelId) ?? held.find((item) => item.other);
      picker.value = current?.label ?? (row.modelId && pinnedName(row));
      settle(current);
      if (!items.length) throw new Error(t('no_services'));
    }).catch((error) => {
      if (!host.isConnected) return;
      host.querySelector('[data-services]').innerHTML = message(problem(error), 'warning');
      manual.open = true;
    });
    picker.addEventListener('change', ({ detail }) => {
      const item = items[detail?.value];
      if (!item) return;
      const other = item.serviceId !== value(host, 'serviceId') || item.modelId !== value(host, 'modelId');
      field(host, 'serviceId').value = item.serviceId;
      field(host, 'modelId').value = item.modelId;
      field(host, 'baseModel').value = item.modelId;
      if (item.source) field(host, 'source').value = item.source;
      // A version belongs to one model of one service, so it never moves to another.
      if (item.digest || other) field(host, 'modelVersion').value = item.digest ?? '';
      current = item;
      settle(item);
      refresh();
    });
    field(host, 'baseModel').addEventListener('input', () => { field(host, 'modelId').value = value(host, 'baseModel'); });
    field(host, 'source').addEventListener('change', explain);
    manual.addEventListener('toggle', () => settle(current));
    explain();
    return () => Object.fromEntries(['serviceId', 'modelId', 'modelVersion', 'source'].map((k) => [k, value(host, k)]));
  },
  check(row) {
    if (!row.serviceId || !row.modelId || !row.modelVersion) throw new Error(t('pin_incomplete'));
  },
};

const purpose = {
  icon: 'list',
  describe(row, directory) {
    const reference = row.activityId ? named(directory.activities.get(row.activityId), 'activity') : row.externalRef;
    return {
      name: row.operation ? `${operation(row.operation)} · ${origin(row.origin)}` : t('add_purposes'),
      detail: row.purpose || '',
      state: reference ? chip(reference, 'neutral', row.activityId ? 'list' : 'file-text') : '',
    };
  },
  form(host, row, { view, directory }) {
    const kinds = operations.map((key) => [key, operation(key)]);
    if (row.operation && !operations.includes(row.operation)) kinds.push([row.operation, operation(row.operation)]);
    const internal = view.can('activities.read');
    const choices = [['external', t('external_register')]];
    if (internal || row.activityId) choices.unshift(['internal', t('activity_id')]);
    host.innerHTML = `<div class="dg-fields">${select('origin', ORIGINS.map((key) => [key, origin(key)]), row.origin || 'chat')}
      ${select('operation', kinds, row.operation || 'chat')}
      ${select('reference', choices, row.activityId || (internal && !row.externalRef) ? 'internal' : 'external')}
      <div data-external>${input('externalRef', row.externalRef)}</div>
      <div data-internal>${internal ? `${lookup('activityId')}<p class="dg-hint">${tr('activity_choice')}</p>` : message(t('activity_hidden'))}</div>
      <div class="dg-wide">${area('purpose', row.purpose, 4096)}</div></div>`;
    const redraw = () => {
      host.querySelector('[data-internal]').hidden = value(host, 'reference') !== 'internal';
      host.querySelector('[data-external]').hidden = value(host, 'reference') !== 'external';
    };
    field(host, 'reference').addEventListener('change', redraw);
    redraw();
    let selected = row.activityId;
    if (internal) {
      const combo = field(host, 'activityId');
      combo.value = selected ? named(directory.activities.get(selected), 'activity') : '';
      combo.addEventListener('input', () => { selected = null; });
      suggestions(host, 'activityId', (query) => activityOptions(view, query, row.activityId), (id, name) => {
        selected = id;
        if (id) directory.activities.set(id, name);
      });
    }
    return () => {
      const external = value(host, 'reference') === 'external';
      return {
        origin: value(host, 'origin'), operation: value(host, 'operation'), purpose: value(host, 'purpose'),
        activityId: external ? null : selected, externalRef: external ? value(host, 'externalRef') : null,
      };
    };
  },
  check(row) {
    if (!row.activityId && !row.externalRef) throw new Error(t('choose_reference'));
  },
};

/// Where a new profile leads: chosen by name, typed only when no list can be read.
/// `picked` gets the chosen topic as the instance describes it, `null` for a typed one.
function busTarget(host, row, { directory }, picked) {
  host.innerHTML = '<div data-pick="scope"></div><div data-pick="target"></div>';
  const [scope, target] = host.children;
  const byHand = (box, key, caption) => { box.innerHTML = input(key, row[key], 'required', caption); };
  async function topics(instanceId, wanted) {
    let list = [];
    let here = '';
    try {
      const [answer, environment] = await Promise.all([ApiBinary.action('busTopicListRequest', { instanceId }), nodeEnvironment()]);
      here = environment;
      list = userTopics(answer?.payload?.TopicListResponse?.topics).sort((a, b) => a.name.localeCompare(b.name));
    } catch {
      // The reader may write the policy without a right to this instance: the topic is typed.
    }
    if (!host.isConnected || value(scope, 'scope') !== instanceId) return;
    const known = list.filter((topic) => !wanted || topic.name === wanted);
    // A topic of another environment stays on offer, because the rule is the organization's; it is only never the one proposed first.
    const ready = known.filter(protectableFormat);
    const first = ready.find((topic) => !otherEnvironment(topic, here)) ?? ready[0];
    if (first) {
      target.innerHTML = `${select('target', [], '', 'topic')}<p class="dg-hint" data-environment role="status"></p>`;
      const names = field(target, 'target');
      const choose = (topic) => {
        const elsewhere = otherEnvironment(topic, here);
        target.querySelector('[data-environment]').textContent = elsewhere ? t('topic_elsewhere', elsewhere) : '';
        return topic;
      };
      names.setOptions(list.map((topic) => {
        const usable = !!protectableFormat(topic);
        const elsewhere = otherEnvironment(topic, here);
        const notes = [elsewhere && t('topic_elsewhere_short', elsewhere), !usable && t('format_unsupported')].filter(Boolean);
        return { value: topic.name, label: notes.length ? `${topic.name} (${notes.join(', ')})` : topic.name, disabled: !usable };
      }), first.name);
      names.addEventListener('change', () => picked(choose(list.find((topic) => topic.name === names.value))));
      choose(first);
    } else if (known.length) target.innerHTML = message(t('no_protectable_topic'), 'warning');
    else byHand(target, 'target', 'topic');
    picked(first ?? null);
  }
  directory.buses().then(async (instances) => {
    if (!host.isConnected) return;
    const chosen = row.scope ? instances.find((bus) => bus.id === row.scope) : instances[0];
    if (!chosen) throw new Error(t('unavailable_instance'));
    scope.innerHTML = select('scope', instances.map((bus) => [bus.id, named(bus.name, 'instance')]), chosen.id, 'bus_instance');
    field(scope, 'scope').addEventListener('change', () => topics(value(scope, 'scope')));
    await topics(chosen.id, row.target);
  }).catch(() => {
    if (!host.isConnected) return;
    byHand(scope, 'scope', 'instance_id');
    byHand(target, 'target', 'topic');
    picked(null);
  });
  return () => ({ scope: value(host, 'scope'), target: value(host, 'target') });
}

function trainingTarget(host, row, { view, directory }) {
  const listed = view.can('catalog.read');
  host.innerHTML = `<div>${listed ? lookup('scope', 'dataset') : input('scope', '', 'required', 'dataset_id')}</div>
    <div>${select('target', values('training_', engines), 'llm', 'training_engine')}</div>`;
  let scope = '';
  if (listed) {
    field(host, 'scope').addEventListener('input', () => { scope = ''; });
    suggestions(host, 'scope', (text) => findAssets(text, async (query) => {
      const { rows } = await view.send('ListAssets', { query, kind: 'ml_dataset', limit: 50 });
      return rows.map((row) => ({ value: row.nativeId, label: datasetLabel(row.name) }));
    }), (id, name) => {
      scope = id || '';
      if (id) directory.datasets.set(id, name);
    });
  }
  return () => ({ scope: listed ? scope : value(host, 'scope'), target: value(host, 'target') });
}

/// A consent names a service and the address it has now. Both come from the list of services, so neither is typed.
function serviceTarget(host, row, { directory }) {
  const services = directory.externals;
  if (!services.length) {
    host.innerHTML = `<div class="dg-wide">${message(t('no_external_services'), 'warning')}</div>`;
    return () => ({ scope: '', target: '' });
  }
  const chosen = services.find(([id]) => id === row.scope) ?? services[0];
  host.innerHTML = `<div class="dg-wide">${select('scope', services.map(([id, name]) => [id, name]), chosen[0], 'external_service')}
    <p class="dg-hint" data-address role="status"></p></div>`;
  const address = () => services.find(([id]) => id === value(host, 'scope'))?.[2] ?? '';
  const show = () => { host.querySelector('[data-address]').textContent = t('service_address', { address: address() }); };
  field(host, 'scope').addEventListener('change', show);
  show();
  return () => ({ scope: value(host, 'scope'), target: address() });
}

/// What a release profile can lead to: how it is named, picked and which formats it takes.
const destinations = {
  bus: {
    icon: 'bus', formats: ['text', 'json', 'xml', 'hl7v2'], pick: busTarget, id: 'instance_id',
    name: async (row, directory) => `${await directory.busName(row.scope)} · ${row.target}`,
  },
  external_service: {
    icon: 'globe', formats: ['text', 'json'], pick: serviceTarget, id: 'external_service_id',
    name: (row, directory) => `${named(directory.external(row).name, 'service')} · ${row.target}`,
    /// Why a saved consent gives nothing any more.
    lapsed(row, directory) {
      const { address } = directory.external(row);
      if (address === undefined) return { state: 'service_gone', hint: t('service_gone_hint') };
      return address === row.target ? null : { state: 'service_moved', hint: t('service_moved_hint', { address }) };
    },
  },
  training: {
    icon: 'database', formats: ['csv', 'jsonl'], pick: trainingTarget, id: 'dataset_id',
    name: (row, directory) => `${datasetLabel(directory.datasets.get(row.scope))} · ${label('training_', row.target)}`,
  },
};

const release = {
  /// A saved one is only ever switched off: without it the original would pass, so the server refuses its removal.
  kept: true,
  async describe(row, directory) {
    const { icon, name, lapsed } = destinations[row.destination];
    const chosen = row.scope && row.target;
    const lost = chosen && row.enabled && lapsed?.(row, directory);
    return {
      icon,
      name: chosen ? await name(row, directory) : t('add_' + row.destination),
      detail: [row.recipient && t('for_recipient', { name: row.recipient }), row.purpose].filter(Boolean).join(' · '),
      state: (row.format ? chip(formatName(row.format)) : '')
        + (lost ? chip(t(lost.state), 'warn', 'alert') : chip(t(row.enabled ? 'profile_on' : 'profile_off'), row.enabled ? 'ok' : 'neutral', row.enabled ? 'check' : 'ban')),
    };
  },
  form(host, row, context, refresh) {
    const { formats, pick, id, lapsed } = destinations[row.destination];
    const lost = row.saved && lapsed?.(row, context.directory);
    host.innerHTML = `<tf-toggle data-enable label="${tr('allow_release')}" ${row.enabled ? 'checked' : ''}></tf-toggle>
      <p class="dg-hint" data-enable-hint role="status"></p>
      ${lost ? message(lost.hint, 'warning') : ''}
      ${row.saved ? '' : '<div class="dg-fields" data-target></div>'}
      <div class="dg-fields">
        ${select('format', formats.map((v) => [v, formatName(v)]), row.format || formats[0])}
        ${input('recipient', row.recipient, 'required maxlength="512"')}
        ${area('purpose', row.purpose, 1024) + area('riskAssessment', row.riskAssessment)}
      </div>
      <div data-schema><div data-schema-hint></div>
        <div class="dg-fields">${area('privateFields', row.privateFields?.join('\n'), 65536)}
          ${area('publicFields', row.publicFields?.join('\n'), 65536)}</div></div>
      ${row.saved ? technical([[id, row.scope]]) : ''}`;
    const toggle = host.querySelector('[data-enable]');
    const redraw = () => {
      host.querySelector('[data-enable-hint]').textContent = [
        t(`release_${toggle.checked ? 'on' : 'off'}_${row.destination}`), row.saved && t('release_kept'),
      ].filter(Boolean).join(' ');
      const format = value(host, 'format');
      host.querySelector('[data-schema]').hidden = format === 'text';
      const hint = ['xml', 'hl7v2'].includes(format) ? 'schema_hint_' + format : 'schema_hint';
      host.querySelector('[data-schema-hint]').innerHTML = message(t(hint));
    };
    field(host, 'format').addEventListener('change', redraw);
    toggle.addEventListener('change', redraw);
    redraw();
    // The messages of a listed topic have one format, and a rule with any other would stop the topic.
    const picked = (topic) => {
      const format = field(host, 'format');
      if (topic) format.value = protectableFormat(topic);
      format.toggleAttribute('disabled', !!topic);
      format.setAttribute('hint', topic ? t('format_from_topic') : '');
      redraw();
      refresh();
    };
    const target = row.saved ? () => ({ scope: row.scope, target: row.target })
      : pick(host.querySelector('[data-target]'), row, context, picked);
    return () => {
      const format = value(host, 'format');
      const paths = (key) => format === 'text' ? [] : readLines(host, key);
      return {
        destination: row.destination, ...target(), format,
        privateFields: paths('privateFields'), publicFields: paths('publicFields'),
        purpose: value(host, 'purpose'), riskAssessment: value(host, 'riskAssessment'),
        recipient: value(host, 'recipient'), enabled: toggle.checked,
      };
    };
  },
  check(row) {
    if (!row.scope || !row.target) throw new Error(t('choose_target'));
  },
};

/// One rule reads as a sentence; its form opens below it. The form is built only
/// when asked for, so a long policy stays a list and asks for no inventories.
function ruleItem(host, initial, editor, context) {
  const item = document.createElement('section');
  item.className = 'dg-rule';
  host.append(item);
  item.innerHTML = `<header><span data-icon></span><div class="dg-rule-name"><strong></strong><span class="dg-secondary"></span></div>
      <span class="dg-tags" data-state></span><span class="dg-rule-actions">${iconBtn('edit', 'edit', 'edit') + (editor.kept && initial.saved ? '' : iconBtn('remove', 'remove', 'trash'))}</span></header>
    <div class="dg-rule-form" hidden></div>`;
  const form = item.querySelector('.dg-rule-form');
  const edit = item.querySelector('[data-action="edit"]');
  let read = () => initial;
  let generation = 0;
  async function describe() {
    const current = ++generation;
    const { icon = editor.icon, name, detail, state } = await editor.describe(read(), context.directory);
    if (current !== generation) return;
    item.querySelector('[data-icon]').innerHTML = glyph(icon);
    item.querySelector('strong').textContent = name;
    item.querySelector('.dg-rule-name > .dg-secondary').textContent = detail;
    item.querySelector('[data-state]').innerHTML = state;
  }
  function open(shown) {
    if (shown && !form.childElementCount) read = editor.form(form, initial, context, describe);
    form.hidden = !shown;
    item.classList.toggle('open', shown);
    edit.setAttribute('aria-expanded', String(shown));
  }
  on(item, 'edit', () => open(form.hidden));
  form.addEventListener('change', describe);
  describe();
  return {
    item, open,
    /// The rule as it will be saved. An unfinished one opens, so its fault is on screen.
    read() {
      const { saved, ...row } = read();
      try {
        editor.check?.(row);
      } catch (error) {
        open(true);
        item.scrollIntoView({ block: 'center' });
        throw error;
      }
      return row;
    },
  };
}

function collection(context, key, initial, editor) {
  const { view } = context;
  const host = view.host.querySelector(`[data-items="${key}"]`);
  const items = new Set();
  const redraw = () => { host.toggleAttribute('data-empty', !items.size); };
  function add(row) {
    const rule = ruleItem(host, row, editor, context);
    items.add(rule);
    on(rule.item, 'remove', () => {
      items.delete(rule);
      rule.item.remove();
      view.dirty = true;
      redraw();
    });
    redraw();
    return rule;
  }
  const saved = initial.map((row) => [row, add({ ...row, saved: true })]);
  redraw();
  const start = (row) => {
    view.dirty = true;
    const rule = add(row);
    rule.open(true);
    rule.item.scrollIntoView({ block: 'nearest' });
  };
  if (key === 'releases') {
    for (const destination of Object.keys(destinations)) on(view.host, 'add-' + destination, () => start({ destination, enabled: false }));
    const asked = view.state.release;
    if (asked) {
      // Opened from the place the rule protects. A new one is only prepared here: nothing is changed until the reader edits it.
      const rule = saved.find(([row]) => Object.keys(asked).every((part) => row[part] === asked[part]))?.[1]
        ?? add({ ...asked, enabled: false });
      rule.open(true);
      rule.item.scrollIntoView({ block: 'start' });
      view.state.scroll = null;
    }
  } else on(view.host, 'add-' + key, () => start({}));
  return () => [...items].map((rule) => rule.read());
}

export async function showPolicy(view) {
  const { host, send } = view;
  const policy = await send('Policy');
  const context = { view, directory: new Directory(policy) };
  const add = (kind) => btn('add_' + kind, 'add-' + kind, 'secondary', 'icon="plus"');
  const group = (name, buttons) => card(name, `<p class="dg-hint">${tr(name + '_hint')}</p>
    <div data-items="${name}" data-none="${tr('none_' + name)}"></div>`, buttons);
  host.innerHTML = '<div data-detector role="status"></div>'
    + `<div data-editing>
      ${card('enforcement', `<div class="dg-choice"><tf-select data-field="enforcement" aria-label="${tr('enforcement')}" value="${e(policy.enforcement)}">${
        values('mode_', ['local', 'protected', 'strict']).map(([v, name]) => `<option value="${v}"${v === policy.enforcement ? ' selected' : ''}>${e(name)}</option>`).join('')}</tf-select>
        <p class="dg-hint" data-mode role="status"></p></div>`)}
      ${group('models', add('models'))}
      ${group('purposes', view.can('jobs.write') ? add('purposes') : '')}
      ${group('releases', Object.keys(destinations).map(add).join(''))}
      <div class="dg-save"><span class="dg-secondary">${e(t('policy_number', { n: policy.revision }))}</span>
        <div data-errors></div><div class="dg-actions">${btn('save_policy', 'save', 'primary')}</div></div></div>`;
  const detector = host.querySelector('[data-detector]');
  function installed(version) {
    detector.innerHTML = version
      ? card('detector', `<p class="dg-hint">${tr('detector_hint')}</p>${technical([['detector_version', version]])}`, chip(ruleProfile(version)) + chip(t('ready'), 'ok', 'check'))
      : card('detector', banner(t('not_installed'), btn('install', 'install', 'primary', 'icon="download"')) + `<p class="dg-hint">${tr('detector_hint')}</p>`);
    on(detector, 'install', async () => {
      const button = detector.querySelector('[data-action="install"]');
      button.textContent = t('installing');
      try {
        const answer = await send('InstallDetector');
        if (!answer.detector) throw new Error(t('install_error'));
        installed(answer.detector);
      } catch (error) {
        button.textContent = t('install');
        throw error;
      }
    });
  }
  installed(policy.detector);
  const enforcement = field(host, 'enforcement');
  const describe = () => { host.querySelector('[data-mode]').textContent = t('mode_' + enforcement.value + '_hint'); };
  enforcement.addEventListener('change', describe);
  describe();
  const models = collection(context, 'models', policy.models, pin);
  const purposes = collection(context, 'purposes', policy.purposes, purpose);
  const releases = collection(context, 'releases', policy.releases, release);
  on(host, 'save', async () => {
    const payload = {
      revision: policy.revision, enforcement: enforcement.value, models: models(), releases: releases(), purposes: purposes(),
    };
    await send('SetPolicy', payload);
    view.dirty = false;
    toast(t('saved'), 'success');
    await view.go('policy', null, { replace: true });
  });
}
