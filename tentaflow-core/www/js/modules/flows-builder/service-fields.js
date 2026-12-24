// ===== File: flows-builder/service-fields.js - one value of a call to a service: a field of the message or a fixed text =====
//
// The block keeps an expression for every value it sends. The author does not
// write it: a list offers the fields the message has at this place of the flow,
// another field can be named, and a fixed text is typed without quotes. An
// expression that is none of these, written by hand or by an import, is shown as
// it is and stays until something else is chosen.

import { I18n } from '/js/i18n.js';
import { celPath } from './message-fields.js';
import '/js/components/tf-input.js';
import '/js/components/tf-select.js';

const t = (key, vars) => I18n.t(`service_call.fill.${key}`, vars);

/** Under this name an expression reads the address the service sends its result to. */
const RESULT_ADDRESS = 'callback_url';
const NUMBERS = new Set(['integer', 'number']);
const WHOLE_NUMBER = /^-?(0|[1-9]\d{0,17})$/;
const NUMBER = /^-?(0|[1-9]\d{0,14})\.\d{1,15}$/;
/** A description of this length still reads as the name of a field. */
const NAME_LENGTH = 60;

/** The expression of a fixed text. A number or yes/no is written as one when the service expects it. */
export function fixedValue(text, kind) {
  if (kind === 'boolean' && (text === 'true' || text === 'false')) return text;
  if (NUMBERS.has(kind) && (WHOLE_NUMBER.test(text) || NUMBER.test(text))) return text;
  return `'${text.replace(/[\\']/g, '\\$&').replace(/\n/g, '\\n').replace(/\r/g, '\\r')}'`;
}

/** The text an expression stands for, or null when it is more than a fixed text. */
function fixedText(expression, kind) {
  const quoted = /^'((?:[^'\\\r\n]|\\['\\nr])*)'$|^"((?:[^"\\\r\n]|\\["\\nr])*)"$/.exec(expression);
  if (quoted) return (quoted[1] ?? quoted[2]).replace(/\\(.)/g, (_, c) => ({ n: '\n', r: '\r' }[c] ?? c));
  return fixedValue(expression, kind) === expression ? expression : null;
}

/** What a message always has, also where nobody knows its fields. */
const WHOLE = { path: ['payload'], note: 'whole' };

const namedField = (name) => celPath(['payload', ...name.split('.')]);

/** The dotted name of a message field the expression reads, or null. */
function fieldName(expression) {
  if (!expression.startsWith('payload')) return null;
  const parts = [...expression.slice('payload'.length).matchAll(/\.([A-Za-z_]\w*)|\[(\d+)\]|\['((?:[^'\\]|\\['\\])+)'\]/g)];
  const name = parts.map(([, plain, index, quoted]) => plain ?? index ?? quoted.replace(/\\(.)/g, '$1')).join('.');
  return name && namedField(name) === expression ? name : null;
}

const STEP = String.raw`\.[A-Za-z_]\w*|\['(?:[^'\\]|\\['\\])+'\]`;
const FIELD = new RegExp(`^([a-z]+)((?:${STEP})+)$`);

/** The expression of a field a message may go without: nothing then. Null when `field` is no named field. */
function orNothing(field) {
  let [, from, steps] = FIELD.exec(field) ?? [];
  if (!steps) return null;
  const asked = steps.match(new RegExp(STEP, 'g')).map((step) => {
    const ask = step.startsWith('.') ? `has(${from}${step})` : `${step.slice(1, -1)} in ${from}`;
    from += step;
    return ask;
  });
  return `${asked.join(' && ')} ? ${field} : null`;
}

/**
 * How the value was chosen: `{ way, text }`, `way` being `''`, `path`, `address`, `text`, `field` or `formula`.
 * `skip` is true when the value is left out of a message without the field.
 */
export function readValue(expression, { kind = '', fields = [], later = false } = {}) {
  const value = String(expression ?? '').trim();
  if (!value) return { way: '', text: '' };
  const optional = / \? (.+) : null$/.exec(value)?.[1];
  if (optional && orNothing(optional) === value) return { ...readValue(optional, { kind, fields, later }), skip: true };
  if (fields.some(({ path }) => celPath(path) === value)) return { way: 'path', text: value };
  if (later && value === RESULT_ADDRESS) return { way: 'address', text: value };
  const fixed = fixedText(value, kind);
  if (fixed !== null) return { way: 'text', text: fixed };
  const name = fieldName(value);
  return name === null ? { way: 'formula', text: value } : { way: 'field', text: name };
}

/** A field as the author knows it: its name, and what it is when it is not a field of the message itself. */
function messageFieldLabel({ path, note }) {
  const named = path[0] === 'payload' || note === 'header' || note === 'variable';
  return [named && path.slice(path[0] === 'meta' ? 2 : 1).join('.'), note && I18n.t(`flows_config.message_fields.note_${note}`)].filter(Boolean).join(', ');
}

/** The name and the explanation of a field a description names. */
export function fieldWords({ name, kind, description = '', choices = [] }) {
  const told = description.trim();
  const short = told && told.length <= NAME_LENGTH && !told.includes('\n');
  const known = kind && I18n.t(`service_call.kind.${kind}`);
  const kindName = known === `service_call.kind.${kind}` ? kind : known;
  return {
    label: short ? told : name,
    hint: [short && name, !choices.length && kindName, !short && told].filter(Boolean).join(' · '),
  };
}

/**
 * Puts the choice of one value into `el`. `field` has `label`, `hint`, `kind`,
 * `choices` and `optional`: a call may go without it. `messageFields()` lists
 * what the message has here; `later` says that the service may send its result
 * to a one-time address. `change(expression, skip)` stores the value, an empty
 * one when nothing is chosen; `skip` leaves it out of a message without the
 * field. The returned function offers the fields anew after the message changed.
 */
export function mountValue(el, { field, value, messageFields, later = false, readOnly = false, change }) {
  const { kind = '', choices = [] } = field;
  el.classList.add('fb-service-value');
  const select = document.createElement('tf-select');
  select.setAttribute('wrap-selected', '');
  select.setAttribute('label', field.label);
  const slot = document.createElement('div');
  slot.dataset.role = 'value-text';
  const hint = document.createElement('div');
  hint.className = 'fb-field-hint';
  hint.textContent = field.hint ?? '';
  hint.hidden = !field.hint;
  const skip = document.createElement('div');
  skip.className = 'fb-field-row';
  skip.dataset.role = 'value-skip';
  el.replaceChildren(select, slot, hint, skip);

  const listed = () => {
    const fields = messageFields();
    return fields.length ? fields : [WHOLE];
  };
  let now = readValue(value, { kind, fields: listed(), later });
  // What the call needs has no switch, so its expression is shown as it is.
  if (now.skip && !field.optional) now = { way: 'formula', text: value };

  const offer = () => {
    const known = listed();
    // The message lost the field since it was chosen here, or got the one that was named.
    if (now.way === 'path') now = { ...now, ...readValue(now.text, { kind, fields: known, later }) };
    else if (now.way === 'field' && now.text) now = { ...now, ...readValue(namedField(now.text), { kind, fields: known, later }) };
    const list = [
      { value: '', label: I18n.t('flows_config.select_placeholder') },
      ...known.map((shown) => ({ value: `path:${celPath(shown.path)}`, label: messageFieldLabel(shown) })),
      ...(later ? [{ value: 'address', label: t('address') }] : []),
      { value: 'text', label: t(choices.length || kind === 'boolean' ? 'choice' : 'text') },
      { value: 'field', label: t('field') },
      ...(now.way === 'formula' ? [{ value: 'formula', label: t('formula') }] : []),
    ];
    select.setOptions(list, now.way === 'path' ? `path:${now.text}` : now.way);
  };

  const chosen = () => {
    const { way, text } = now;
    if (way === 'text') return text === '' ? '' : fixedValue(text, kind);
    if (way === 'field') return text === '' ? '' : namedField(text);
    return way === 'address' ? RESULT_ADDRESS : text;
  };

  /** The value without the field, or null where that cannot be chosen. */
  const spared = () => (field.optional && ['path', 'field'].includes(now.way) ? orNothing(chosen()) : null);

  const store = () => {
    const optional = now.skip ? spared() : null;
    change(optional ?? chosen(), optional !== null);
  };

  const drawSkip = () => {
    skip.replaceChildren();
    skip.hidden = spared() === null;
    if (skip.hidden) return;
    const label = document.createElement('label');
    label.className = 'fb-label';
    label.textContent = t('skip');
    const toggle = document.createElement('tf-toggle');
    toggle.setAttribute('aria-label', `${field.label}: ${t('skip')}`);
    toggle.toggleAttribute('checked', !!now.skip);
    if (readOnly) toggle.setAttribute('disabled', '');
    toggle.addEventListener('change', (event) => {
      event.stopPropagation();
      now = { ...now, skip: event.detail?.checked ?? toggle.checked };
      store();
    });
    skip.append(label, toggle);
  };

  const drawText = () => {
    slot.replaceChildren();
    slot.hidden = !['text', 'field', 'formula'].includes(now.way);
    if (slot.hidden) return null;
    const listedText = now.way === 'text' && (choices.length > 0 || kind === 'boolean');
    const input = document.createElement(listedText ? 'tf-select' : 'tf-input');
    input.setAttribute('aria-label', `${field.label}: ${t(listedText ? 'choice' : now.way)}`);
    if (listedText) {
      const known = kind === 'boolean' && !choices.length
        ? [{ value: 'true', label: I18n.t('common.yes') }, { value: 'false', label: I18n.t('common.no') }]
        : choices.map((choice) => ({ value: choice, label: choice }));
      if (now.text && known.every((choice) => choice.value !== now.text)) known.push({ value: now.text, label: now.text });
      slot.append(input);
      input.setOptions([{ value: '', label: I18n.t('flows_config.select_placeholder') }, ...known], now.text);
    } else {
      input.setAttribute('value', now.text);
      if (now.way !== 'formula') input.setAttribute('placeholder', t(now.way === 'field' ? 'field_example' : 'text_example'));
      slot.append(input);
    }
    if (readOnly) input.setAttribute('disabled', '');
    input.addEventListener('change', (event) => {
      event.stopPropagation();
      now = { ...now, text: input.value.trim() };
      store();
      drawSkip();
    });
    return input;
  };

  select.addEventListener('change', (event) => {
    event.stopPropagation();
    const picked = select.value;
    now = { skip: now.skip, ...(picked.startsWith('path:') ? { way: 'path', text: picked.slice('path:'.length) } : { way: picked, text: '' }) };
    store();
    drawSkip();
    drawText()?.focus();
  });

  offer();
  drawText();
  drawSkip();
  if (readOnly) select.setAttribute('disabled', '');
  return () => {
    const before = now.way;
    offer();
    if (now.way !== before) drawText();
    drawSkip();
  };
}
