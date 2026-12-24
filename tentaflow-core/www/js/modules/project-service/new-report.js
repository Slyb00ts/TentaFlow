// ===== File: modules/project-service/new-report.js - writing down a new service report =====

import { I18n } from '/js/i18n.js';
import { escapeAttr, escapeHtml, toast } from '/js/utils.js';
import '/js/components/tf-alert.js';
import '/js/components/tf-button.js';
import '/js/components/tf-choice-card.js';
import '/js/components/tf-date-field.js';
import '/js/components/tf-input.js';
import '/js/components/tf-textarea.js';
import { categoryChoice, createFiles, icon } from './parts.js';
import { T, dayText, errorText, hourText, isSameDay } from './words.js';

/** What a person typed and did not save yet, so that a look at another tab does not lose it. */
const drafts = new Map();

const pad = (n) => String(n).padStart(2, '0');
const isoDay = (date) => `${date.getFullYear()}-${pad(date.getMonth() + 1)}-${pad(date.getDate())}`;

const FRAME = (side) => `
  <tf-button class="sr-back" variant="ghost" size="sm" icon="chevron-left" data-act="back" label="${escapeAttr(T('title'))}"></tf-button>
  <div class="sr-title"><h2>${escapeHtml(T('new.title'))}</h2></div>
  <div class="sr-new">
    <section class="sr-card" data-part="what"><tf-textarea rows="6" maxlength="20000" label="${escapeAttr(T('new.what'))}" placeholder="${escapeAttr(T('new.what_example'))}"></tf-textarea></section>
    ${side.customer ? `<section class="sr-card" data-part="category"><h3>${escapeHtml(T('new.category'))}</h3></section>` : ''}
    ${side.contractor ? `<section class="sr-card" data-part="source"><h3>${escapeHtml(T('new.source'))}</h3>
      <tf-choice-group columns="3" value="own" aria-label="${escapeAttr(T('new.source'))}">
        ${[['own', 'eye'], ['email', 'mail'], ['phone', 'phone']].map(([id, name]) => `<tf-choice-card value="${id}" icon="${name}" heading="${escapeAttr(T(`source.${id}_choice`))}"></tf-choice-card>`).join('')}
      </tf-choice-group>
      <div class="sr-told" data-part="told" hidden><tf-input maxlength="200" data-f="reporter"></tf-input><tf-date-field data-f="day" label="${escapeAttr(T('new.day'))}"></tf-date-field><tf-input type="time" data-f="hour" label="${escapeAttr(T('new.hour'))}"></tf-input><tf-input type="email" maxlength="254" data-f="email" label="${escapeAttr(T('new.email'))}" hint="${escapeAttr(T('new.email_hint'))}"></tf-input></div></section>` : ''}
    <section class="sr-count" data-part="count" hidden>${icon('clock')}<div><strong></strong><p></p></div></section>
    <tf-alert tone="danger" role="alert" data-part="error" hidden></tf-alert>
    <div class="sr-end"><tf-button variant="ghost" data-act="cancel" label="${escapeAttr(I18n.t('actions.cancel'))}"></tf-button><tf-button variant="primary" size="lg" data-act="save" label="${escapeAttr(T('new.save'))}"></tf-button></div>
  </div>`;

export function openNewReport(ctx, host) {
  const { side } = ctx;
  const draft = `${ctx.userId} ${ctx.projectId}`;
  host.innerHTML = FRAME(side);
  const part = (name) => host.querySelector(`[data-part="${name}"]`);
  const field = (name) => host.querySelector(`[data-f="${name}"]`);
  const text = host.querySelector('tf-textarea');
  text.value = drafts.get(draft) ?? '';
  const files = createFiles(ctx);
  part('what').append(files.el);
  text.addEventListener('paste', files.takePasted);
  const category = side.customer ? categoryChoice({ unknown: true, columns: 2 }) : null;
  if (category) part('category').append(category);
  const source = part('source')?.querySelector('tf-choice-group');
  const today = new Date();
  field('day')?.setAttribute('value', isoDay(today));
  field('day')?.setAttribute('max', isoDay(today));
  field('hour')?.setAttribute('value', `${pad(today.getHours())}:${pad(today.getMinutes())}`);
  let asked = 0;
  let saving = false;

  const sourceNow = () => source?.value ?? 'program';
  const isTold = () => ['email', 'phone'].includes(sourceNow());
  const arrivedMs = () => {
    if (!isTold() || !field('day').value || !field('hour').value) return null;
    return new Date(`${field('day').value}T${field('hour').value}`).getTime();
  };
  const showError = (message) => {
    part('error').setAttribute('message', message);
    part('error').hidden = !message;
  };

  /** From when the time will count, before anything is saved. */
  async function preview() {
    const mine = ++asked;
    try {
      const start = await ctx.api.one('projectStudioServiceStartPreviewRequest', { projectId: ctx.projectId, arrivedMs: arrivedMs() });
      if (mine !== asked || !host.isConnected) return;
      const later = start.countedFromMs !== start.arrivedMs;
      const day = isSameDay(start.countedFromMs, Date.now()) ? T('today') : dayText(start.countedFromMs, Date.now());
      part('count').hidden = false;
      part('count').querySelector('strong').textContent = later
        ? T('new.counted_from', { when: `${day}, ${hourText(start.countedFromMs)}` }) : T('new.counted_now');
      const notes = [later ? T('new.closed_hours') : '', category?.value ? '' : T(side.customer ? 'new.no_category_you' : 'new.no_category')];
      part('count').querySelector('p').textContent = notes.filter(Boolean).join(' ');
      showError('');
    } catch (error) {
      if (mine === asked && host.isConnected) showError(errorText(error));
    }
  }

  async function save(button) {
    if (saving) return;
    const description = text.value.trim();
    if (!description) { text.setAttribute('error', T('refused.service_description_missing')); text.focus(); return; }
    if (files.busy()) { showError(T('files.wait')); return; }
    saving = true;
    button.setAttribute('disabled', '');
    showError('');
    try {
      const saved = await ctx.api.one('projectStudioServiceReportCreateRequest', {
        projectId: ctx.projectId, description, source: sourceNow(),
        reporter: isTold() ? field('reporter').value.trim() : '',
        reporterEmail: isTold() ? field('email').value.trim() : '',
        arrivedMs: arrivedMs(), category: category?.value || null, attachmentsJson: JSON.stringify(files.read()),
      });
      files.sent();
      drafts.delete(draft);
      toast(T('new.saved', { no: saved.reportNo }), 'success');
      ctx.show('report', { reportId: saved.reportId });
    } catch (error) {
      if (String(error?.reason?.code).startsWith('service_reporter_email')) {
        field('email').setAttribute('error', errorText(error));
        field('email').focus();
      } else {
        showError(errorText(error));
      }
    } finally {
      saving = false;
      button.removeAttribute('disabled');
    }
  }

  host.addEventListener('input', () => {
    text.removeAttribute('error');
    field('email')?.removeAttribute('error');
    drafts.set(draft, text.value);
  });
  host.addEventListener('change', (event) => {
    if (files.el.contains(event.target)) return;
    if (event.target === source) {
      part('told').hidden = !isTold();
      field('reporter').setAttribute('label', T(`new.who_${sourceNow() === 'phone' ? 'called' : 'wrote'}`));
    }
    if (event.target === source || event.target === category || event.target.closest?.('[data-part="told"]')) preview();
  });
  host.addEventListener('click', (event) => {
    const button = event.target.closest('[data-act]');
    if (!button) return;
    if (button.dataset.act === 'save') { save(button); return; }
    if (button.dataset.act === 'cancel') drafts.delete(draft);
    ctx.show('list');
  });
  preview();
  text.focus();
  return { leave: () => files.stop() };
}
