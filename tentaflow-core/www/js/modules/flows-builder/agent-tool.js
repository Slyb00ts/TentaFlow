// =============================================================================
// File: modules/flows-builder/agent-tool.js
// Purpose: Editor of a flow's declaration as an agent tool (flow_json
//          `agent_tool`, FlowDefinition.agent_tool). A declared flow appears in
//          the agent editor's tool list as `flow.<name>`.
// =============================================================================

import { escapeAttr, escapeHtml } from '/js/utils.js';
import { I18n } from '/js/i18n.js';
import '/js/components/tf-window.js';
import '/js/components/tf-toggle.js';
import '/js/components/tf-input.js';
import '/js/components/tf-textarea.js';
import '/js/components/tf-select.js';
import '/js/components/tf-button.js';

// The same rule the server applies (agents::flow_tools::validate): the name is
// typed into allowlists and written by models.
const NAME_RE = /^[a-z0-9_-]{1,48}$/;
const TARGETS = ['none', 'project'];

const T = (key, params) => I18n.t(`flow_agent_tool.${key}`, params);

/** A declaration read from the form: `{ value }`, or `{ error }` when it cannot be saved. */
export function readDeclaration({ enabled, name, description, target }) {
  if (!enabled) return { value: null };
  const cleanName = (name ?? '').trim();
  if (!NAME_RE.test(cleanName)) return { error: T('err_name') };
  const cleanDescription = (description ?? '').trim();
  if (cleanDescription === '') return { error: T('err_description') };
  return {
    value: {
      name: cleanName,
      description: cleanDescription,
      target: TARGETS.includes(target) ? target : 'none',
    },
  };
}

/**
 * Opens the editor. `current` is the stored declaration or null. Resolves with
 * the new declaration, with `null` when the flow stops being a tool, or with
 * `undefined` when the author cancels.
 */
export function openAgentToolEditor(current) {
  const draft = {
    enabled: Boolean(current),
    name: current?.name ?? '',
    description: current?.description ?? '',
    target: TARGETS.includes(current?.target) ? current.target : 'none',
  };
  return new Promise((resolve) => {
    let settled = false;
    const win = document.createElement('tf-window');
    win.setAttribute('title', T('title'));
    win.setAttribute('buttons', 'close');
    win.setAttribute('width', '560');
    win.setAttribute('initial-x', 'center');
    win.setAttribute('initial-y', 'center');

    const body = document.createElement('div');
    body.slot = 'body';
    body.className = 'fb-agent-tool';
    body.innerHTML = `
      <p class="fb-agent-tool__hint">${escapeHtml(T('hint'))}</p>
      <label class="fb-agent-tool__switch">
        <tf-toggle data-field="enabled" ${draft.enabled ? 'checked' : ''}></tf-toggle>
        <span>${escapeHtml(T('enabled'))}</span>
      </label>
      <tf-input data-field="name" label="${escapeAttr(T('name'))}" hint="${escapeAttr(T('name_hint'))}"
        value="${escapeAttr(draft.name)}"></tf-input>
      <tf-textarea data-field="description" rows="4" label="${escapeAttr(T('description'))}"
        hint="${escapeAttr(T('description_hint'))}" value="${escapeAttr(draft.description)}"></tf-textarea>
      <tf-select data-field="target" label="${escapeAttr(T('target'))}" value="${escapeAttr(draft.target)}">
        ${TARGETS.map((target) => `<option value="${target}" ${target === draft.target ? 'selected' : ''}>${escapeHtml(T(`target_${target}`))}</option>`).join('')}
      </tf-select>
      <div class="fb-agent-tool__error" role="alert" data-error></div>`;

    const footer = document.createElement('div');
    footer.slot = 'footer';
    footer.className = 'tf-toolbar';
    footer.innerHTML = `
      <span class="tf-toolbar-spacer"></span>
      <tf-button variant="ghost" data-action="cancel">${escapeHtml(T('cancel'))}</tf-button>
      <tf-button variant="primary" data-action="save">${escapeHtml(T('save'))}</tf-button>`;

    win.appendChild(body);
    win.appendChild(footer);
    const backdrop = document.createElement('div');
    backdrop.className = 'tf-window-backdrop';
    document.body.appendChild(backdrop);
    document.body.appendChild(win);

    const field = (name) => body.querySelector(`[data-field="${name}"]`);
    const syncEnabled = () => {
      for (const name of ['name', 'description', 'target']) {
        field(name).toggleAttribute('disabled', !draft.enabled);
      }
    };
    syncEnabled();
    field('enabled').addEventListener('change', (event) => {
      draft.enabled = event.detail?.checked ?? field('enabled').hasAttribute('checked');
      syncEnabled();
    });

    const cleanup = (result) => {
      if (settled) return;
      settled = true;
      win.remove();
      backdrop.remove();
      resolve(result);
    };
    footer.addEventListener('click', (event) => {
      if (event.target.closest('[data-action="cancel"]')) {
        cleanup(undefined);
        return;
      }
      if (!event.target.closest('[data-action="save"]')) return;
      const read = readDeclaration({
        enabled: draft.enabled,
        name: field('name').value,
        description: field('description').value,
        target: field('target').value,
      });
      if (read.error) {
        body.querySelector('[data-error]').textContent = read.error;
        return;
      }
      cleanup(read.value);
    });
    win.addEventListener('action', (event) => {
      if (event.detail?.action === 'close') cleanup(undefined);
    });
    backdrop.addEventListener('click', () => cleanup(undefined));
  });
}
