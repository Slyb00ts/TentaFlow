// ===== File: flows-builder/cards.js - what a step of a diagram looks like: its size, its ports, its markup =====
//
// Sizes are functions of the data, never measured: the arrows are routed before
// anything is drawn, and a measured height would make them wait for a layout.

import { escapeAttr, escapeHtml } from '/js/utils.js';
import { I18n } from '/js/i18n.js';
import { getNodeDisplayTitle, getNodeName, getPortName, settingCaption } from '/js/modules/flows-builder/node-i18n.js';
import { nodeGroup, nodeIconId, nodeTone } from '/js/modules/flows-builder/node-visuals.js';
import { ModelModalities } from '/js/modules/flows-builder/model-modalities.js';
import { busConsumerText } from '/js/modules/flows-builder/bus-consumer.js';
import { NODE_TYPE as COMBINE, combineUnread, givesDocument } from './combine-fields.js';
import { HL7_UNREAD, NODE_TYPE as HL7_MESSAGE } from './hl7-message.js';
import { FHIR_UNREAD, NODE_TYPE as FHIR_RESOURCE } from './fhir-resource.js';
import { FILE_UNREAD, NODE_TYPE as FILE_BLOCK } from './file-block.js';
import { conditionOperatorKnown, conditionRequired, conditionUnused } from './condition.js';
import { protectionMissing, protectionPort, protectionSources, protectionSummary } from './data-protection.js';
import { pinSettings } from './prompt-pin.js';
import { configValueText, referenceCaption, referenceName, referenceSource } from './references.js';
import { processBlockLabel, processBoundaryKind, processServiceKind } from './bpmn.js';
import { ruleText } from './task-work.js';
import { textWidth, wrapText } from './route.js';

const FLOW_WIDTH = 168;
const FLOW_HEAD = 58;
const PORT_ROW = 16;
const CAPTION_LINE = 13;
const CAPTION_MAX = 104;
const BOUNDARY_CAPTION_MAX = 92;

const PROCESS_EVENTS = new Set(['bpmn_start', 'bpmn_end', 'bpmn_error_end', 'bpmn_terminate_end', 'bpmn_timer_start', 'bpmn_timer_catch',
  'bpmn_message_start', 'bpmn_message_catch', 'bpmn_message_throw', 'bpmn_signal_throw', 'bpmn_signal_catch', 'bpmn_link_throw', 'bpmn_link_catch']);
const NO_INCOMING = new Set(['bpmn_start', 'bpmn_timer_start', 'bpmn_message_start', 'bpmn_link_catch']);
const NO_OUTGOING = new Set(['bpmn_end', 'bpmn_error_end', 'bpmn_terminate_end', 'bpmn_link_throw']);

export const isGateway = (type) => type.endsWith('_gateway');
export const isProcessEvent = (type) => PROCESS_EVENTS.has(type) || processBoundaryKind(type);
export const isProcessCard = (type) => type.startsWith('bpmn_') && !isGateway(type) && !isProcessEvent(type);
export const acceptsIncoming = (type) => !NO_INCOMING.has(type) && !processBoundaryKind(type);
export const acceptsOutgoing = (type) => !NO_OUTGOING.has(type);

// A port the chosen model cannot serve keeps its type and identity and is only
// dimmed. A model that is not in the catalog leaves every port as it is:
// refusing to wire something there is no record of would be worse than letting
// the run report it.
function markUnsupported(node, ports, accepts) {
  if (node.type !== 'llm' && node.type !== 'vision_llm') return;
  const model = node.config?.model;
  if (!model || !ModelModalities.known(model)) return;
  for (const port of ports) {
    const type = (port.type || '').toLowerCase();
    // `stream`, `full` and `in` are the text channel whatever they are called.
    const modality = type === 'image' || type === 'audio' ? type : 'text';
    if ((accepts ? ModelModalities.accepts(model, modality) : ModelModalities.emits(model, modality)) !== false) continue;
    port.unsupported = true;
    port.unsupportedReason = I18n.t('flows_builder.port_unsupported', { model: referenceName('models', model), modality: getPortName(modality) });
  }
}

const portList = (raw, types) => (Array.isArray(raw)
  ? raw.map((entry, index) => ({ name: typeof entry === 'string' ? entry : entry.name, type: typeof types?.[index] === 'string' ? types[index] : 'any' }))
  : null);
const nonEmpty = (list) => (Array.isArray(list) && list.length > 0 ? list : null);

/**
 * The input and output ports of a block. The adapter's list from the server is
 * the source: it refuses an edge to a port it does not name.
 */
export function portsForNode(node, template) {
  if (node.type.startsWith('bpmn_')) {
    return { inputs: acceptsIncoming(node.type) ? [{ name: 'in', type: 'any' }] : [],
      outputs: acceptsOutgoing(node.type) ? [{ name: 'full', type: 'any' }] : [] };
  }
  let inputs = portList(nonEmpty(template?.inputPorts), template?.inputPortTypes) ?? portList(template?.inputs);
  let outputs = portList(nonEmpty(template?.outputPorts), template?.outputPortTypes) ?? portList(template?.outputs);
  if (template && (!inputs || !outputs)) {
    const { ports } = templateSchema(template);
    inputs ??= portList(ports?.inputs);
    outputs ??= portList(ports?.outputs);
  }
  // `start` has no template of its own; every other block that begins a flow is
  // tagged by the server, so a block without real inputs never gets a phantom one.
  if (!inputs) inputs = ['trigger', 'start'].includes(node.type) || template?.category === 'trigger' ? [] : [{ name: 'in', type: 'any' }];
  if (!outputs) {
    if (node.type === 'condition') outputs = [{ name: 'true', type: 'any' }, { name: 'false', type: 'any' }];
    else if (node.type === 'switch' || node.type === 'router') {
      const cases = nonEmpty(node.config?.cases) ?? ['case_1', 'case_2'];
      // The author named these, so they are shown as typed.
      outputs = [...cases.map((entry, index) => (typeof entry === 'string' ? entry : entry.name || `case_${index + 1}`)).map((name) => ({ name, type: 'any', label: name })),
        { name: 'default', type: 'any' }];
    } else if (['output', 'end', 'activity_result'].includes(node.type)) outputs = [];
    else outputs = [{ name: 'full', type: 'any' }];
  }
  if (node.type === 'data_protection') for (const port of outputs) port.label = protectionPort(port.name);
  if (givesDocument(node)) for (const port of outputs) port.type = 'json';
  markUnsupported(node, inputs, true);
  markUnsupported(node, outputs, false);
  return { inputs, outputs };
}

/** The settings schema of a block's template as an object; empty when it has none. */
export function templateSchema(template) {
  const raw = template?.paramsSchema;
  if (!raw) return {};
  if (typeof raw !== 'string') return raw;
  try { return JSON.parse(raw) ?? {}; } catch { return {}; }
}

/** Labels of the required settings a block still lacks, in schema order. */
export function missingSettings(node, template) {
  if (node.type === 'data_protection') return protectionMissing(node.config);
  const schema = templateSchema(template);
  const required = node.type === 'condition' && schema.properties?.operator ? conditionRequired(node.config, schema) : schema.required ?? [];
  return required.filter((key) => {
    // An expression gives the value when the block runs.
    if (Object.hasOwn(node.config?.input_mapping ?? {}, key)) return false;
    const value = node.config?.[key];
    const unknown = node.type === 'condition' && key === 'operator' && !conditionOperatorKnown(node.config, schema);
    return value === null || value === undefined || value === '' || unknown;
  }).map((key) => (schema.properties?.[key]?.title_key ? I18n.t(schema.properties[key].title_key) : schema.properties?.[key]?.title || key));
}

export const portTone = (type) => `var(--fb-data-${['text', 'image', 'audio', 'video', 'embedding'].includes(type) ? type : 'any'})`;

// What a port is called on the card: one that only says "in" is told by what it takes.
const portName = (port) => port.label ?? getPortName(['in', 'out'].includes(port.name) ? (port.type || 'any').toLowerCase() : port.name);

/** Size of a step in drawing units. A process step carries its own; a block grows with its ports. */
export function cardSize(node, template) {
  if (node.type.startsWith('bpmn_')) return { w: node.width, h: node.height };
  const { inputs, outputs } = portsForNode(node, template);
  const rows = Math.max(inputs.length > 1 ? inputs.length : 0, outputs.length > 1 ? outputs.length : 0);
  return { w: FLOW_WIDTH, h: FLOW_HEAD + (rows ? rows * PORT_ROW + 6 : 0) };
}

/** Height of a port on the side of a block, from the top of the card. */
export function portOffset(ports, name) {
  if (ports.length < 2) return FLOW_HEAD / 2;
  return FLOW_HEAD + Math.max(0, ports.findIndex((port) => port.name === name)) * PORT_ROW + PORT_ROW / 2;
}

/** The name written beside a small step (an event, a gateway); a card carries its name inside. */
export function stepCaption(node, template) {
  if (!node.type.startsWith('bpmn_') || isProcessCard(node.type)) return null;
  const text = node.label || (NO_CAPTION.has(node.type) ? '' : getNodeDisplayTitle(node, template));
  if (!text) return null;
  const lines = wrapText(text, processBoundaryKind(node.type) ? BOUNDARY_CAPTION_MAX : CAPTION_MAX);
  return { id: node.id, lines, w: Math.max(...lines.map((line) => textWidth(line))), h: lines.length * CAPTION_LINE };
}
// An unnamed plain start, end or gateway is read from its shape.
const NO_CAPTION = new Set(['bpmn_start', 'bpmn_end', 'bpmn_exclusive_gateway', 'bpmn_parallel_gateway', 'bpmn_inclusive_gateway', 'bpmn_event_based_gateway']);

const svg = (id) => `<svg aria-hidden="true"><use href="#i-${escapeAttr(id)}"/></svg>`;
const muted = (key) => `<em>${escapeHtml(I18n.t(key))}</em>`;

const flagHtml = ({ text, cls = '', attrs = '' }) => `<span class="fb-flag ${cls}" ${attrs} role="img" title="${escapeAttr(text)}" aria-label="${escapeAttr(text)}">${svg('alert')}</span>`;

const IDENTITY_KEYS = ['tool', 'query_var', 'expression', 'field', 'to'];
// Settings a saved flow carries for a block that does not read them: whether an answer is streamed follows
// from the port it is wired by.
const UNREAD_SETTINGS = { llm: ['stream', 'prompt_id'], output: ['format'], [HL7_MESSAGE]: HL7_UNREAD, [FHIR_RESOURCE]: FHIR_UNREAD, [FILE_BLOCK]: FILE_UNREAD };
// Settings of a loop are kept on the block that opens it, whatever that block is, so its own schema does not name them.
const LOOP_SETTINGS = {
  loop_max_iterations: { type: 'integer', title_key: 'flows_config.harness.loop_max_iterations' },
  loop_final_pass: { type: 'boolean', title_key: 'flows_config.harness.loop_final_pass' },
};
const MOST_SETTINGS = 6;

const isSet = (value) => !(value === null || value === undefined || value === '' || (typeof value === 'object' && !Object.keys(value).length));

// The settings a block has been given, what it works with first: { source, caption, text }.
function blockSettings(node, template) {
  const config = node.config ?? {};
  if (node.type === 'data_protection') return protectionSummary(config).map(([caption, text], index) => ({ source: index === 1, caption, text }));
  const mapped = config.input_mapping ?? {};
  const schema = templateSchema(template);
  const props = { ...LOOP_SETTINGS, ...pinSettings(config, schema.properties ?? {}), ...schema.properties };
  // A rule computed at run time is not known here, so all of it is shown.
  const unread = node.type === 'condition' && schema.properties?.operator && !Object.keys(mapped).length
    ? conditionUnused(config, schema) : node.type === COMBINE ? combineUnread(config) : UNREAD_SETTINGS[node.type] ?? [];
  const found = [...new Set([...Object.keys(config), ...Object.keys(mapped)])]
    .filter((key) => !['input_mapping', 'output_mapping'].includes(key) && !unread.includes(key) && (Object.hasOwn(mapped, key) || isSet(config[key])))
    .map((key) => {
      const source = referenceSource(key, props[key]);
      const text = Object.hasOwn(mapped, key) ? I18n.t('flows_builder.setting_computed')
        : source ? [config[key]].flat().map((value) => referenceName(source, value)).join(', ') : configValueText(config[key], props[key]);
      return { source: !!(source || props[key]?.suggest), caption: source ? referenceCaption(source, props[key]) : settingCaption(key, props[key]), text };
    });
  // A block without a model of its own is complete: the model comes with the run.
  if (node.type === 'llm' && !isSet(config.model) && !Object.hasOwn(mapped, 'model')) {
    found.unshift({ source: true, caption: settingCaption('model', props.model), text: I18n.t(config.knowledge_model ? 'flows_builder.model_from_source' : 'flows_builder.model_from_call') });
  }
  return found.sort((a, b) => b.source - a.source);
}

/** The lists whose names the card of a block shows. */
export function blockSources(node, template) {
  if (node.type === 'data_protection') return protectionSources(node.config);
  const props = templateSchema(template).properties ?? {};
  return Object.keys(node.config ?? {}).filter((key) => isSet(node.config[key])).map((key) => referenceSource(key, props[key])).filter(Boolean);
}

/** The second line of a block: what it uses, or what kind of block it is when its name says something else. */
function blockDetail(node, template, settings) {
  const kind = getNodeName(node.type, template?.label);
  if (getNodeDisplayTitle(node, template) !== kind) return kind;
  const used = settings.find((setting) => setting.source)?.text
    ?? IDENTITY_KEYS.map((key) => node.config?.[key]).find((value) => typeof value === 'string' && value);
  if (used) return used;
  if (node.type === 'data_protection') return settings[0].text;
  const group = nodeGroup(node.type, template?.category);
  return ['trigger', 'output'].includes(group) ? '' : I18n.t(`flows_palette.groups.${group}`);
}

function portHtml(node, port, side, ports) {
  const type = (port.type || 'any').toLowerCase();
  const name = portName(port);
  // The tooltip must say why a port is dim, otherwise it reads as broken.
  const tooltip = `${port.name === 'in' || port.name === 'out' ? '' : `${name} · `}${getPortName(type)}${port.unsupported ? ` - ${port.unsupportedReason}` : ''}`;
  const label = ports.length > 1 ? `<span class="fb-port-label">${escapeHtml(name)}</span>` : '';
  return `<div class="fb-port fb-port-${side}${port.unsupported ? ' fb-port-unsupported' : ''}" data-node-id="${escapeAttr(node.id)}" data-port="${escapeAttr(port.name)}" data-port-type="${escapeAttr(type)}" style="top:${portOffset(ports, port.name)}px;--fb-port:${portTone(type)}" title="${escapeAttr(tooltip)}">${side === 'in' ? '<i></i>' : ''}${label}${side === 'out' ? '<i></i>' : ''}</div>`;
}

/** The second line of a block and what it says when it is pointed at. */
export function blockLine(node, template, busConsumer) {
  const consumer = node.type === 'bus_consume' ? busConsumerText(busConsumer) : null;
  if (consumer) return { text: consumer.text, about: consumer.detail };
  const settings = blockSettings(node, template);
  return { text: blockDetail(node, template, settings), about: settings.slice(0, MOST_SETTINGS).map((setting) => `${setting.caption}: ${setting.text}`).join('\n') };
}

export function blockHtml(node, template, { busConsumer }) {
  const { inputs, outputs } = portsForNode(node, template);
  const missing = missingSettings(node, template);
  const consumer = node.type === 'bus_consume' ? busConsumerText(busConsumer) : null;
  const { text, about } = blockLine(node, template, busConsumer);
  const flag = missing.length ? flagHtml({ text: I18n.t('flows_builder.node_error_tooltip', { fields: missing.join(', ') }), cls: 'is-bad' })
    : consumer && ['refused', 'halted'].includes(consumer.state) ? flagHtml({ text: consumer.detail || consumer.text }) : '';
  return `<span class="fb-node-ico">${svg(nodeIconId(node.type, template?.icon, template?.category))}</span>
    <b class="fb-node-title">${escapeHtml(getNodeDisplayTitle(node, template))}</b>
    <span class="fb-node-sub" ${consumer ? `data-state="${escapeAttr(consumer.state)}"` : ''} title="${escapeAttr(about)}">${escapeHtml(text)}</span>
    ${inputs.map((port) => portHtml(node, port, 'in', inputs)).join('')}${outputs.map((port) => portHtml(node, port, 'out', outputs)).join('')}${flag}`;
}

export const blockTone = (node, template) => nodeTone(nodeGroup(node.type, template?.category));

const KIND_ICON = { flow: 'flow', block: 'chip', tool: 'puzzle', agent: 'bot', unbound: 'question' };

/** The second line of a process step: who does it, or what runs it. */
function stepDetail(node, options) {
  const { config } = node;
  const names = (list, idKey, id, nameKey = 'name') => (list || []).find((entry) => entry[idKey] === id)?.[nameKey];
  switch (node.type) {
    case 'bpmn_user_task':
      if (config.work) return escapeHtml(config.work.who.amount ? I18n.t('human_task.by_amount') : ruleText(config.work.who.rule, options.people, options.fields));
      // falls through: a task of the previous editor names one person
    case 'bpmn_manual_task':
      return config.assigneeUserId
        ? escapeHtml(names(options.assignees, 'userId', config.assigneeUserId, 'displayName') ?? I18n.t('bpmn.step_other_person'))
        : escapeHtml(I18n.t('bpmn.step_starter'));
    case 'bpmn_service_task': {
      const { implementation } = config;
      if (implementation?.Unbound) return muted('bpmn.step_not_chosen');
      if (implementation?.Agent) return escapeHtml(names(options.serviceAgents, 'agentId', implementation.Agent.agentId) ?? I18n.t('bpmn.kind_agent'));
      if (implementation?.AddonTool) return implementation.AddonTool.toolName ? escapeHtml(implementation.AddonTool.toolName) : muted('bpmn.step_not_chosen');
      if (implementation?.Block) return escapeHtml(processBlockLabel({ nodeType: implementation.Block.nodeType,
        label: names(options.serviceBlocks, 'nodeType', implementation.Block.nodeType, 'label') }));
      return config.flowId ? escapeHtml(names(options.serviceFlows, 'flowId', config.flowId) ?? I18n.t('bpmn.kind_flow')) : muted('bpmn.step_not_chosen');
    }
    case 'bpmn_script_task': return config.script ? escapeHtml(I18n.t('bpmn.step_expression')) : muted('bpmn.step_empty');
    case 'bpmn_send_task':
    case 'bpmn_receive_task': {
      const message = names(options.messages, 'messageId', config.messageRef);
      return message ? escapeHtml(message) : muted('bpmn.step_not_chosen');
    }
    case 'bpmn_sub_process': {
      const steps = (config.body?.nodes || []).filter((inner) => !['Start', 'End'].includes(inner.kind)).length;
      return escapeHtml(I18n.t('bpmn.step_inside', { count: steps }));
    }
    case 'bpmn_call_activity':
      return config.localBody?.processId || config.calledDefinitionId ? escapeHtml(I18n.t('bpmn.step_other_process')) : muted('bpmn.step_not_chosen');
    default: return '';
  }
}

const REPEAT_ICON = { loop: 'rotate', sequential: 'list', parallel: 'columns' };
function repeatHtml(repeat) {
  const mode = repeat?.StructuredLoop ? 'loop' : repeat?.MultiInstance?.mode?.toLowerCase();
  if (!mode) return '';
  const text = I18n.t(`bpmn.repeat_${mode === 'loop' ? 'loop' : `mi_${mode}`}`);
  return `<i class="fb-repeat-marker" data-repeat="${mode}" title="${escapeAttr(text)}">${svg(REPEAT_ICON[mode])}</i>`;
}

/**
 * A step of a process. `warnings` are [key, text] pairs; `options` the names the
 * second line is written with (people, flows, agents, blocks, messages).
 */
export function stepHtml(node, template, { warnings, options, caption }) {
  const flag = warnings.length ? flagHtml({ text: warnings.map(([, text]) => text).join(' '), cls: 'fb-process-warn',
    attrs: `data-warning="${escapeAttr(warnings.map(([key]) => key).join(' '))}"` }) : '';
  if (!isProcessCard(node.type)) {
    const text = caption ? `<b class="fb-process-label" aria-hidden="true">${caption.lines.map(escapeHtml).join('<br>')}</b>` : '';
    return `<span class="fb-shape"></span>${svg(template.icon)}${text}${flag}`;
  }
  const kind = node.type === 'bpmn_service_task' ? processServiceKind(node.config) : null;
  const known = kind && (kind !== 'flow' || node.config.flowId);
  const kindText = known ? I18n.t(`bpmn.kind_${kind}`) : getNodeName(node.type);
  return `<b class="fb-node-title">${escapeHtml(getNodeDisplayTitle(node, template))}</b>
    <span class="fb-node-sub">${repeatHtml(node.repeat)}<span>${stepDetail(node, options)}</span></span>
    <span class="fb-node-ico" ${known ? `data-kind="${kind}"` : ''} title="${escapeAttr(kindText)}">${svg(known ? KIND_ICON[kind] : template.icon)}</span>${flag}`;
}
