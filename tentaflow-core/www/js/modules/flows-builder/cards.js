// ===== File: flows-builder/cards.js - what a step of a diagram looks like: its size, its ports, its markup =====
//
// Sizes are functions of the data, never measured: the arrows are routed before
// anything is drawn, and a measured height would make them wait for a layout.

import { escapeAttr, escapeHtml } from '/js/utils.js';
import { I18n } from '/js/i18n.js';
import { getNodeDisplayTitle, getNodeName } from '/js/modules/flows-builder/node-i18n.js';
import { nodeGroup, nodeIconId, nodeTone } from '/js/modules/flows-builder/node-visuals.js';
import { ModelModalities } from '/js/modules/flows-builder/model-modalities.js';
import { busConsumerText } from '/js/modules/flows-builder/bus-consumer.js';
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
    port.unsupportedReason = I18n.t('flows_builder.port_unsupported', { model, modality });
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
      outputs = [...cases.map((entry, index) => ({ name: typeof entry === 'string' ? entry : entry.name || `case_${index + 1}`, type: 'any' })),
        { name: 'default', type: 'any' }];
    } else if (['output', 'end', 'activity_result'].includes(node.type)) outputs = [];
    else outputs = [{ name: 'full', type: 'any' }];
  }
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
  const schema = templateSchema(template);
  return (schema.required || []).filter((key) => {
    const value = node.config?.[key];
    return value === null || value === undefined || value === '';
  }).map((key) => schema.properties?.[key]?.title || key);
}

export const portTone = (type) => `var(--fb-data-${['text', 'image', 'audio', 'video', 'embedding'].includes(type) ? type : 'any'})`;

/** What a port is called on the card; a name only the backend knows is shown as it is. */
export function portName(port) {
  const own = I18n.t(`flows_builder.port_names.${port.name}`);
  if (own !== `flows_builder.port_names.${port.name}`) return own;
  if (port.name !== 'in' && port.name !== 'out') return port.name;
  return dataTypeName(port.type);
}

export function dataTypeName(type) {
  const key = `flows_builder.data_types.${(type || 'any').toLowerCase()}`;
  const text = I18n.t(key);
  return text === key ? type : text;
}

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

const IDENTITY_KEYS = ['model', 'agent_name', 'agent_id', 'tool', 'query_var', 'expression', 'field'];
const LOOKS_LIKE_ID = /^[0-9a-f]{8}-[0-9a-f-]{27}$/iu;

/** The second line of a block: what it uses, or what kind of block it is when its name says something else. */
function blockDetail(node, template) {
  const kind = getNodeName(node.type, template?.label);
  if (getNodeDisplayTitle(node, template) !== kind) return kind;
  const used = IDENTITY_KEYS.map((key) => node.config?.[key]).find((value) => typeof value === 'string' && value && !LOOKS_LIKE_ID.test(value));
  if (used) return used;
  const group = nodeGroup(node.type, template?.category);
  return ['trigger', 'output'].includes(group) ? '' : I18n.t(`flows_palette.groups.${group}`);
}

function portHtml(node, port, side, ports) {
  const type = (port.type || 'any').toLowerCase();
  const name = portName(port);
  // The tooltip must say why a port is dim, otherwise it reads as broken.
  const tooltip = `${port.name === 'in' || port.name === 'out' ? '' : `${name} · `}${dataTypeName(type)}${port.unsupported ? ` - ${port.unsupportedReason}` : ''}`;
  const label = ports.length > 1 ? `<span class="fb-port-label">${escapeHtml(name)}</span>` : '';
  return `<div class="fb-port fb-port-${side}${port.unsupported ? ' fb-port-unsupported' : ''}" data-node-id="${escapeAttr(node.id)}" data-port="${escapeAttr(port.name)}" data-port-type="${escapeAttr(type)}" style="top:${portOffset(ports, port.name)}px;--fb-port:${portTone(type)}" title="${escapeAttr(tooltip)}">${side === 'in' ? '<i></i>' : ''}${label}${side === 'out' ? '<i></i>' : ''}</div>`;
}

export function blockHtml(node, template, { busConsumer }) {
  const { inputs, outputs } = portsForNode(node, template);
  const missing = missingSettings(node, template);
  const consumer = node.type === 'bus_consume' ? busConsumerText(busConsumer) : null;
  const flag = missing.length ? flagHtml({ text: I18n.t('flows_builder.node_error_tooltip', { fields: missing.join(', ') }), cls: 'is-bad' })
    : consumer && ['refused', 'halted'].includes(consumer.state) ? flagHtml({ text: consumer.detail || consumer.text }) : '';
  return `<span class="fb-node-ico">${svg(nodeIconId(node.type, template?.icon, template?.category))}</span>
    <b class="fb-node-title">${escapeHtml(getNodeDisplayTitle(node, template))}</b>
    <span class="fb-node-sub" ${consumer ? `data-state="${escapeAttr(consumer.state)}" title="${escapeAttr(consumer.detail)}"` : ''}>${escapeHtml(consumer ? consumer.text : blockDetail(node, template))}</span>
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
