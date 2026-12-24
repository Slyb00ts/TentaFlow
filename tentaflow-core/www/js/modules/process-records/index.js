// ===== File: process-records/index.js - the records of an application's form: a board of stages, a list, one record =====
//
// An application puts this on its screen with one component (`ProcessRecords`); everything it shows comes from the form
// the application announced and from the process that steers it.

import { escapeAttr, escapeHtml } from '/js/utils.js';
import { TfToast } from '/js/components/tf-toast.js';
import { I18n } from '/js/i18n.js';
import { ApiBinary } from '/js/protocol/api-binary-shim.js';
import { button, icon } from '/js/lib/workspace.js';
import { openMenu } from '/js/modules/flows-builder/menus.js';
import { avatarHtml, peopleOptions, personColor, taskErrorText } from '/js/modules/flows-builder/task-form.js';
import { initials } from '/js/modules/org-structure/structure.js';
import { openCreate } from '/js/modules/process-records/edit.js';
import { RecordPage } from '/js/modules/process-records/record.js';
import { STAGE_ACCENT, amountText, dayText, duePill, moment, stageOf, t, unitOf } from '/js/modules/process-records/support.js';
import '/js/components/tf-kanban.js';
import '/js/components/tf-searchbox.js';
import '/js/components/tf-segmented.js';
import '/js/components/tf-spinner.js';

const PAGE = 100;
const POLL_MS = 10000;
const FILTERS = { Open: 'activity', ForMe: 'user', Mine: 'edit', Closed: 'check', All: 'list' };
const VIEW_KEY = 'tf.process-records.view';

/** The shell every view of the records stands in; the panel belongs to one record. */
export const shellHtml = () => `<div class="os-shell pr-shell" data-side="closed" data-panel="closed"><section class="os-work"><div class="os-tools tf-toolbar" data-role="tools"></div><div class="pr-view" data-role="body"></div></section><aside class="os-panel" data-role="panel"></aside></div>`;

export class RecordsScreen {
  /** `onOpen(recordId)` hears which record is on the screen, null for the list. */
  constructor(host, { addonId, formId, onOpen = () => {} }) {
    Object.assign(this, { host, addonId, formId, onOpen, form: null, filter: 'Open', search: '', page: null, limit: PAGE, view: localStorage.getItem(VIEW_KEY) === 'list' ? 'list' : 'board' });
    host.innerHTML = shellHtml();
    this.root = host.firstElementChild;
    this.stop = new AbortController();
    const on = { signal: this.stop.signal };
    this.root.addEventListener('click', (event) => {
      const act = event.target.closest('[data-act]');
      if (!this.record && act && !act.hasAttribute('disabled')) this._act(act.dataset.act, act.dataset.id ?? '', act);
    }, on);
    this.root.addEventListener('change', (event) => {
      if (this.record || !event.target.matches('[data-role="view"]')) return;
      this.view = event.detail.value;
      localStorage.setItem(VIEW_KEY, this.view);
      this._draw();
    }, on);
    this.root.addEventListener('search', (event) => { if (!this.record) { this.search = event.detail.value.trim(); this.limit = PAGE; this.load(); } }, on);
    this.root.addEventListener('card-open', (event) => { if (!this.record) this.open(event.detail.cardId); }, on);
    this.timer = setInterval(() => { if (!document.hidden && !this.record && this.form) this.load(); }, POLL_MS);
    this._start();
  }

  destroy() {
    clearInterval(this.timer);
    this.stop.abort();
    this.record?.destroy();
    this.gone = true;
  }

  get _tools() { return this.root.querySelector('[data-role="tools"]'); }

  get _body() { return this.root.querySelector('[data-role="body"]'); }

  async _start() {
    this._body.innerHTML = '<div class="os-empty"><tf-spinner></tf-spinner></div>';
    try {
      const { forms } = await ApiBinary.one('processFormListRequest', { locale: I18n.getLanguage() });
      this.form = forms.find((form) => form.addonId === this.addonId && form.formId === this.formId) ?? null;
    } catch (error) { this._failed(taskErrorText(error)); return; }
    if (this.gone) return;
    if (!this.form) { this._failed(t('no_form')); return; }
    if (this.record) { this.record.backLabel = this.form.plural; return; }
    this._drawTools();
    await this.load();
  }

  _failed(text) {
    if (this.gone || this.record) return;
    this._body.innerHTML = `<div class="os-empty">${icon('alert')}<b>${escapeHtml(t('not_loaded'))}</b><p>${escapeHtml(text)}</p></div>`;
  }

  async load() {
    const asked = (this.asked = (this.asked ?? 0) + 1);
    try {
      const pages = [];
      // The server answers a page at a time; what was on the screen stays on it.
      for (let offset = 0; offset < this.limit; offset += PAGE) {
        const page = await ApiBinary.one('processRecordListRequest', { addonId: this.addonId, formId: this.formId, filter: this.filter, search: this.search, offset, limit: PAGE });
        pages.push(page);
        if (!page.hasMore) break;
      }
      if (asked !== this.asked || this.gone) return;
      const before = JSON.stringify(this.page);
      this.page = { ...pages.at(-1), rows: pages.flatMap((page) => page.rows) };
      if (!this.record && JSON.stringify(this.page) !== before) this._draw();
    } catch (error) {
      if (asked !== this.asked || this.gone) return;
      if (this.page) TfToast.show({ tone: 'danger', message: taskErrorText(error) }); else this._failed(taskErrorText(error));
    }
  }

  /** Shows one record; null goes back to the list. */
  open(recordId) {
    if (this.record?.recordId === recordId || (!recordId && !this.record)) return;
    this.record?.destroy();
    this.record = null;
    // The page of a record listens on the shell, so every one gets a fresh frame inside it.
    this.root.dataset.panel = 'closed';
    this._tools.replaceChildren();
    this._body.replaceChildren();
    this.onOpen(recordId || null);
    if (!recordId) { if (this.form) { this._drawTools(); if (this.page) this._draw(); this.load(); } else this._start(); return; }
    this.record = new RecordPage(this.root, { target: { record: { addonId: this.addonId, formId: this.formId, recordId } }, backLabel: this.form?.plural ?? t('back'), onBack: () => this.open(null) });
    this.record.recordId = recordId;
  }

  _drawTools() {
    const { form } = this;
    this._tools.innerHTML = `<b class="fb-list-title pr-screen-title">${escapeHtml(form.plural)}</b>
      <tf-segmented size="md" data-role="view" value="${this.view}" aria-label="${escapeAttr(t('view'))}"><option value="board" icon="columns">${escapeHtml(t('view_board'))}</option><option value="list" icon="list">${escapeHtml(t('view_list'))}</option></tf-segmented>
      <span data-role="filter"></span><tf-searchbox class="os-search" placeholder="${escapeAttr(t('search'))}" value="${escapeAttr(this.search)}"></tf-searchbox>
      <span class="tf-toolbar-spacer"></span>${form.canCreate ? button('create', form.createLabel, { icon: 'plus', variant: 'primary', narrow: true }) : ''}`;
    this._drawFilter();
  }

  _drawFilter() {
    this._tools.querySelector('[data-role="filter"]').innerHTML = button('filter', t(`filter_${this.filter}`), { icon: FILTERS[this.filter], menu: true, cls: 'pr-filter' });
  }

  _draw() {
    const { page, form } = this;
    if (!page) return;
    this._drawFilter();
    if (!page.rows.length) {
      const plain = this.filter === 'Open' && !this.search;
      this._body.innerHTML = `<div class="os-empty">${icon(form.icon || 'folder')}<b>${escapeHtml(t(plain ? 'empty' : 'empty_filter'))}</b>${plain && form.canCreate ? button('create', form.createLabel, { icon: 'plus' }) : ''}</div>`;
      return;
    }
    const { scrollTop } = this._body;
    const board = this.view === 'board' && this._body.querySelector('tf-kanban');
    if (board) { this.root.querySelector('[data-role="kpis"]').outerHTML = this._kpisHtml(); this._fillBoard(board); } else {
      this._body.innerHTML = `<div class="pr-${this.view}">${this._kpisHtml()}${this.view === 'board' ? '<tf-kanban variant="stages" readonly card-min-width="232"></tf-kanban>' : this._listHtml()}${page.hasMore ? `<div class="pr-more">${button('load-more', t('more', { count: page.total - page.rows.length }))}</div>` : ''}</div>`;
      if (this.view === 'board') this._fillBoard(this._body.querySelector('tf-kanban'));
    }
    this._body.scrollTop = scrollTop;
  }

  _kpisHtml() {
    const { page, form } = this;
    const sum = page.stages.reduce((all, stage) => all + stage.amount, 0);
    const tile = (sprite, label, value, unit = '') => `<div class="pr-kpi"><span>${icon(sprite)}${escapeHtml(label)}</span><b>${escapeHtml(value)}${unit ? `<small>${escapeHtml(unit)}</small>` : ''}</b></div>`;
    const count = page.stages.reduce((all, stage) => all + stage.count, 0);
    return `<div class="pr-kpis" data-role="kpis">${tile(FILTERS[this.filter], t(`filter_${this.filter}`), count.toLocaleString(I18n.getLanguage()))}${form.amountField ? tile('wallet', form.fields.find((field) => field.id === form.amountField).name, sum.toLocaleString(I18n.getLanguage()), unitOf(form)) : ''}${tile('user', t('filter_ForMe'), String(page.forMe))}</div>`;
  }

  _listHtml() {
    const { page, form } = this;
    const who = (row) => (row.waitingFor.length ? `${avatarHtml(row.waitingFor[0])}<span>${escapeHtml(row.forMe ? t('you') : row.waitingFor.length > 1 ? t('people', { count: row.waitingFor.length }) : row.waitingFor[0])}</span>` : row.status === 'Running' ? `<i>${escapeHtml(t('nobody'))}</i>` : '');
    const step = (row) => { const stage = stageOf(form, row.stage); return row.steps.length ? row.steps.join(', ') : ['Completed', 'Cancelled'].includes(row.status) && stage?.closed ? stage.name : t(`status_${row.status}`); };
    // The way of the record at a glance; the words are for a pointer and a reader of the screen.
    const way = (row) => {
      const done = row.path.filter((state) => state === 'Done').length;
      const words = [stageOf(form, row.stage)?.name, row.path.length ? t('way', { done, all: row.path.length }) : ''].filter(Boolean).join(', ');
      return `<span class="pr-way" role="img" aria-label="${escapeAttr(words)}" title="${escapeAttr(words)}">${row.path.map((state) => `<i class="is-${state.toLowerCase()}"></i>`).join('')}</span>`;
    };
    const rows = (list) => list.map((row) => `<tf-button variant="ghost" class="pr-row pr-list-row" data-act="open" data-id="${escapeAttr(row.recordId)}"><span class="fb-own-text"><b>${escapeHtml(row.title)}</b><small>${escapeHtml([row.subtitle, amountText(form, row.amount)].filter(Boolean).join(', '))}</small></span>
      ${way(row)}<span class="pr-step">${escapeHtml(step(row))}</span><span class="pr-who">${who(row)}</span><span class="pr-due">${row.dueAtMs ? duePill(row.dueAtMs) : `<small>${escapeHtml(moment(row.updatedAtMs))}</small>`}</span></tf-button>`).join('');
    const card = (sprite, label, list) => (list.length ? `<section class="pr-box"><div class="os-section pr-sect">${icon(sprite)}<span>${escapeHtml(label)}</span><em>${list.length}</em></div>${rows(list)}</section>` : '');
    if (this.filter !== 'Open') return card(FILTERS[this.filter], t(`filter_${this.filter}`), page.rows);
    return card('user', t('waits_for_you'), page.rows.filter((row) => row.forMe)) + card('activity', t('filter_Open'), page.rows.filter((row) => !row.forMe));
  }

  _fillBoard(board) {
    const { page, form } = this;
    const sums = new Map(page.stages.map((stage) => [stage.stage ?? '', stage]));
    const most = Math.max(...page.stages.map((stage) => stage.amount), 0);
    const known = new Set(form.stages.map((stage) => stage.id));
    // Stages that end a record stand on the board only while the filter lets such records in.
    const stages = form.stages.filter((stage) => sums.has(stage.id) || (!stage.closed && ['Open', 'All'].includes(this.filter)) || (stage.closed && ['Closed', 'All'].includes(this.filter)));
    const loose = page.rows.some((row) => !known.has(row.stage));
    // The column of a closing stage says it already.
    const ended = (row) => ['Completed', 'Cancelled'].includes(row.status) && !stageOf(form, row.stage)?.closed;
    const date = form.columns.find((id) => form.fields.find((field) => field.id === id)?.kind === 'Date');
    board.setAttribute('empty-text', t('stage_empty'));
    board.columns = [...(loose ? [{ id: '', label: t('no_stage'), accent: 'neutral' }] : []), ...stages.map((stage) => ({ id: stage.id, label: stage.name, accent: STAGE_ACCENT[stage.tone] }))]
      .map((column) => { const sum = sums.get(column.id); return { ...column, count: sum?.count ?? 0, note: form.amountField ? amountText(form, sum?.amount ?? 0) : '', share: most ? (sum?.amount ?? 0) / most : 0 }; });
    board.setCards(page.rows.map((row) => ({
      id: row.recordId, column: known.has(row.stage) ? row.stage : '', title: row.title,
      kicker: { icon: 'building', text: row.subtitle || row.authorName },
      corner: row.values?.[date] ? { icon: 'calendar', text: dayText(row.values[date]) } : null,
      value: Number.isFinite(row.amount) ? { text: row.amount.toLocaleString(I18n.getLanguage()), unit: unitOf(form) } : null,
      meta: row.steps.length ? [{ icon: 'check-square', text: row.steps.join(', '), boxed: true, tone: row.forMe ? 'warning' : '' }] : ended(row) ? [{ icon: 'lock', text: t(`status_${row.status}`), boxed: true }] : [],
      footer: { left: row.waitingFor.slice(0, 3).map((name) => ({ person: initials(name), color: personColor(name), title: name })), right: row.dueAtMs ? { icon: 'clock', text: moment(row.dueAtMs), tone: row.dueAtMs < Date.now() ? 'danger' : '' } : { text: row.authorName } },
    })));
  }

  async _act(name, id, anchor) {
    if (name === 'open') this.open(id);
    if (name === 'load-more') { this.limit += PAGE; this.load(); }
    if (name === 'filter') openMenu(anchor, Object.entries(FILTERS).map(([filter, sprite]) => ({ label: filter === 'ForMe' && this.page?.forMe ? `${t(`filter_${filter}`)} (${this.page.forMe})` : t(`filter_${filter}`), icon: sprite, checked: filter === this.filter, run: () => { this.filter = filter; this.limit = PAGE; this._drawFilter(); this.load(); } })));
    if (name === 'create') {
      let people;
      try { people = await peopleOptions(); } catch (error) { TfToast.show({ tone: 'danger', message: taskErrorText(error) }); return; }
      openCreate({ form: this.form, people, anchor, onDone: (record) => { if (record) this.open(record.record.recordId); else this.load(); } });
    }
  }
}
