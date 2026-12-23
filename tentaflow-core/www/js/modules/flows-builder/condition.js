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
  return String(config?.operator ?? schema.properties.operator.default);
}

/** The schema's entry of an operator, also under another spelling; undefined for one the server does not know. */
const operatorEntry = (schema, name) => schema.properties.operator.enum
  .find((entry) => entry.value === name || entry.aliases?.includes(name));

/** Whether the server knows the saved operator; it refuses to save or run a block with any other. */
export const conditionOperatorKnown = (config, schema) => !!operatorEntry(schema, savedOperator(config, schema));

/** What the operator compares with: `any` value, `text`, a `pattern`, an `order` of numbers or dates, or `none`. */
const operandOf = (schema, name) => operatorEntry(schema, name)?.operand ?? 'any';

/** What to type where not every text will do. */
const VALUE_HINTS = { order: 'value_order_hint', pattern: 'value_pattern_hint' };

/** Every text contains and starts with an empty one, so these too ask for a value. */
const needsValue = (operand) => operand === 'text' || operand in VALUE_HINTS;

function comparisonRequires(config, schema) {
  return needsValue(operandOf(schema, savedOperator(config, schema))) ? [...schema.required, 'value'] : schema.required;
}

/** The settings the condition cannot work without; an expression decides alone and needs none of them. */
export function conditionRequired(config, schema) {
  return byExpression(config) ? [] : comparisonRequires(config, schema);
}

/** Saved settings the decision does not look at. */
export function conditionUnused(config, schema) {
  if (byExpression(config)) return ['field', 'operator', 'value'];
  return operandOf(schema, savedOperator(config, schema)) === 'none' ? ['value'] : [];
}

const option = (value, label, selected) => `<option value="${escapeAttr(value)}"${selected ? ' selected' : ''}>${escapeHtml(label)}</option>`;

/** The value of the comparison. The server reads the text "5" as the number 5, so what is typed needs no kind. */
function valueForm(config, schema) {
  const operand = operandOf(schema, savedOperator(config, schema));
  if (operand === 'none') return '';
  const saved = config?.value ?? '';
  const hint = VALUE_HINTS[operand];
  const label = escapeAttr(t('value') + (needsValue(operand) ? ' *' : ''));
  // A list or an object cannot be typed here; one saved elsewhere is shown and kept.
  if (typeof saved === 'object') return `<tf-input readonly label="${label}" value="${escapeAttr(JSON.stringify(saved))}"></tf-input>`;
  return `<tf-input type="text" data-condition="value" label="${label}"${hint ? ` hint="${escapeAttr(t(hint))}"` : ''} value="${escapeAttr(String(saved))}"></tf-input>`;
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

/** The form of the block. `field(key, required)` draws one of its settings. */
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

  const parts = {
    operator({ value: operator }) {
      change({ operator });
      body.querySelector('[data-role="condition-operator-warning"]').hidden = !!operatorEntry(schema, operator);
      slot.innerHTML = valueForm(node.config, schema);
    },
    value: ({ value }) => change({ value }),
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
