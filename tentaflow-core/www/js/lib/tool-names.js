// ============ File: tool-names.js - What people call an agent's tool, and the key behind that name. ============

import { I18n } from '/js/i18n.js';
import { escapeAttr, escapeHtml } from '/js/utils.js';

// An installed instance is named after its package with a suffix that is only a
// hash (`deep-research-043b6b64.search_web`).
const readableKey = (key) => String(key ?? '').replace(/-[0-9a-f]{8}(?=\.)/, '');

// The catalogue describes a core tool to the model, in English; its name for
// people is a translation. Empty when there is none.
export function coreToolName(key) {
  if (!key?.startsWith('core.')) return '';
  const path = `agents.core_tool.${key.slice('core.'.length)}`;
  const name = I18n.t(path);
  return name === path ? '' : name;
}

/**
 * A tool as a screen shows it: its name and, when that is not the key itself,
 * the key. A caller that holds the addon catalogue passes the name found there.
 */
export function describeTool(toolKey, known = coreToolName(toolKey)) {
  const key = readableKey(toolKey);
  return known ? { name: known, key } : { name: key, key: '' };
}

/**
 * A name in front, its key one hover, tap or focus away (the caller imports
 * tf-tooltip). In a log pass `tabindex` -1: a tap still opens the key, and the
 * keyboard does not have to pass every call on the way to what follows.
 */
export function keyedNameHtml(name, key, shown = escapeHtml(name), tabindex = 0) {
  return `<tf-tooltip side="bottom" fixed text="${escapeAttr(key)}"><span class="tf-keyed-name" role="note" tabindex="${tabindex}" aria-label="${escapeAttr(`${name} (${key})`)}">${shown}</span></tf-tooltip>`;
}
