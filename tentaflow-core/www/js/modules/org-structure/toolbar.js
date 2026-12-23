// =============================================================================
// File: modules/org-structure/toolbar.js
// Description: The row of tools over the chart, the line telling what is being
//   looked at, the search with its results, and the bottom bar of a phone.
// =============================================================================

import { escapeAttr, escapeHtml } from '/js/utils.js';
import { formatDay } from '/js/lib/date-format.js';
import '/js/components/tf-segmented.js';
import '/js/components/tf-searchbox.js';
import '/js/components/tf-option-row.js';
import { avatarHtml } from '/js/components/tf-org-chart.js';
import { button, icon, isPhone } from '/js/lib/workspace.js';
import { et } from '/js/modules/org-structure/texts.js';

const RESULTS = 8;

/** The tools of the chart as markup; empty for a structure with nothing in it. */
function chartTools(app, roomy) {
  if (app.structure.empty) return app.editing ? `<span class="tf-toolbar-spacer"></span>${button('end-edit', et('edit_end'), { variant: 'ghost', icon: 'x' })}` : '';
  const mode = `<tf-segmented size="md" data-role="mode" value="${app.options.mode}" aria-label="${escapeAttr(et('mode'))}">`
    + `<option value="units">${escapeHtml(et('mode_units'))}</option><option value="people">${escapeHtml(et('mode_people'))}</option></tf-segmented>`;
  const search = `<tf-searchbox class="os-search" data-role="search" debounce="120" placeholder="${escapeAttr(et('search'))}" aria-label="${escapeAttr(et('search'))}"></tf-searchbox>`;
  const spacer = '<span class="tf-toolbar-spacer"></span>';
  const room = button('room', et(roomy ? 'room_less' : 'room_more'), { variant: 'ghost', icon: 'fit', only: 'icon' });
  if (app.draft && app.options.edit) {
    const { undoLabel, redoLabel } = app.draft;
    const warnings = app.structure.warnings().length;
    const count = app.changes.length;
    return `${mode}${search}<span class="os-undo">${button('undo', undoLabel ? et('undo_what', { what: undoLabel }) : et('undo_none'), { variant: 'ghost', icon: 'undo', only: 'icon', disabled: !undoLabel })}`
      + `${button('redo', redoLabel ? et('redo_what', { what: redoLabel }) : et('redo_none'), { variant: 'ghost', icon: 'redo', only: 'icon', disabled: !redoLabel })}</span>${spacer}`
      + `${warnings ? button('warnings', String(warnings), { variant: 'ghost', icon: 'alert', title: et('warnings') }) : ''}`
      + `${button('changes', et('changes'), { variant: 'ghost', icon: 'diff', disabled: !count, narrow: true, count })}`
      + `${button('add-menu', et('add'), { icon: 'plus', narrow: true })}`
      + `${button('discard', et(count ? 'discard' : 'edit_end'), { variant: 'ghost', icon: 'x', narrow: true })}`
      + `${button('save', et('save'), { variant: 'primary', disabled: !count })}${room}`;
  }
  const at = app.past || app.preview ? formatDay(app.day) : et('today');
  return `${mode}${search}${spacer}${app.liveStructure.mainPosition(`user:${app.me}`) ? button('me', et('my_place'), { variant: 'ghost', icon: 'user', narrow: true }) : ''}`
    + `${button('day-menu', at, { variant: 'ghost', icon: 'calendar' })}`
    + `${button('present', et('present'), { variant: 'ghost', icon: 'desktop', only: 'icon' })}`
    + `${button('view-menu', et('view_and_export'), { variant: 'ghost', icon: 'sliders', only: 'icon' })}`
    + `${app.isAdmin && !app.preview && !app.past ? button('edit', et(app.stored ? 'edit_resume' : 'edit'), { variant: 'primary', icon: 'edit' }) : ''}${room}`;
}

/** The line under the tools: the plan, the draft, the day or the branch being looked at. */
export function contextLine(app) {
  const s = app.structure;
  const { focus, edit } = app.options;
  if (app.multi.size) {
    return `${icon('check-square')}<span>${escapeHtml(et('selected', { count: app.multi.size }))}</span>${button('many-move', et('many_move'), { icon: 'move' })}`
      + `${button('many-role', et('many_role'), { icon: 'tag' })}${button('many-close', et('many_close'), { icon: 'trash' })}${button('many-clear', et('many_clear'), { variant: 'ghost' })}`;
  }
  const crumbs = focus ? `<span class="os-crumbs">${button('branch', et('whole_company'), { variant: 'link' })}${s.path(focus).slice(1).map((u) => (
    `${icon('chevron-right')}${u.id === focus ? `<b>${escapeHtml(u.short || u.name)}</b>` : button('branch', u.short || u.name, { id: u.id, variant: 'link' })}`
  )).join('')}</span>` : '';
  if (app.preview) {
    const { plan } = app.preview;
    return `${icon('eye')}<span>${escapeHtml(et('previewing', { name: plan.name, date: formatDay(plan.effectiveDate) }))}</span>${crumbs}`
      + `${button('changes', et('changes'), { icon: 'diff', count: app.changes.length })}${button('today', et('preview_close'))}`;
  }
  if (edit) {
    const text = app.plan ? et('editing_plan', { name: app.plan.name, date: formatDay(app.draft.day) }) : et('editing_draft');
    const keys = isPhone() ? '' : `<span class="os-keys"><kbd>Ctrl</kbd> ${escapeHtml(et('key_select'))} <kbd>Enter</kbd> ${escapeHtml(et('key_position'))} <kbd>Tab</kbd> ${escapeHtml(et('key_unit'))} <kbd>F2</kbd> ${escapeHtml(et('key_rename'))}</span>`;
    return `${icon('edit')}<span>${escapeHtml(text)}</span>${crumbs}${keys}`;
  }
  if (app.past) return `${icon('history')}<span>${escapeHtml(et('day_shown', { date: formatDay(app.day) }))}</span>${crumbs}${button('today', et('back_to_today'))}`;
  return crumbs ? `${icon('sitemap')}${crumbs}` : '';
}

/** Draws the tools into `host`, keeping the search field (and what is typed in it) while the rest changes. */
export function drawToolbar(host, app, roomy) {
  const html = chartTools(app, roomy);
  if (host.drawn === html) return;
  const typed = host.querySelector('[data-role="search"]');
  host.innerHTML = html;
  host.drawn = html;
  const place = host.querySelector('[data-role="search"]');
  if (typed && place) place.replaceWith(typed);
}

/** The search field with its list of results. */
export class ChartSearch {
  constructor(app, host) {
    this.app = app;
    this.host = host;
    this.results = [];
    this.at = 0;
    host.addEventListener('search', (e) => { if (e.target.dataset.role === 'search') this.run(String(e.detail?.value ?? '')); });
    host.addEventListener('keydown', (e) => { if (e.target.closest('[data-role="search"]')) this.key(e); }, true);
    host.addEventListener('focusout', (e) => { if (e.target.closest('[data-role="search"]')) this.closeSoon = setTimeout(() => this.close(), 160); });
  }

  get field() { return this.host.querySelector('[data-role="search"]'); }

  focus() { this.field?.querySelector('input')?.focus(); }

  run(text) {
    this.results = this.app.find(text);
    this.at = 0;
    this.text = text.trim();
    this.app.hits = new Set(this.results.map((r) => r.id));
    this.app.screen.redraw('chart');
    this.draw();
  }

  draw() {
    this.close();
    if (!this.text) return;
    const box = document.createElement('div');
    box.className = 'os-results';
    box.setAttribute('role', 'listbox');
    box.setAttribute('aria-label', et('search'));
    this.results.slice(0, RESULTS).forEach((r, i) => {
      const row = document.createElement('tf-option-row');
      row.label = r.name;
      row.sub = r.note;
      row.value = String(i);
      row.selected = i === this.at;
      const lead = document.createElement('span');
      lead.innerHTML = r.kind === 'unit' ? `<span class="oc-av is-none">${icon('sitemap')}</span>` : avatarHtml(r.person, r.person && this.app.photo(r.person.key));
      row.lead = lead.firstElementChild;
      box.appendChild(row);
    });
    if (!this.results.length || this.results.length > RESULTS) {
      const hint = document.createElement('div');
      hint.className = 'os-hint';
      hint.textContent = this.results.length ? et('search_more', { count: this.results.length - RESULTS }) : et('search_none');
      box.appendChild(hint);
    }
    // The field keeps the focus while a result is being chosen.
    box.addEventListener('pointerdown', (e) => e.preventDefault());
    box.addEventListener('option-select', (e) => this.pick(Number(e.detail.value)));
    const r = this.field.getBoundingClientRect();
    box.style.left = `${Math.max(8, Math.min(r.left, window.innerWidth - Math.max(r.width, 300) - 8))}px`;
    box.style.top = `${r.bottom + 4}px`;
    box.style.width = `${Math.max(r.width, 300)}px`;
    document.body.appendChild(box);
    this.box = box;
  }

  key(e) {
    if (e.key === 'ArrowDown' || e.key === 'ArrowUp') {
      e.preventDefault();
      const last = Math.min(this.results.length, RESULTS) - 1;
      this.at = Math.max(0, Math.min(last, this.at + (e.key === 'ArrowDown' ? 1 : -1)));
      this.draw();
    } else if (e.key === 'Enter') {
      e.preventDefault();
      // Enter may come before the pause after which the typed text is searched for.
      const typed = e.target.value.trim();
      if (typed !== this.text) this.run(typed);
      this.pick(this.at);
    } else if (e.key === 'Escape' && this.text) this.clear();
  }

  pick(index) {
    const r = this.results[index];
    if (!r) return;
    this.clear();
    this.app.show(r.kind, r.id, { path: true });
  }

  clear() {
    this.text = '';
    this.results = [];
    this.app.hits = new Set();
    this.close();
    this.field?.setAttribute('value', '');
    this.app.screen.redraw('chart');
  }

  close() {
    clearTimeout(this.closeSoon);
    this.box?.remove();
    this.box = null;
  }
}

/** The bottom bar of a phone: the chart, the lists and the details are its tabs. */
export function drawDock(host, app, { side, panel }) {
  const edit = Boolean(app.draft) && app.options.edit;
  const tab = (act, label, sprite, on, disabled = false) => `<tf-button variant="ghost" icon="${sprite}" icon-position="top" data-act="${act}" aria-pressed="${on}"${disabled ? ' disabled' : ''}>${escapeHtml(label)}</tf-button>`;
  const tool = (act, label, disabled) => `<tf-button variant="ghost" icon="${act}" data-act="${act}" data-only aria-label="${escapeAttr(label)}"${disabled ? ' disabled' : ''}></tf-button>`;
  host.innerHTML = tab('dock-chart', et('view_chart'), 'sitemap', app.view === 'chart' && !side && !panel)
    + tab('dock-side', et(edit ? 'people' : 'views'), edit ? 'users' : 'list-bullets', side)
    + tab('dock-panel', et(edit ? 'settings' : 'details'), edit ? 'sliders' : 'info', panel, !app.selection)
    + (edit ? `<i></i>${tool('undo', et('undo'), !app.draft.undoLabel)}${tool('redo', et('redo'), !app.draft.redoLabel)}` : '');
}
