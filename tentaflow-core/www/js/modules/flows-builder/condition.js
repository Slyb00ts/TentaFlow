// =============================================================================
// File: modules/flows-builder/condition.js
// Description: What the "Warunek" block's config says: which way it is written
//       (one field compared with a value, or an expression), what is still
//       missing and how it reads on the canvas. The operators themselves come
//       from the block template; the server decides what each one means.
// =============================================================================

import { I18n } from '/js/i18n.js';

// Spellings the server accepts in flows saved elsewhere.
const ALIASES = {
  eq: 'equals', '==': 'equals', neq: 'not_equals', '!=': 'not_equals',
  '>': 'gt', '>=': 'gte', '<': 'lt', '<=': 'lte',
};
const WITHOUT_VALUE = new Set(['is_empty', 'is_not_empty', 'exists', 'not_exists']);
const ORDERED = new Set(['gt', 'gte', 'lt', 'lte']);

export function conditionOperator(config) {
  const operator = config?.operator ?? 'equals';
  return ALIASES[operator] ?? operator;
}

export function usesExpression(config) {
  return String(config?.expression ?? '').trim() !== '';
}

/** Whether the form opens on the expression: one is written, or the author chose it and has yet to write it. */
export function opensOnExpression(config) {
  return usesExpression(config) || (config?.expression === '' && !config.field);
}

export function needsValue(config) {
  return !WITHOUT_VALUE.has(conditionOperator(config));
}

/** Config keys the author still has to fill in. An empty text is a fine value to compare with. */
export function missingConditionKeys(config) {
  if (usesExpression(config)) return [];
  if (opensOnExpression(config)) return ['expression'];
  const missing = String(config?.field ?? '').trim() === '' ? ['field'] : [];
  const operator = conditionOperator(config);
  if ((ORDERED.has(operator) || operator === 'matches') && String(config?.value ?? '').trim() === '') missing.push('value');
  return missing;
}

export function operatorLabel(operator) {
  const key = `flows_config.condition.op_${operator}`;
  const label = I18n.t(key);
  return label && label !== key ? label : I18n.t('flows_config.enum_unsupported', { value: operator });
}

/** What to type as the value, or '' when any text will do. */
export function valueHint(config) {
  const operator = conditionOperator(config);
  if (operator === 'matches') return I18n.t('flows_config.condition.value_hint_pattern');
  return ORDERED.has(operator) ? I18n.t('flows_config.condition.value_hint_order') : '';
}

/** "payload.kwota większe niż 100", the expression, or '' for a block not set up yet. */
export function conditionText(config) {
  if (usesExpression(config)) return String(config.expression).trim();
  const field = String(config?.field ?? '').trim();
  if (!field) return '';
  const value = needsValue(config) ? ` ${config?.value === '' || config?.value == null ? '""' : String(config.value)}` : '';
  return `${field} ${operatorLabel(conditionOperator(config))}${value}`;
}
