// ===== File: flows-builder/bystander-panel.js - what people without a task see and may change in the form of the application =====

import { escapeAttr, escapeHtml } from '/js/utils.js';
import { I18n } from '/js/i18n.js';
import { button, icon } from '/js/lib/workspace.js';
import { openMenu } from '/js/modules/flows-builder/menus.js';
import { hint, section, select } from '/js/modules/flows-builder/panel.js';
import { fieldIcon } from '/js/modules/flows-builder/process-fields.js';
import { BYSTANDERS, changedCondition, conditionContext, conditionHtml, formOf, partHtml, sectionFields } from '/js/modules/flows-builder/app-form.js';
import '/js/components/tf-segmented.js';

const t = (key, params) => I18n.t(`app_form.${key}`, params);
const fieldOf = (model, id) => (model.fields ?? []).find((field) => field.id === id);

/** The tab of the process; controls carry `@rest.<who>.<edit|section|action>.<id>.<what>`. */
export function bystanderHtml(model, forms, who, readOnly) {
  const form = formOf(model, forms);
  if (!form) return hint(t('problem_form_gone'));
  const rules = model.application[who];
  const context = conditionContext(model, forms, readOnly);
  const at = `@rest.${who}`;
  const whenOf = (list, key, id) => list.find((entry) => entry[key] === id)?.when ?? null;
  const editLine = ({ fieldId, when }) => {
    const name = fieldOf(model, fieldId)?.name ?? I18n.t('human_task.field_gone');
    const key = `${at}.edit.${fieldId}`;
    return `<div class="fb-field-row" data-row><div class="fb-field-head"><b title="${escapeAttr(name)}">${escapeHtml(name)}</b>${select(`${key}.kind`, [['', t('always')], ['when', t('only_when')]], when ? 'when' : '', t('when_changed', { name }), { disabled: readOnly })}
      ${readOnly ? '' : button('rest-del', I18n.t('human_task.field_remove_named', { name }), { id: fieldId, icon: 'trash', variant: 'ghost', only: 'icon' })}</div>${when ? conditionHtml(key, when, context) : ''}</div>`;
  };
  return `${hint(t('bystanders_lead'))}
    <tf-segmented class="fb-who" size="md" data-k="@rest-who" value="${who}" aria-label="${escapeAttr(t('bystanders'))}">${BYSTANDERS.map((id) => `<option value="${id}">${escapeHtml(t(id))}</option>`).join('')}</tf-segmented>
    ${section(t('may_change'), 'edit')}<div class="fb-field-rows">${rules.edit.map(editLine).join('') || hint(t('may_change_nothing'))}</div>
    ${readOnly ? '' : `<div class="os-actions">${button('rest-add', I18n.t('human_task.field_add'), { icon: 'plus', menu: true })}</div>`}
    ${section(t('sees'), 'eye')}<div class="fb-see-list">${form.sections.map((entry) => partHtml(`${at}.section.${entry.id}`, { on: !rules.hidden.includes(entry.id), name: entry.name, sprite: entry.icon,
      small: [sectionFields(form, entry.id), entry.comments ? t('comments_hint') : ''].filter(Boolean).join('. '), when: whenOf(rules.when, 'section', entry.id) }, context)).join('')}</div>
    ${form.actions.length ? `${section(t('actions'), 'check-circle')}<div class="fb-see-list">${form.actions.map((entry) => partHtml(`${at}.action.${entry.id}`, { on: !rules.actionsOff.includes(entry.id), name: entry.name, sprite: entry.icon, when: whenOf(rules.actionsWhen, 'action', entry.id) }, context)).join('')}</div>` : ''}
    <div class="os-actions">${button('whole-form', t('whole'), { icon: 'table' })}</div>`;
}

/** One change of a control of the tab, on the model. */
export function setBystander(model, key, value) {
  const [, who, part, ...rest] = key.split('.');
  const what = rest.pop();
  const id = rest.join('.');
  const rules = model.application[who];
  if (part === 'edit') {
    const grant = rules.edit.find((entry) => entry.fieldId === id);
    const when = changedCondition(grant.when ?? null, what, value);
    if (when) grant.when = when; else delete grant.when;
    return;
  }
  const [off, conditions, name] = part === 'section' ? ['hidden', 'when', 'section'] : ['actionsOff', 'actionsWhen', 'action'];
  const before = rules[conditions].find((entry) => entry[name] === id)?.when ?? null;
  const when = what === 'on' ? null : changedCondition(before, what, value);
  if (what === 'on') {
    rules[off] = [...rules[off].filter((entry) => entry !== id), ...(value ? [] : [id])];
    // Nobody changes what they do not see.
    if (!value && part === 'section') rules.edit = rules.edit.filter((entry) => fieldOf(model, entry.fieldId)?.section !== id);
  }
  // The others keep their place, so the panel does not jump under the pointer.
  if (before && when) rules[conditions] = rules[conditions].map((entry) => (entry[name] === id ? { [name]: id, when } : entry));
  else rules[conditions] = [...rules[conditions].filter((entry) => entry[name] !== id), ...(when ? [{ [name]: id, when }] : [])];
}

/** Offers the fields that stay closed without a task, by section; only of the sections these people see. */
export function addGrant(anchor, { model, forms, who, change }) {
  const rules = model.application[who];
  const form = formOf(model, forms);
  const free = form.sections.filter((entry) => !rules.hidden.includes(entry.id))
    .map((entry) => ({ entry, fields: form.fields.filter((field) => field.section === entry.id && !rules.edit.some((grant) => grant.fieldId === field.id)) })).filter(({ fields }) => fields.length);
  openMenu(anchor, free.length ? free.map(({ entry, fields }) => ({ label: entry.name, icon: entry.icon,
    items: fields.map((field) => ({ label: field.name, icon: fieldIcon(field.kind), run: () => change((next) => next.application[who].edit.push({ fieldId: field.id })) })) }))
    : [{ header: t('may_change_all') }]);
}
