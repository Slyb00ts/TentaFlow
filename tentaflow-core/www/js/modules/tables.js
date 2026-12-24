// ===== File: modules/tables.js - "Tabele i zapytania": collections of tables, their rows and SQL queries =====
//
// The shell: what the app is like on its node (off, starting, working, interrupted),
// which page the address names, and the frame every page is drawn in. The home page
// is a plain list of collections; a collection, a table, the query page and the
// settings of the administrators are pages of their own, each in a file under
// `tables/`: `(ctx) => ({ start, stop? })`.

import { ApiBinary } from '/js/protocol/api-binary-shim.js';
import { Router } from '/js/router.js';
import { createApi } from '/js/modules/tables/api.js';
import { T, errorText, fmtSize, levelName } from '/js/modules/tables/words.js';
import { alertBox, attr, btn, chip, errorHtml, esc, ico, loading } from '/js/modules/tables/ui.js';
import { collectionPage, collectionWindow } from '/js/modules/tables/collection.js';
import { tablePage } from '/js/modules/tables/table.js';
import { queryPage } from '/js/modules/tables/query.js';
import { settingsPage } from '/js/modules/tables/settings.js';
import '/js/components/tf-breadcrumb.js';
import '/js/components/tf-empty-state.js';
import '/js/components/tf-select.js';
import '/js/components/tf-table.js';

/** How often the status is read while the programs start, and while they work. */
const STARTING_MS = 4_000;
const WORKING_MS = 30_000;

const screen = { root: null, api: null, page: null, status: null, timer: 0, alive: false, drawn: '' };

ApiBinary.onSessionChange(() => {
  screen.api = null;
});

/** What the address names: `{ c, t, tab, q, s }`. */
const routeOf = (p = {}) => ({ c: p.c || '', t: p.t || '', tab: p.tab || '', q: p.q || '', s: p.s || '', v: p.v || '' });

function go(params) {
  Router.pushParams(params);
  open(routeOf(params || {}));
}

const ctx = {
  get api() { return screen.api; },
  get status() { return screen.status; },
  get admin() { return Boolean(screen.status?.admin); },
  get body() { return screen.root?.querySelector('[data-f="page"]'); },
  go,
  /** Replaces the address without a new step back (a filter, a tab). */
  address(params) { Router.replaceParams(params); },
  alive: () => screen.alive,
  /** The frame of a page: crumbs, title, line under it, buttons on the right. */
  frame({ crumbs = [], title, sub = '', actions = '' }) {
    const root = screen.root;
    const trail = crumbs.length
      ? `<tf-breadcrumb class="tq-crumbs">${crumbs.map(([label, params], i) => `<tf-breadcrumb-item${i === crumbs.length - 1 ? ' current' : ` href="${attr(hrefOf(params))}"`}>${esc(label)}</tf-breadcrumb-item>`).join('')}</tf-breadcrumb>`
      : '';
    root.querySelector('[data-f="crumbs"]').innerHTML = trail;
    root.querySelector('[data-f="title"]').innerHTML = esc(title);
    root.querySelector('[data-f="sub"]').textContent = sub;
    root.querySelector('[data-f="actions"]').innerHTML = actions;
  },
  /** Asks again what the programs are like, now. */
  async refresh() { await readStatus(true); },
};

function hrefOf(params) {
  const query = new URLSearchParams(Object.entries(params || {}).filter(([, v]) => v)).toString();
  return `#/tables${query ? `?${query}` : ''}`;
}
ctx.href = hrefOf;

const FRAME = `<div class="tq">
  <div data-f="crumbs"></div>
  <div class="page-header"><div><h1 data-f="title"></h1><div class="sub" data-f="sub"></div></div><div class="actions" data-f="actions"></div></div>
  <div data-f="page"></div></div>`;

const TablesScreen = {
  get title() { return T('title'); },
  render() { return `<div id="tq-root">${FRAME}</div>`; },
  async mount(params = {}) {
    screen.alive = true;
    screen.root = document.getElementById('tq-root');
    screen.api ||= createApi();
    screen.drawn = '';
    screen.root.addEventListener('click', onClick);
    await readStatus(false);
    if (screen.alive) open(routeOf(params));
  },
  async canUnmount() {
    return screen.page?.canLeave ? screen.page.canLeave() : true;
  },
  unmount() {
    screen.alive = false;
    clearTimeout(screen.timer);
    screen.page?.stop?.();
    screen.page = null;
    screen.root?.removeEventListener('click', onClick);
  },
};

function onClick(e) {
  const link = e.target.closest('a[href^="#/tables"], tf-breadcrumb-item[href^="#/tables"]');
  if (!link || e.metaKey || e.ctrlKey || e.shiftKey) return;
  e.preventDefault();
  const params = Object.fromEntries(new URLSearchParams(link.getAttribute('href').split('?')[1] || ''));
  go(Object.keys(params).length ? params : null);
}

// ---- the status of the programs --------------------------------------------

async function readStatus(redraw) {
  clearTimeout(screen.timer);
  const before = screen.status?.state;
  try {
    screen.status = await screen.api.status();
  } catch (err) {
    screen.status = { state: 'unreadable', error: err };
  }
  if (!screen.alive) return;
  const state = screen.status.state;
  const later = ['starting', 'restoring', 'stopping', 'interrupted', 'unreadable'].includes(state) ? STARTING_MS : WORKING_MS;
  screen.timer = setTimeout(() => readStatus(true), later);
  // A page that works with the tables stays as it is while they work.
  if (redraw && (state !== before || state !== 'works')) open(routeOf(Router.currentParams() || {}));
}

function open(route) {
  if (!screen.alive) return;
  const status = screen.status;
  const key = JSON.stringify([route, status?.state]);
  if (screen.drawn === key && status?.state === 'works') return;
  screen.drawn = key;
  screen.page?.stop?.();
  screen.page = null;
  if (status?.state !== 'works' || (!route.c && !route.q && !route.s)) {
    if (route.s && ctx.admin) return startPage(settingsPage(ctx, route));
    return drawHome();
  }
  if (route.s) return startPage(ctx.admin ? settingsPage(ctx, route) : null);
  if (route.q) return startPage(queryPage(ctx, route));
  if (route.t) return startPage(tablePage(ctx, route));
  return startPage(collectionPage(ctx, route));
}

function startPage(page) {
  if (!page) return drawHome();
  screen.page = page;
  page.start();
}

// ---- the home page -------------------------------------------------------------

const HEAD_ICON = ico('table');

function drawHome() {
  const s = screen.status;
  const actions = s.state === 'works'
    ? `${ctx.admin ? btn(T('settings.open'), { act: 'settings', icon: 'settings' }) : ''}${btn(T('home.new_collection'), { act: 'new-collection', icon: 'plus' })}${btn(T('home.query'), { act: 'query', variant: 'primary', icon: 'play' })}`
    : (ctx.admin && ['interrupted', 'starting'].includes(s.state) ? btn(T('settings.open'), { act: 'settings', icon: 'settings' }) : '');
  ctx.frame({ title: T('title'), actions });
  screen.root.querySelector('[data-f="title"]').innerHTML = `${HEAD_ICON} ${esc(T('title'))}`;
  wireHomeActions();
  const body = ctx.body;
  switch (s.state) {
    case 'off': body.innerHTML = ctx.admin ? offHtml(s) : emptyHtml(T('home.off_user')); wireEnable(); break;
    case 'elsewhere': body.innerHTML = emptyHtml(T('home.elsewhere')); break;
    case 'starting': case 'restoring': case 'stopping': body.innerHTML = startingHtml(s); break;
    case 'interrupted': body.innerHTML = interruptedHtml(s); break;
    case 'works': drawCollections(); break;
    default: body.innerHTML = alertBox('danger', errorHtml(s.error));
  }
}

function wireHomeActions() {
  const at = screen.root.querySelector('[data-f="actions"]');
  at.querySelector('[data-act="settings"]')?.addEventListener('click', () => go({ s: 'limits' }));
  at.querySelector('[data-act="query"]')?.addEventListener('click', () => go({ q: 'new' }));
  at.querySelector('[data-act="new-collection"]')?.addEventListener('click', () => collectionWindow(ctx));
}

const emptyHtml = (message) => `<tf-empty-state icon="table" title="${attr(T('title'))}" message="${attr(message)}"></tf-empty-state>`;

function offHtml(s) {
  const needs = s.admin.needs;
  const stores = s.admin.stores;
  const memoryOk = Number(needs.memoryFreeBytes) >= Number(needs.memoryBytes);
  const diskFree = needs.diskFreeBytes == null ? null : Number(needs.diskFreeBytes);
  const diskOk = diskFree == null || diskFree >= Number(needs.diskBytes);
  const free = (ok, bytes) => (bytes == null ? '' : chip(ok ? 'ok' : 'err', T('enable.free', { size: fmtSize(bytes) })));
  const storeChoice = stores.length > 1
    ? `<div class="tq-row"><div class="tq-row-label">${esc(T('enable.store'))}</div><div class="tq-row-value"><tf-select data-role="store" aria-label="${attr(T('enable.store'))}">${stores.map((st) => `<option value="${attr(st.instanceId)}">${esc(st.name)}</option>`).join('')}</tf-select></div></div>`
    : '';
  if (!stores.length) {
    return `<div class="section-card tq-card"><h2>${esc(T('enable.headline'))}</h2><p class="tq-lead">${esc(T('enable.lead'))}</p>
      ${alertBox('info', `${esc(T('enable.no_store'))} <a href="#/s3">${esc(T('enable.open_store'))}</a>`)}</div>`;
  }
  return `<div class="section-card tq-card">
    <h2>${esc(T('enable.headline'))}</h2>
    <p class="tq-lead">${esc(T('enable.lead'))}</p>
    <div class="tq-rows">
      <div class="tq-row"><div class="tq-row-label">${esc(T('enable.memory'))}</div><div class="tq-row-value">${esc(T('enable.memory_takes', { size: fmtSize(needs.memoryBytes) }))} ${free(memoryOk, needs.memoryFreeBytes)}</div></div>
      <div class="tq-row"><div class="tq-row-label">${esc(T('enable.disk'))}</div><div class="tq-row-value">${esc(T('enable.disk_takes', { size: fmtSize(needs.diskBytes) }))} ${free(diskOk, diskFree)}</div></div>
      ${storeChoice}
    </div>
    ${memoryOk ? '' : alertBox('danger', esc(T('enable.memory_short')))}
    <div class="tq-card-actions">${btn(T('enable.go'), { act: 'enable', variant: 'primary' })}</div>
    <div data-role="enable-error"></div>
    <p class="tq-note">${esc(T('enable.note'))}</p></div>`;
}

function wireEnable() {
  const button = ctx.body.querySelector('[data-act="enable"]');
  button?.addEventListener('click', async () => {
    const store = ctx.body.querySelector('[data-role="store"]')?.value || null;
    button.setAttribute('disabled', '');
    ctx.body.querySelector('[data-role="enable-error"]').innerHTML = '';
    try {
      await screen.api.enable(store);
      await readStatus(true);
    } catch (err) {
      if (!screen.alive) return;
      button.removeAttribute('disabled');
      ctx.body.querySelector('[data-role="enable-error"]').innerHTML = alertBox('danger', errorHtml(err));
    }
  });
}

function startingHtml(s) {
  const step = s.state === 'starting' ? T(`step.${s.step || 'images'}`) : T(`state.${s.state}`);
  const first = s.state === 'starting' && (!s.step || s.step === 'images') ? `<p class="tq-note">${esc(T('enable.note'))}</p>` : '';
  return `<div class="section-card tq-card"><div class="tq-progress"><tf-spinner size="md"></tf-spinner><div><div class="tq-strong">${esc(T(`state.${s.state}`))}</div><div class="tq-muted">${esc(step)}</div></div></div>${first}</div>`;
}

function interruptedHtml(s) {
  const why = s.reason ? errorText({ reason: s.reason }) : T('state.interrupted');
  const detail = ctx.admin && s.admin?.detail ? `<details class="tq-tech"><summary>${esc(T('technical'))}</summary><pre>${esc(s.admin.detail)}</pre></details>` : '';
  const next = ctx.admin ? T('home.interrupted_admin') : T('home.interrupted_user');
  return `<div class="section-card tq-card">${alertBox('danger', `<div class="tq-strong">${esc(T('state.interrupted'))}</div><div>${esc(why)}</div><div class="tq-muted">${esc(next)}</div>${detail}`)}</div>`;
}

async function drawCollections() {
  const body = ctx.body;
  body.innerHTML = `${adminNotes()}${loading()}`;
  let list;
  try {
    list = await screen.api.collections();
  } catch (err) {
    if (screen.alive && !screen.page) body.innerHTML = alertBox('danger', errorHtml(err));
    return;
  }
  if (!screen.alive || screen.page) return;
  if (!list.length) {
    body.innerHTML = `${adminNotes()}<tf-empty-state icon="table" title="${attr(T('home.empty'))}" message="${attr(T('home.empty_hint'))}"></tf-empty-state>`;
    return;
  }
  body.innerHTML = `${adminNotes()}<tf-table variant="list" data-role="collections">
      <tf-column key="name" label="${attr(T('home.col_name'))}" renderer="html" fill></tf-column>
      <tf-column key="level" label="${attr(T('home.col_level'))}" renderer="html"></tf-column>
    </tf-table>`;
  const table = body.querySelector('[data-role="collections"]');
  table.rows = list.map((c) => ({
    id: c.collectionId,
    schema: c.schema,
    name: `<div class="tf-table__cell-title">${esc(c.name)}</div>${c.collectionId ? (c.description ? `<div class="tf-table__cell-sub">${esc(c.description)}</div>` : '') : `<div class="tf-table__cell-sub">${esc(T('home.no_collection'))}</div>`}`,
    level: `${c.personalData ? chip('warn', T('home.personal')) : ''} ${esc(c.collectionId ? levelName(c.level) : T('home.give_name'))}`,
  }));
  table.addEventListener('row-click', (e) => {
    const row = e.detail.row;
    if (row.id) go({ c: row.id });
    else collectionWindow(ctx, { schema: row.schema });
  });
}

/** What only an administrator is told on the home page: a lost list, tables with newer changes, a copy that failed. */
function adminNotes() {
  const a = screen.status?.admin;
  if (!a) return '';
  const notes = [];
  if (a.listLost) notes.push(alertBox('danger', `${esc(T('home.list_lost'))} <a href="${attr(hrefOf({ s: 'copies' }))}">${esc(T('home.to_copies'))}</a>`));
  if (a.newer?.length) notes.push(alertBox('info', `${esc(T('home.newer', { n: a.newer.length }))} <a href="${attr(hrefOf({ s: 'copies' }))}">${esc(T('home.to_copies'))}</a>`));
  if (a.copyReason) notes.push(alertBox('danger', `${esc(T('home.copy_failed'))} ${esc(errorText({ reason: a.copyReason }))}`));
  if (a.keptEarlier) notes.push(alertBox('info', esc(T('home.kept_earlier'))));
  return notes.join('');
}

export default TablesScreen;
