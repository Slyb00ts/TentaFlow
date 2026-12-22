// ============ File: flows-builder/condition.js - The form of a condition block: a comparison of one field, or a CEL expression that decides alone. ============

// The operators, their other spellings and what each compares with come from the
// block's params schema (db/seed.rs), which lists what node_adapters/condition.rs
// evaluates. A saved setting the form cannot offer is shown as it is and stays
// saved until the author picks another one.

import { I18n } from '/js/i18n.js';
import { escapeAttr, escapeHtml } from '/js/utils.js';

const t = (key, params) => I18n.t(`flows_config.condition_${key}`, params);

const byExpression = (config) => typeof config?.expression === 'string' && config.expression.trim() !== '';

function savedOperator(config, schema) {
  const saved = config?.operator;
  return typeof saved === 'string' ? saved : schema.properties.operator.default;
}

/** The schema's entry of an operator, also under another spelling; undefined for one the server does not know. */
const operatorEntry = (schema, name) => schema.properties.operator.enum
  .find((entry) => entry.value === name || entry.aliases?.includes(name));

/** What the operator compares with: `number`, `text`, `none`, or `any` JSON value of the same type. */
const operandOf = (schema, name) => operatorEntry(schema, name)?.operand ?? 'any';

function comparisonRequires(config, schema) {
  return operandOf(schema, savedOperator(config, schema)) === 'number' ? [...schema.required, 'value'] : schema.required;
}

/** The settings the condition cannot work without; an expression decides alone and needs none of them. */
export function conditionRequired(config, schema) {
  return byExpression(config) ? [] : comparisonRequires(config, schema);
}

/** The kind of a saved value. The server compares types strictly: the text "5" is not the number 5. */
const kindOf = (value) => ({ string: 'text', number: 'number', boolean: 'bool' })[typeof value] ?? 'json';

/** `value` as the author would expect it after choosing another kind; unchanged when it has no such form. */
function converted(value, kind) {
  if (kind === 'text') return typeof value === 'string' ? value : value == null ? '' : JSON.stringify(value);
  if (kind === 'bool') return String(value).trim() === 'true';
  const text = typeof value === 'string' ? value.trim() : '';
  return kind === 'number' && text && Number.isFinite(Number(text)) ? Number(text) : value;
}

const option = (value, label, selected) => `<option value="${escapeAttr(value)}"${selected ? ' selected' : ''}>${escapeHtml(label)}</option>`;

function valueInput(kind, saved, label) {
  if (kind === 'bool') {
    return `<tf-select data-condition="value" label="${label}" value="${saved}">
      ${option('true', t('true'), saved)}${option('false', t('false'), !saved)}</tf-select>`;
  }
  if (kind === 'json') return `<tf-input readonly label="${label}" value="${escapeAttr(JSON.stringify(saved ?? null))}"></tf-input>`;
  const fits = kindOf(saved) === kind;
  const wrong = !fits && saved != null && saved !== '';
  const error = wrong ? ` error="${escapeAttr(t('value_mismatch', { value: typeof saved === 'string' ? saved : JSON.stringify(saved) }))}"` : '';
  return `<tf-input type="${kind}"${kind === 'number' ? ' step="any"' : ''} data-condition="value" label="${label}" value="${fits ? escapeAttr(String(saved)) : ''}"${error}></tf-input>`;
}

/** The value of the comparison; `chosen` is a kind the author has just picked, not saved yet. */
function valueForm(config, schema, chosen) {
  const operand = operandOf(schema, savedOperator(config, schema));
  if (operand === 'none') return '';
  const saved = config?.value;
  const label = escapeAttr(t('value') + (operand === 'number' ? ' *' : ''));
  if (operand !== 'any') return valueInput(operand, saved, label);
  const own = kindOf(saved);
  const kind = chosen ?? own;
  const kinds = ['text', 'number', 'bool', ...(own === 'json' ? ['json'] : [])];
  return `<tf-select data-condition="kind" label="${escapeAttr(t('value_kind'))}" value="${kind}">
      ${kinds.map((name) => option(name, t(`kind_${name}`), name === kind)).join('')}</tf-select>
    ${valueInput(kind, saved, label)}`;
}

function operatorForm(config, schema) {
  const saved = savedOperator(config, schema);
  const known = operatorEntry(schema, saved);
  const unknown = known ? '' : option(saved, saved ? t('operator_unknown', { value: saved }) : I18n.t('flows_config.select_placeholder'), true);
  return `<div class="fb-field">
      <tf-select data-condition="operator" wrap-selected label="${escapeAttr(`${t('operator')} *`)}" value="${escapeAttr(known?.value ?? saved)}">
        ${unknown}${schema.properties.operator.enum.map((entry) => option(entry.value, I18n.t(entry.label_key), entry === known)).join('')}</tf-select>
      <p class="fb-field-hint fb-map-warn" data-role="condition-operator-warning" role="status"${known ? ' hidden' : ''}>${escapeHtml(t('operator_unknown_hint'))}</p>
    </div>`;
}

const compareLabel = (config) => t(byExpression(config) ? 'compare_unused' : 'compare');

/** The form of the block. `field(key, required)` draws one setting of its schema. */
export function conditionForm(config, schema, field) {
  return `<tf-disclosure class="fb-condition-compare" data-role="condition-compare" label="${escapeAttr(compareLabel(config))}"${byExpression(config) ? '' : ' open'}>
      ${field('field', true)}
      ${operatorForm(config, schema)}
      <div class="fb-condition-value" data-role="condition-value">${valueForm(config, schema)}</div>
    </tf-disclosure>
    ${field('expression', false)}`;
}

/**
 * Wires the comparison and what follows the expression. The parts change in
 * place: the click that ends typing often lands in another field of this form,
 * and a redraw would take that field away from under it.
 */
export function bindCondition(body, node, schema, { change, expressionProblem }) {
  const compare = body.querySelector('[data-role="condition-compare"]');
  const slot = body.querySelector('[data-role="condition-value"]');
  const drawValue = (kind) => { slot.innerHTML = valueForm(node.config, schema, kind); };

  const parts = {
    operator({ value: operator }) {
      const patch = { operator };
      const operand = operandOf(schema, operator);
      const value = operand === 'any' ? node.config?.value ?? '' : converted(node.config?.value ?? '', operand);
      if (operand !== 'none' && value !== node.config?.value) patch.value = value;
      change(patch);
      body.querySelector('[data-role="condition-operator-warning"]').hidden = !!operatorEntry(schema, operator);
      drawValue();
    },
    kind({ value: kind }) {
      if (kind !== 'json') change({ value: converted(node.config?.value, kind) });
      drawValue(kind);
      slot.querySelector('[data-condition="kind"]').focus();
    },
    value(el) {
      const isNumber = el.getAttribute('type') === 'number' && el.value !== '';
      const value = el.tagName === 'TF-SELECT' ? el.value === 'true' : isNumber ? Number(el.value) : el.value;
      change({ value });
      el.removeAttribute('error');
    },
  };
  compare.addEventListener('change', ({ target }) => parts[target.dataset.condition]?.(target));

  const expression = body.querySelector('[data-bind="expression"]');
  const check = () => {
    const problem = expression.value.trim() ? expressionProblem(expression.value) : '';
    if (problem) expression.setAttribute('error', problem);
    else expression.removeAttribute('error');
  };
  expression.addEventListener('input', check);
  expression.addEventListener('change', () => {
    const typed = { expression: expression.value };
    compare.setAttribute('label', compareLabel(typed));
    compare.open = !byExpression(typed);
  });
  check();
}
