// ===== File: modules/services-limits.js - the limits in the service edit window =====
//
// How many requests run at once (`max_concurrent`), how long the next one waits
// (`timeout_ms`, shown in seconds) and how many processor cores the service may
// use (`cpu_cores`). The first two apply at once, the cores from the next start
// of the service. A service whose node cannot hold it to a number of cores has
// no such field. The rules here are pure; the window only draws the answer.

import { I18n } from '/js/i18n.js';
import { serverText } from '/js/protocol/server-words.js';

const tk = (key, vars) => I18n.t(`services_edit.${key}`, vars);
const escapeHtml = (s) => String(s ?? '').replace(/&/g, '&amp;').replace(/</g, '&lt;').replace(/>/g, '&gt;').replace(/"/g, '&quot;').replace(/'/g, '&#39;');
const number = (n) => new Intl.NumberFormat(I18n.getLanguage()).format(n);
const positive = (value) => (Number.isInteger(Number(value)) && Number(value) > 0 ? Number(value) : null);

// What the server uses when nothing is set.
const DEFAULT_WAIT_S = 30;

/** Every limit by the name the server gives it; `unit` is how much of its number one on the screen is. */
const LIMITS = {
  max_concurrent: { key: 'maxConcurrent', text: 'requests', unit: 1, min: 1, max: () => 1024 },
  timeout_ms: { key: 'timeoutMs', text: 'wait', unit: 1000, min: 0.1, max: () => 86_400 },
  cpu_cores: { key: 'cpuCores', text: 'cores', unit: 1, min: 1, max: (limits) => limits.coresMax },
};

/** The limits a service has now, from its list row; `null` for "not set". */
export function limitsOf(svc) {
  const now = Object.fromEntries(Object.values(LIMITS).map(({ key }) => [key, positive(svc?.[key])]));
  // Only an explicit `false`, a node from before the feature, says that the two cannot be changed.
  return { ...now, coresMax: positive(svc?.cpuCoresMax), editable: svc?.limitsEditable !== false };
}

/** The limits after a save that sent `delta`; 0 cleared one. */
export const limitsAfterSave = (limits, delta) => Object.fromEntries(
  Object.values(LIMITS).map(({ key }) => [key, key in delta ? positive(delta[key]) : limits[key]]),
);

const shown = (limits, { key, unit }) => (limits[key] == null ? '' : String(limits[key] / unit));

export function renderLimits(limits) {
  const field = (name, extra = '') => {
    const limit = LIMITS[name];
    const id = `svc-limit-${limit.text}`;
    return `
      <div class="form-row">
        <label for="${id}">${escapeHtml(tk(`limits_${limit.text}`))}</label>
        <input class="tf-input" id="${id}" type="number" inputmode="decimal" step="any" data-limit="${name}" value="${shown(limits, limit)}" ${extra} aria-describedby="${id}-hint ${id}-error">
        <div class="limit-hint" id="${id}-hint">${escapeHtml(tk(`limits_${limit.text}_hint`, { count: limits.coresMax }))}</div>
        <div class="limit-error" id="${id}-error" data-limit-error="${name}" role="alert" hidden></div>
      </div>`;
  };
  const unlimited = `placeholder="${escapeHtml(tk('limits_none'))}"`;
  const queue = limits.editable ? '' : 'disabled';
  return `
    <div class="body-section">
      <div class="body-section-title">${escapeHtml(tk('limits_title'))}</div>
      <div class="adv-row-2 limits-grid">
        ${field('max_concurrent', `${unlimited} ${queue}`)}
        ${field('timeout_ms', `placeholder="${DEFAULT_WAIT_S}" ${queue}`)}
        ${limits.coresMax ? field('cpu_cores', unlimited) : ''}
      </div>
      ${limits.editable ? '' : `<div class="limit-hint" role="note" data-limits-old-node>${escapeHtml(tk('limits_old_node'))}</div>`}
    </div>`;
}

function problem(name, limits) {
  const { text, min, max } = LIMITS[name];
  return tk(`limits_error_${text}`, { min: number(min), max: number(max(limits)) });
}

/**
 * What the fields ask for: `delta` holds only the limits that changed, 0 for one that was
 * emptied, and `problems` a message for every field that breaks its range. The server enforces
 * the same ranges. An emptied wait is a problem, because a service always has one.
 */
export function readLimits(root, limits) {
  const delta = {};
  const problems = {};
  for (const input of root.querySelectorAll('[data-limit]')) {
    const name = input.dataset.limit;
    const { key, unit, min, max } = LIMITS[name];
    const text = input.value.trim();
    const unreadable = Boolean(input.validity?.badInput);
    if (input.disabled || (text === shown(limits, LIMITS[name]) && !unreadable)) continue;
    const value = Math.round(Number(text) * unit);
    // 2.3 s is 2300 ms although the product is not exactly that; half a request is no request.
    const inRange = Number(text) >= min && Number(text) <= max(limits) && Math.abs(Number(text) * unit - value) < 1e-6;
    if (text === '' && !unreadable && name !== 'timeout_ms') delta[key] = 0;
    else if (text !== '' && inRange) delta[key] = value;
    else problems[name] = problem(name, limits);
  }
  return { delta, problems };
}

/** Shows `problems` at their fields and clears the others; returns the first field with one. */
export function showLimitProblems(root, problems) {
  let first = null;
  for (const input of root.querySelectorAll('[data-limit]')) {
    const message = problems[input.dataset.limit] ?? '';
    const box = root.querySelector(`[data-limit-error="${input.dataset.limit}"]`);
    box.textContent = message;
    box.hidden = !message;
    input.classList.toggle('tf-input-error', Boolean(message));
    if (message) input.setAttribute('aria-invalid', 'true'); else input.removeAttribute('aria-invalid');
    if (message && !first) first = input;
  }
  return first;
}

/**
 * The refusal of a limit in the reader's words, `null` for any other. The server's English text
 * is only used to find the field it is about; a node that is too old names none.
 */
export function limitRefusal(err, limits) {
  const code = typeof err?.code === 'string' ? err.code.toLowerCase() : err?.code;
  if (code !== 10 && code !== 'bad_request' && code !== 'badrequest') return null;
  const text = serverText(err);
  if (/too old/i.test(text)) return { field: null, message: tk('limits_old_node') };
  const field = Object.keys(LIMITS).find((name) => text.includes(name));
  return field ? { field, message: problem(field, limits) } : null;
}
