// =============================================================================
// File: modules/flows-builder/agent-tool.js
// Purpose: The "agent tool" part of the flow settings window: a flow's
//          declaration as an agent tool (flow_json `agent_tool`,
//          FlowDefinition.agent_tool). A declared flow appears in the agent
//          editor's tool list as `flow.<name>`.
// =============================================================================

import { I18n } from '/js/i18n.js';
import { buildField } from '/js/lib/actions/fields.js';
import '/js/components/tf-toggle.js';

// The same rule the server applies (agents::flow_tools::validate): the name is
// typed into allowlists and written by models.
const NAME_RE = /^[a-z0-9_-]{1,48}$/;
const TARGETS = ['none', 'knowledge'];

const T = (key, params) => I18n.t(`flow_agent_tool.${key}`, params);

/**
 * A declaration read from the form: `{ value }` (`null` = the flow is not a
 * tool), or `{ problem: 'name' | 'description' }` when it cannot be saved.
 */
export function readDeclaration({ enabled, name, description, target }) {
  if (!enabled) return { value: null };
  const cleanName = (name ?? '').trim();
  if (!NAME_RE.test(cleanName)) return { problem: 'name' };
  const cleanDescription = (description ?? '').trim();
  if (cleanDescription === '') return { problem: 'description' };
  return {
    value: {
      name: cleanName,
      description: cleanDescription,
      target: TARGETS.includes(target) ? target : 'none',
    },
  };
}

/** Whether two declarations (or their absence) say the same. */
export function sameDeclaration(a, b) {
  if (!a || !b) return !a && !b;
  return a.name === b.name && a.description === b.description && (a.target ?? 'none') === (b.target ?? 'none');
}

/** The stored flow JSON with `declaration` in place of the one it carries. */
export function withDeclaration(flowJson, declaration) {
  const graph = JSON.parse(flowJson || '{"nodes":[],"edges":[]}');
  if (declaration) graph.agent_tool = declaration;
  else delete graph.agent_tool;
  return JSON.stringify(graph);
}

/** The declaration a stored flow JSON carries, or `null`. */
export function declarationOf(flowJson) {
  try {
    const tool = JSON.parse(flowJson || '{}').agent_tool;
    return tool && typeof tool === 'object' ? tool : null;
  } catch {
    return null;
  }
}

/** True when the server refused the tool name because another flow holds it. */
export const isToolNameClash = (err) => /agent tool name .* already used/i.test(String(err?.message ?? ''));

/**
 * The fields of the declaration for the settings window. `el` is appended to
 * the window; `validate()` marks the faulty field; `read()` is the declaration
 * or `null`; `markNameTaken()` shows the server's refusal on the name.
 */
export function buildAgentToolSection(current) {
  const toggle = document.createElement('tf-toggle');
  toggle.setAttribute('label', T('enabled'));
  if (current) toggle.setAttribute('checked', '');
  const toggleField = document.createElement('div');
  toggleField.className = 'tf-act__field tf-act__field--wide';
  toggleField.append(toggle);

  const name = buildField({
    key: 'agent_tool_name', kind: 'text', label: T('name'), hint: T('name_hint'),
    value: current?.name ?? '', maxLength: 48,
  });
  const target = buildField({
    key: 'agent_tool_target', kind: 'select', label: T('target'), required: true,
    value: TARGETS.includes(current?.target) ? current.target : 'none',
    options: TARGETS.map((value) => ({ value, label: T(`target_${value}`) })),
  });
  const description = buildField({
    key: 'agent_tool_description', kind: 'area', label: T('description'), hint: T('description_hint'),
    value: current?.description ?? '',
  });

  const enabled = () => toggle.hasAttribute('checked');
  const controls = [name, target, description].map((field) => field.el.querySelector('tf-input, tf-select, tf-textarea'));
  const refresh = () => controls.forEach((control) => control.toggleAttribute('disabled', !enabled()));
  refresh();
  toggle.addEventListener('change', () => {
    name.markError('');
    description.markError('');
    refresh();
  });

  const el = document.createElement('div');
  el.className = 'tf-act__content';
  el.dataset.section = 'agent-tool';
  el.append(toggleField, name.el, target.el, description.el);

  const draft = () => readDeclaration({
    enabled: enabled(), name: name.read(), description: description.read(), target: target.read(),
  });
  return {
    el,
    read: () => draft().value ?? null,
    validate() {
      const { problem } = draft();
      if (!problem) return true;
      const field = problem === 'name' ? name : description;
      field.markError(T(`err_${problem}`));
      field.focus();
      return false;
    },
    markNameTaken() {
      name.markError(T('err_taken'));
      name.focus();
    },
  };
}
