// =============================================================================
// File: modules/org-structure/index.js
// Description: The screen of the organization's structure (`#/org-structure`):
//   the frame with the side panel, the tools, the chart or another view, and
//   the details. What is shown and what can be done lives in app.js, the named
//   actions in actions.js; the frame only draws and passes them on.
//
//   Everybody in the organization may read. What an administrator can change is
//   drawn from `myPermissions` of the server's answer, and the server checks it
//   again on every write.
//   Deep links: `?tab=list|covers|visibility|history|roles|types` and the
//   handover of a person's work (`handover`, `project`).
// =============================================================================

import { escapeAttr, escapeHtml } from '/js/utils.js';
import { Router } from '/js/router.js';
import { sidebarShell } from '/js/lib/sidebar-shell.js';
import { addDays, formatDay } from '/js/lib/date-format.js';
import '/js/components/tf-button.js';
import '/js/components/tf-empty-state.js';
import '/js/components/tf-org-chart.js';
import { createActions } from '/js/modules/org-structure/actions.js';
import { OrgApp } from '/js/modules/org-structure/app.js';
import { createCoverActions } from '/js/modules/org-structure/cover-actions.js';
import { coversView } from '/js/modules/org-structure/covers-view.js';
import { rolesView, typesView } from '/js/modules/org-structure/dictionaries.js';
import { mountHandoverTab, unmountHandoverTab } from '/js/modules/org-structure/handover-tab.js';
import { handoverTarget } from '/js/modules/org-structure/handover-nav.js';
import { listHistory } from '/js/modules/org-structure/history-api.js';
import { dayTitle, savedDays } from '/js/modules/org-structure/history-model.js';
import { historyView } from '/js/modules/org-structure/history-view.js';
import { listView } from '/js/modules/org-structure/list-view.js';
import { openMenu, positionMenu, unitMenu } from '/js/modules/org-structure/menus.js';
import { DetailsPanel } from '/js/modules/org-structure/panel.js';
import { Presentation } from '/js/modules/org-structure/present.js';
import { SidePanel, VIEWS } from '/js/modules/org-structure/side.js';
import { button, followSheet, icon, isPhone } from '/js/lib/workspace.js';
import { et } from '/js/modules/org-structure/texts.js';
import { ChartSearch, contextLine, drawDock, drawToolbar } from '/js/modules/org-structure/toolbar.js';
import { visibilityView } from '/js/modules/org-structure/visibility-view.js';

// Under this width the side panel is a drawer over the chart.
const DRAWER_UNDER = 900;
const HISTORY_DAYS = 365;
const HISTORY_SHOWN = 4;

/** Every view beside the chart: `(app, host) => { tools(), draw(), acts?, close?() }`. */
const VIEW_OF = { list: listView, covers: coversView, history: historyView, visibility: visibilityView, roles: rolesView, types: typesView };

const LAYOUT = `
  <div class="os-shell" id="org-root" data-side="closed" data-panel="closed">
    <aside class="os-side"></aside>
    <div class="os-scrim" data-act="close-panels"></div>
    <section class="os-work">
      <header class="os-title"></header>
      <div class="os-tools tf-toolbar"></div>
      <div class="os-body">
        <div class="os-chart" hidden><div class="os-bar" hidden></div><tf-org-chart></tf-org-chart></div>
        <div class="os-start" hidden></div>
        <div class="os-scroll" hidden><div class="os-view"></div></div>
        <div class="os-present" hidden></div>
      </div>
    </section>
    <aside class="os-panel"></aside>
    <nav class="os-dock" hidden></nav>
    <span class="os-anchor" tabindex="-1" aria-hidden="true"></span>
  </div>`;

/** What an empty structure offers. */
function startHtml(app) {
  if (app.past) return `${icon('history')}<h2>${escapeHtml(et('empty_past', { date: formatDay(app.day) }))}</h2>${button('today', et('back_to_today'), { variant: 'primary' })}`;
  if (!app.isAdmin) return `${icon('sitemap')}<h2>${escapeHtml(et('empty_title'))}</h2><p>${escapeHtml(et('empty_text'))}</p>`;
  const way = (act, sprite) => `<tf-button variant="outline" class="os-way" data-act="${act}">${icon(sprite)}<b>${escapeHtml(et(`start_${act}`))}</b><span>${escapeHtml(et(`start_${act}_text`))}</span></tf-button>`;
  return `<h2 class="is-main">${escapeHtml(et('start_title'))}</h2><div class="os-ways">${way('template', 'layers')}${way('paste', 'list-bullets')}${way('import', 'upload')}${way('first', 'plus')}</div>`;
}

class Frame {
  constructor(root) {
    this.root = root;
    const part = (cls) => root.querySelector(`.${cls}`);
    this.parts = {
      title: part('os-title'), tools: part('os-tools'), chart: part('os-chart'), bar: part('os-bar'), start: part('os-start'), scroll: part('os-scroll'),
      view: part('os-view'), present: part('os-present'), panel: part('os-panel'), dock: part('os-dock'), anchor: part('os-anchor'),
    };
    this.chartEl = root.querySelector('tf-org-chart');
    this.app = new OrgApp({
      redraw: (what) => this.redraw(what),
      chart: () => this.chartEl,
      fit: () => this.fit(),
      openPanel: (open) => this.openPanel(open),
      cardMenu: (rect, kind, id) => this.cardMenu(rect, kind, id),
      dragStarted: () => { if (this.narrow) this.openSide(false); if (isPhone()) this.openPanel(false); },
      act: (name, id, anchor, extra) => this.act(name, id, anchor, extra),
      inset: () => this.inset(),
    });
    this.chartEl.app = this.app;
    this.actions = createActions(this.app, this);
    this.covers = createCoverActions(this.app, {
      reload: () => this.people(), today: () => this.app.today, me: () => this.app.me, isAdmin: () => this.app.isAdmin,
    });
    // A closing menu gives the focus back to what it was opened from: here, to the chart.
    this.parts.anchor.focus = () => this.chartEl.focusStage();
  }

  async start(params) {
    await this.app.load();
    this.side = new SidePanel(this.app, this.root.querySelector('.os-side'));
    this.panel = new DetailsPanel(this.app, this.parts.panel);
    this.search = new ChartSearch(this.app, this.parts.tools);
    this.openSide(!this.narrow);
    this.wire();
    this.handover = handoverTarget(params);
    const wanted = this.handover ? 'covers' : String(params?.tab ?? '');
    this.app.view = VIEW_OF[wanted] && (this.app.isAdmin || !VIEWS[wanted]?.admin) ? wanted : 'chart';
    this.redraw('view');
  }

  get narrow() { return this.root.clientWidth < DRAWER_UNDER; }

  get sideOpen() { return this.root.dataset.side === 'open'; }

  get panelOpen() { return this.root.dataset.panel === 'open'; }

  get showsChart() { return this.app.view === 'chart' && !this.app.structure.empty; }

  // ---- drawing ----------------------------------------------------------------------------------------

  redraw(what) {
    const { app } = this;
    if (what === 'chart') {
      if (this.showsChart) this.chartEl.render();
      return;
    }
    if (what === 'selection' || what === 'selection-quiet') {
      if (what === 'selection' || !isPhone()) this.openPanel(Boolean(app.selection), { redraw: false });
      else if (!app.selection) this.openPanel(false, { redraw: false });
      this.panel.draw();
      this.side.mark();
      this.drawFrame();
      if (this.showsChart) {
        this.chartEl.render();
        if (app.selection && isPhone() && this.panelOpen) this.chartEl.reveal(this.chartEl.cardFor(app.selection));
      }
      return;
    }
    if (what === 'departures') {
      if (!this.panel) return;
      this.panel.draw();
      if (app.view === 'covers') this.viewNow?.draw();
      return;
    }
    if (what === 'photos') {
      if (this.showsChart) this.chartEl.render();
      this.panel.draw();
      this.side.draw();
      this.viewNow?.draw();
      return;
    }
    if (what === 'view') this.openView();
    else if (app.view === 'chart') this.drawChart();
    else this.viewNow?.draw();
    if (!app.selection) this.openPanel(false, { redraw: false });
    this.side.draw();
    this.panel.draw();
    this.drawTools();
    this.drawFrame();
  }

  drawTools() {
    const { app, parts } = this;
    parts.title.innerHTML = `${button('nav', et('app_menu'), { variant: 'ghost', icon: 'list', only: 'icon' })}${button('side-toggle', et('panel_side'), { variant: 'ghost', icon: 'panel-left', only: 'icon' })}`
      + `<span class="os-title-text">${icon(VIEWS[app.view]?.icon ?? 'eye')}<b>${escapeHtml(app.view === 'chart' ? et('screen_title') : et(this.handover ? 'view_handover' : `view_${app.view}`))}</b></span>`
      + `<span class="tf-toolbar-spacer"></span>${!app.structure.empty ? button('search', et('search'), { variant: 'ghost', icon: 'search', only: 'icon' }) : ''}${button('panel-toggle', et('panel_details'), { variant: 'ghost', icon: 'panel-right', only: 'icon', disabled: !app.selection })}`;
    if (app.view === 'chart') drawToolbar(parts.tools, app, this.roomy);
    else {
      const back = app.editing ? button('view', et('back_to_draft'), { id: 'chart', icon: 'edit', narrow: !isPhone() }) : '';
      const html = (this.viewNow?.tools?.() ?? '') + back;
      if (parts.tools.drawn !== html) {
        parts.tools.innerHTML = html;
        parts.tools.drawn = html;
        this.viewNow?.toolsDrawn?.();
      }
    }
    parts.tools.hidden = !parts.tools.childElementCount;
  }

  /** What depends on the panels being open. */
  drawFrame() {
    const { app, parts } = this;
    this.root.toggleAttribute('data-drawer', this.narrow);
    parts.title.querySelector('[data-act="panel-toggle"]')?.toggleAttribute('disabled', !app.selection);
    parts.dock.hidden = !this.showsChart;
    this.root.toggleAttribute('data-dock', this.showsChart);
    if (this.showsChart) drawDock(parts.dock, app, { side: this.sideOpen, panel: this.panelOpen });
  }

  drawChart() {
    const { app, parts } = this;
    const { empty } = app.structure;
    parts.chart.hidden = empty;
    parts.start.hidden = !empty;
    if (empty) {
      parts.start.innerHTML = startHtml(app);
      return;
    }
    const line = contextLine(app);
    parts.bar.hidden = !line;
    parts.bar.innerHTML = line;
    parts.bar.dataset.kind = app.options.edit ? 'edit' : 'info';
    this.chartEl.render();
    // The first structure on the screen (or the first after an empty one) has no place yet.
    if (!this.fitted) this.fit({ smooth: false, max: 1 });
  }

  fit(options = { smooth: true }) {
    this.fitted = true;
    requestAnimationFrame(() => { if (this.root.isConnected && this.showsChart) this.chartEl.fit(null, options); });
  }

  openView() {
    const { app, parts } = this;
    this.closeView();
    const chart = app.view === 'chart';
    parts.scroll.hidden = chart;
    if (!this.handover) Router.replaceParams(chart ? null : { tab: app.view });
    if (chart) {
      this.fitted = false;
      this.drawChart();
      return;
    }
    parts.chart.hidden = true;
    parts.start.hidden = true;
    parts.view.className = `os-view is-${this.handover ? 'handover' : app.view}`;
    parts.scroll.scrollTop = 0;
    this.viewNow = this.handover ? this.handoverView() : VIEW_OF[app.view](app, parts.view, this);
    this.viewNow.draw();
  }

  closeView() {
    this.viewNow?.close?.();
    this.viewNow = null;
    this.parts.view.replaceChildren();
    this.parts.tools.drawn = null;
  }

  /** The work of a person who is away or leaves a project; it takes the place of the covers while it is asked for. */
  handoverView() {
    const { app, parts } = this;
    const target = this.handover;
    mountHandoverTab(parts.view, {
      target, onBack: () => app.go('covers'), onChanged: () => app.reload().catch(() => {}),
    }).catch((err) => { parts.view.textContent = et('load_failed', { message: err.message || '' }); });
    this.handover = null;
    return { draw() {}, close: unmountHandoverTab };
  }

  // ---- panels --------------------------------------------------------------------------------------------

  openSide(open, { drawerOnly = false } = {}) {
    if (drawerOnly && !this.narrow) return;
    this.root.dataset.side = open ? 'open' : 'closed';
    if (this.side) this.drawFrame();
  }

  openPanel(open, { redraw = true } = {}) {
    const next = open && Boolean(this.app.selection);
    if (next === this.panelOpen) return;
    this.root.dataset.panel = next ? 'open' : 'closed';
    if (!next) delete this.root.dataset.tall;
    if (redraw) this.drawFrame();
  }

  /** What the sheet of a phone covers at the bottom of the chart. */
  inset() {
    if (!isPhone() || !this.panelOpen) return 0;
    const sheet = this.parts.panel.getBoundingClientRect();
    return sheet.width >= this.root.clientWidth - 1 ? sheet.height : 0;
  }

  get roomy() { return sidebarShell.isCollapsed() && !this.sideOpen; }

  toggleRoom() {
    const roomy = !this.roomy;
    sidebarShell.setOverride(roomy || this.app.editing ? roomy : null);
    this.openSide(!roomy);
    this.drawTools();
    this.fit();
  }

  present() {
    this.openSide(this.sideOpen);
    this.show = new Presentation(this.app, {
      shell: this.root, bar: this.parts.present, chart: this.chartEl,
      ended: () => {
        this.show = null;
        this.redraw();
        this.fit({ smooth: false, max: 1 });
      },
    });
    this.redraw('selection-quiet');
  }

  // ---- menus and actions --------------------------------------------------------------------------------------

  /** The place a menu opens at when it does not come from a button. */
  anchorTo(rect) {
    const { anchor } = this.parts;
    Object.assign(anchor.style, { left: `${rect.left}px`, top: `${rect.top}px`, width: `${rect.width}px`, height: `${rect.height}px` });
    return anchor;
  }

  /** The place of a unit's card on the screen. */
  anchorAt(unitId) {
    const card = this.chartEl.cards.get(`unit:${unitId}`);
    return this.anchorTo((card?.querySelector('.oc-nohead') ?? card ?? this.chartEl).getBoundingClientRect());
  }

  cardMenu(rect, kind, id) {
    openMenu(this.anchorTo(rect), kind === 'unit' ? unitMenu(this.app, id) : positionMenu(this.app, id));
  }

  act(name, id, anchor, extra) {
    const run = this.viewNow?.acts?.[name] ?? this.actions[name];
    if (!run) throw new Error(`org-structure: no action ${name}`);
    const done = run(id, anchor, extra ?? {});
    if (done?.catch && !(done instanceof HTMLElement)) done.catch((err) => this.app.fail(err));
  }

  /** The last days on which the structure changed, for the menu of days. */
  async changedDays() {
    const { app } = this;
    if (!app.isAdmin) return [];
    const { entries } = await listHistory({ from: addDays(app.today, -HISTORY_DAYS), to: app.today, limit: 200 }).catch(() => ({ entries: [] }));
    return savedDays(entries, app.today).filter((x) => x.day < app.today).slice(0, HISTORY_SHOWN).map((x) => ({ day: x.day, title: dayTitle(x.entries) }));
  }

  /** Absences, covers or a departure changed: what was read about people is read again. */
  async people() {
    this.panel.forget();
    await this.app.reload();
  }

  // ---- events --------------------------------------------------------------------------------------------------------

  wire() {
    const { root, app } = this;
    root.addEventListener('click', (e) => {
      const target = e.target.closest('[data-act]');
      // The chart reports its own buttons.
      if (!target || target.hasAttribute('disabled') || target.closest('tf-org-chart')) return;
      if (target.dataset.act.startsWith('present-')) {
        if (target.dataset.act === 'present-end') this.show.end();
        else this.show.step(target.dataset.act === 'present-next' ? 1 : -1);
        return;
      }
      this.act(target.dataset.act, target.dataset.id ?? '', target);
    });
    root.addEventListener('change', (e) => { if (e.target.dataset?.role === 'mode') app.setMode(String(e.detail?.value ?? 'units')); });
    followSheet(this.parts.panel, root, () => this.openPanel(false));
    this.onKey = (e) => this.key(e);
    this.onVisible = () => { if (document.visibilityState === 'visible') app.reload().catch(() => {}); else app.flush(); };
    this.onLeave = () => app.flush();
    document.addEventListener('keydown', this.onKey);
    document.addEventListener('visibilitychange', this.onVisible);
    window.addEventListener('beforeunload', this.onLeave);
    this.unsubscribe = sidebarShell.subscribe(() => this.drawTools());
    let wasNarrow = this.narrow;
    this.resize = new ResizeObserver(() => {
      if (this.narrow === wasNarrow) return;
      wasNarrow = this.narrow;
      this.openSide(!wasNarrow && !app.editing);
      this.redraw();
    });
    this.resize.observe(root);
  }

  key(e) {
    if (this.show || document.querySelector('tf-window, .tf-act-menu')) return;
    const typing = e.composedPath()[0]?.matches?.('input, textarea, select, [contenteditable="true"]');
    if (typing || this.app.view !== 'chart') return;
    const { app } = this;
    if (e.ctrlKey || e.metaKey) {
      if (!app.options.edit) return;
      const key = e.key.toLowerCase();
      if (key === 's' && app.changes.length) this.act('save');
      else if (key === 'z' && !e.shiftKey) app.undo();
      else if (key === 'y' || key === 'z') app.redo();
      else if (key !== 's') return;
      e.preventDefault();
    } else if (e.key === '/') {
      e.preventDefault();
      this.search.focus();
    }
  }

  stop() {
    this.show?.end();
    this.closeView();
    this.search?.close();
    this.app.leave();
    sidebarShell.setOverride(null);
    this.unsubscribe?.();
    this.resize?.disconnect();
    document.removeEventListener('keydown', this.onKey);
    document.removeEventListener('visibilitychange', this.onVisible);
    window.removeEventListener('beforeunload', this.onLeave);
  }
}

let frame = null;

export default {
  get title() { return et('screen_title'); },

  render() { return LAYOUT; },

  async mount(params = {}) {
    const root = document.getElementById('org-root');
    const own = new Frame(root);
    frame = own;
    try {
      await own.start(params);
    } catch (err) {
      if (frame === own) root.innerHTML = `<div class="os-start"><tf-empty-state icon="alert" title="${escapeAttr(et('load_failed', { message: err.message || '' }))}"></tf-empty-state></div>`;
    }
  },

  unmount() {
    frame?.stop();
    frame = null;
  },
};
