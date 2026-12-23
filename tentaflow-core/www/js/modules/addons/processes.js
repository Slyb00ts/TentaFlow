// ===== File: modules/addons/processes.js - which published process runs for each form of an addon =====

import { ApiBinary } from '/js/protocol/api-binary-shim.js';
import { escapeAttr, escapeHtml } from '/js/utils.js';
import { TfToast } from '/js/components/tf-toast.js';
import { I18n } from '/js/i18n.js';
import { Router } from '/js/router.js';
import { button } from '/js/lib/workspace.js';
import { taskErrorText } from '/js/modules/flows-builder/task-form.js';
import '/js/components/tf-chip.js';
import '/js/components/tf-select.js';

const t = (key, params) => I18n.t(`addon_processes.${key}`, params);

/** The forms an addon announced; empty for one that has none or is switched off. */
export async function formsOfAddon(addonId) {
  const { forms } = await ApiBinary.one('processFormListRequest', { locale: I18n.getLanguage() });
  return forms.filter((form) => form.addonId === addonId);
}

class ProcessesView {
  constructor(host, addonId, forms) {
    Object.assign(this, { host, addonId, forms });
    host.innerHTML = `<div class="addon-bindings"><section class="section-card"><div class="section-card-head"><div class="title"><svg class="icon"><use href="#i-workflow"/></svg>${escapeHtml(t('title'))}</div>
      <div class="actions">${button('processes', t('open_processes'), { icon: 'external-link' })}</div></div><p class="addon-process-lead">${escapeHtml(t('lead'))}</p><div data-role="rows"></div></section></div>`;
    this.rows = host.querySelector('[data-role="rows"]');
    host.firstElementChild.addEventListener('click', (event) => {
      const act = event.target.closest('[data-act]');
      if (act?.dataset.act === 'processes') Router.navigate('flows', { tab: 'bpmn' });
      if (act?.dataset.act === 'process') Router.navigate('flow-builder', { flowId: act.dataset.id, mode: 'bpmn' });
    });
    host.firstElementChild.addEventListener('change', (event) => { if (event.target.dataset.form) this.bind(event.target); });
    this.draw();
  }

  draw() { this.rows.innerHTML = this.forms.map((form) => this.rowHtml(form)).join(''); }

  rowHtml(form) {
    const { bound, candidates } = form;
    // Two processes of one name are told apart by who made them.
    const twin = (entry) => candidates.some((other) => other !== entry && other.name === entry.name);
    const label = (entry) => [t('process_version', { name: entry.name, version: entry.version }), twin(entry) && entry.ownerName].filter(Boolean).join(', ');
    const options = [['', t('none')], ...candidates.map((entry) => [entry.definitionId, label(entry)])];
    return `<div class="addon-process-row"><div class="addon-process-text"><b>${escapeHtml(form.plural)}</b><small>${escapeHtml(t(form.startsOnCreate ? 'starts_on_create' : 'starts_by_hand'))}</small></div>
      <div class="addon-process-pick">${candidates.length ? `<tf-select data-form="${escapeAttr(form.formId)}" aria-label="${escapeAttr(t('pick', { form: form.plural }))}" value="${escapeAttr(bound?.definitionId ?? '')}">${options.map(([id, name]) => `<option value="${escapeAttr(id)}"${id === (bound?.definitionId ?? '') ? ' selected' : ''}>${escapeHtml(name)}</option>`).join('')}</tf-select>` : `<small>${escapeHtml(t('no_candidates'))}</small>`}</div>
      <div class="addon-process-state"><tf-chip variant="soft" dot status="${bound ? 'ok' : 'neutral'}">${escapeHtml(t(bound ? 'state_on' : 'state_off'))}</tf-chip>${bound ? button('process', t('open_process'), { id: bound.definitionId, icon: 'edit', variant: 'ghost', only: 'icon' }) : ''}</div></div>`;
  }

  async bind(select) {
    const formId = select.dataset.form;
    select.setAttribute('disabled', '');
    try {
      const { form } = await ApiBinary.one('processFormBindingSetRequest', { locale: I18n.getLanguage(), addonId: this.addonId, formId, definitionId: select.value || null });
      this.forms = this.forms.map((known) => (known.formId === formId ? form : known));
      TfToast.show({ tone: 'success', message: form.bound ? t('bound', { form: form.plural, process: form.bound.name }) : t('unbound', { form: form.plural }) });
    } catch (error) { TfToast.show({ tone: 'danger', message: taskErrorText(error) }); }
    this.draw();
  }
}

export const ProcessesTab = {
  async mount(host, addonId) {
    try { new ProcessesView(host, addonId, await formsOfAddon(addonId)); } catch (error) { host.innerHTML = `<div class="addons-empty">${escapeHtml(taskErrorText(error))}</div>`; }
  },
  unmount() {},
};
