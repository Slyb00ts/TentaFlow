// =============================================================================
// File: modules/flows-builder/prompt-pin.js
// Description: What a block adds to a chosen prompt: which version it works
//              with and what goes into the fields of the text. A newly chosen
//              prompt is fixed at its current version, so a change somebody
//              else saves does not reach a flow that already works; following
//              the newest one is a choice of its own. The keys are those of
//              src/prompts/usage.rs and node_adapters/library_prompt.rs.
// Example:
//   html += promptPinHtml('library_prompt_id');
//   drawPromptPin(host, node, { change, readOnly });
// =============================================================================

import { I18n } from '/js/i18n.js';
import { escapeAttr, escapeHtml } from '/js/utils.js';
import { ApiBinary } from '/js/protocol/api-binary-shim.js';
import { fieldNames } from '/js/lib/prompt-fields.js';
import { T as prompts, optionsHtml, versionName, versionOptions } from '../prompts/common.js';
import { loadedOptions, referenceSource } from './references.js';
import '/js/components/tf-disclosure.js';
import '/js/components/tf-input.js';
import '/js/components/tf-select.js';

const LATEST = 'latest';
const T = (key, params) => I18n.t(`flows_config.prompt.${key}`, params);

const versionKey = (key) => `${key.replace(/_id$/, '')}_version`;

export const promptPinHtml = (key) => `<div data-prompt-pin="${escapeAttr(key)}"></div>`;

/** The change of a block whose field `key` now names the prompt `id`. */
export function promptPatch(key, id) {
  const chosen = loadedOptions('prompts')?.options?.find((option) => option.value === id);
  return { [key]: id, [versionKey(key)]: chosen?.version };
}

/** The settings this file stores beside a prompt, worded for the preview of the block: `props` of its schema. */
export function pinSettings(config, props) {
  const settings = { prompt_values: { title_key: 'flows_config.prompt.values' } };
  for (const key of Object.keys(config).filter((name) => referenceSource(name, props[name]) === 'prompts')) {
    settings[versionKey(key)] = {
      title_key: 'flows_config.prompt.version',
      enum: [{ value: LATEST, label_key: 'flows_config.prompt.newest_always' }, { value: config[versionKey(key)], label_key: 'flows_config.prompt.fixed' }],
    };
  }
  return settings;
}

/** Draws the version and the fields of the prompt that `node` names under the key of `host`. */
export async function drawPromptPin(host, node, { change, readOnly }) {
  const key = host.dataset.promptPin;
  const id = node.config?.[key];
  host.replaceChildren();
  if (!id) return;
  const pinned = node.config[versionKey(key)] || LATEST;
  let answer;
  let content;
  try {
    answer = await ApiBinary.one('promptsGetRequest', { id });
    const other = pinned !== LATEST && pinned !== answer.prompt.versionId;
    const known = !other || answer.versions.some((version) => version.id === pinned);
    if (other && known) ({ content } = await ApiBinary.one('promptsVersionRequest', { id, versionId: pinned }));
    else content = known ? answer.content : '';
  } catch {
    // The picker above already says that the prompt cannot be read.
    return;
  }
  // Another block, or another prompt in this one, may be open by now.
  if (!host.isConnected || node.config?.[key] !== id || (node.config[versionKey(key)] || LATEST) !== pinned) return;

  const { versions } = answer;
  const chosen = versions.find((version) => version.id === pinned);
  const options = [
    { value: LATEST, label: T('newest_always') },
    ...(chosen || pinned === LATEST ? [] : [{ value: pinned, label: prompts('place_unknown_version') }]),
    ...versionOptions(versions, false),
  ];
  let note = '';
  if (pinned === LATEST) note = T('newest_note');
  else if (chosen && chosen !== versions[0]) note = T('older_note', { version: versionName(versions[0]) });
  const off = readOnly ? ' disabled' : '';
  // Only a model block fills the fields in; the others have values of their own for them.
  const names = key === 'library_prompt_id' ? fieldNames(content) : [];
  const values = node.config.prompt_values ?? {};
  host.innerHTML = `
    <div class="fb-field">
      <tf-select data-pin="version" label="${escapeAttr(T('version'))}"${note ? ` hint="${escapeAttr(note)}"` : ''} value="${escapeAttr(pinned)}"${off}>${optionsHtml(options, pinned)}</tf-select>
    </div>
    ${names.length ? `<div class="fb-field">
      <label class="fb-label">${escapeHtml(T('values'))}</label>
      <div class="fb-field-hint">${escapeHtml(T('values_hint'))}</div>
      ${names.map((name) => `<tf-input data-pin-value="${escapeAttr(name)}" label="${escapeAttr(name)}" value="${escapeAttr(values[name] ?? '')}"${off}></tf-input>`).join('')}
    </div>` : ''}
    ${content ? `<tf-disclosure label="${escapeAttr(T('text'))}"><div class="fb-field"><div class="fb-config-preview">${escapeHtml(content)}</div></div></tf-disclosure>` : ''}`;
  host.querySelector('[data-pin="version"]').addEventListener('change', (event) => {
    change({ [versionKey(key)]: event.detail.value });
    drawPromptPin(host, node, { change, readOnly });
  });
  host.querySelectorAll('[data-pin-value]').forEach((input) => input.addEventListener('change', () => {
    // Values of fields the text no longer has go with this edit.
    const typed = [...host.querySelectorAll('[data-pin-value]')].map((field) => [field.dataset.pinValue, field.value]);
    change({ prompt_values: Object.fromEntries(typed.filter(([, value]) => value)) });
  }));
}
