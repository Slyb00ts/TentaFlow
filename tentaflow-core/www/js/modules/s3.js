// ===== File: modules/s3.js - "Magazyn danych": buckets, files, access, protection and keys of one S3 store =====
//
// The shell: which instance is open, which view the address names, the frame
// every view is drawn in (crumbs, title, tabs, body) and the transfers that
// run in the background. Each view is a file of its own under `s3/`: a
// function `(ctx, view) => ({ start, refresh?, stop?, unsaved?, reader? })`.

import { ApiBinary } from '/js/protocol/api-binary-shim.js';
import { escapeHtml, escapeAttr, toast, uuidFromBytes } from '/js/utils.js';
import { I18n } from '/js/i18n.js';
import { Router } from '/js/router.js';
import { patchHtml } from '/js/lib/dom-patch.js';
import { createRefresher } from '/js/lib/refresh.js';
import { confirmDialog } from '/js/lib/confirm-dialog.js';
import { whileShown } from '/js/lib/session-rights.js';
import { createApi, readDirectory, readProjects } from '/js/modules/s3/api.js';
import { errorText, isClosed, isGone, reasonCode, viewerIsAdmin, viewerRunsPlatform } from '/js/modules/s3/errors.js';
import { T } from '/js/modules/s3/format.js';
import { ADMIN_TABS, TABS, parseRoute, routeParams, href } from '/js/modules/s3/routes.js';
import { createUploads } from '/js/modules/s3/uploads.js';
import { btn, closeWindows, common, emptyState, errorBox, ico, loading, windowWorks } from '/js/modules/s3/ui.js';
import { bucketsPage } from '/js/modules/s3/buckets.js';
import { bucketPage } from '/js/modules/s3/bucket-page.js';
import { filePage } from '/js/modules/s3/file-page.js';
import { keysPage } from '/js/modules/s3/keys.js';
import { keyPage } from '/js/modules/s3/key-page.js';
import { nodesPage } from '/js/modules/s3/nodes.js';
import { occupancyPage } from '/js/modules/s3/occupancy.js';
import { searchPage } from '/js/modules/s3/search.js';
import { unitsPage } from '/js/modules/s3/units.js';
import '/js/components/tf-breadcrumb.js';
import '/js/components/tf-select.js';
import '/js/components/tf-tabs.js';
import '/js/components/tf-table.js';

const PACKAGE_ID = 's3';
const REFRESH_MS = 15_000;
/** Several changes of rights made one after another are followed by one reading. */
const SETTLE_MS = 300;
/** What a page does to the screen. A page that was left does none of it: its late answers belong to nobody. */
const ON_SCREEN = new Set(['frame', 'mainFrame', 'draw', 'redraw', 'busy', 'notice', 'refused', 'failed', 'lost', 'closeWindows', 'reload', 'go', 'address']);

const uploads = createUploads({
  presign: async (item, fields) => (await createApi(item.instanceId).presign(item.bucket, item.key, fields)).links,
  /**
   * What stands under that name. A deleted file leaves the name free, and its versions stay. Somebody who may only
   * write is not told, which is not the same as "nothing".
   */
  async head(item) {
    try {
      const { entry } = await createApi(item.instanceId).head(item.bucket, item.key);
      if (entry.deleted) return null;
      return { versionId: entry.versionId, etag: entry.etag, when: Number(entry.modifiedAtMs), size: Number(entry.size), by: entry.byName || '' };
    } catch (err) {
      const code = reasonCode(err);
      if (code === 'no_such_key' || code === 'object_deleted') return null;
      if (code === 'access_denied') return { hidden: true };
      throw err;
    }
  },
});

// The browser asks in its own words before a transfer is cut off by closing the tab.
const keepOpen = (e) => { e.preventDefault(); e.returnValue = ''; };
let guarded = false;
uploads.subscribe(() => {
  const busy = uploads.active().length > 0;
  if (busy === guarded) return;
  guarded = busy;
  if (busy) window.addEventListener('beforeunload', keepOpen);
  else window.removeEventListener('beforeunload', keepOpen);
});
let shell = null;

// A transfer is made with the rights of the person who started it, and what is on the screen or in a window is theirs too.
ApiBinary.onSessionChange(() => {
  uploads.cancelAll();
  shell?.clear();
  shell = null;
});

async function instances() {
  const apps = await ApiBinary.list('appsListRequest', { arrayKey: 'apps' });
  return apps.filter((a) => a.packageId === PACKAGE_ID && a.addonId)
    .map((a) => ({ id: String(a.addonId), title: String((a.titleKey && I18n.t(a.titleKey)) || a.title || a.addonId), enabled: a.enabled !== false }));
}

const titleHtml = () => `${ico('database')} ${escapeHtml(T('title'))}`;

/** No instance is open: the address names one that is gone, or there are several to choose from. */
function drawChoice(root, all, unknown) {
  const open = all.filter((a) => a.enabled);
  const why = unknown ? T('instance.unknown') : open.length ? T('instance.pick') : T(all.length ? 'instance.off' : 'instance.none');
  root.innerHTML = `<div class="page-header"><div><h1>${titleHtml()}</h1></div></div>
    <div class="section-card">${open.length
    ? `<p class="s3p-text">${escapeHtml(why)}</p><div class="s3p-list">${open.map((a) => `<a class="s3p-item" href="${escapeAttr(href({ instance: a.id }))}"><span class="s3p-main"><span class="s3p-name">${escapeHtml(a.title)}</span></span>${ico('chevron-right')}</a>`).join('')}</div>`
    : emptyState('database', T('title'), why, btn(T('instance.apps'), { act: 'apps' }))}</div>`;
  root.querySelector('[data-act="apps"]')?.addEventListener('click', () => Router.navigate('apps-home'));
}

const FRAME = `<div data-f="crumbs"></div>
  <div class="page-header"><div><h1 data-f="title" tabindex="-1"></h1><div class="sub" data-f="sub"></div></div><div class="actions" data-f="actions"></div></div>
  <div class="tb-panel"><div data-f="tabs"></div><div data-f="notice"></div><div class="tb-overview" data-f="body"></div></div>`;

function createShell(root, instance, all) {
  root.innerHTML = FRAME;
  const at = (name) => root.querySelector(`[data-f="${name}"]`);
  const api = createApi(instance.id);
  const self = { view: null, page: null, alive: true, shown: 0, admin: false };
  const shared = new Map();
  const once = (key, read) => {
    if (!shared.has(key)) shared.set(key, read().catch((err) => { shared.delete(key); throw err; }));
    return shared.get(key);
  };

  /** What the server said this person may see and do is asked for again. */
  function forget() {
    shared.clear();
    ctx.buckets.clear();
  }

  function drawTabs(tabs, active) {
    const host = at('tabs');
    const html = tabs ? `<tf-tabs variant="underline" value="${escapeAttr(active)}">${tabs.map(([id, label]) => `<tf-tab id="${id}">${escapeHtml(label)}</tf-tab>`).join('')}</tf-tabs>` : '';
    // The strip itself stays when only the choice changes: the arrow keys keep their focus.
    const key = JSON.stringify(tabs);
    if (host.__key === key && tabs) {
      const strip = host.querySelector('tf-tabs');
      if (strip.value !== active) strip.value = active;
      return;
    }
    host.__key = key;
    host.innerHTML = html;
    host.querySelector('tf-tabs')?.addEventListener('change', (e) => {
      const id = e.detail?.value;
      if (!id || id === (self.view.bucket ? self.view.section : self.view.tab)) return;
      go(self.view.bucket ? { bucket: self.view.bucket, section: id } : { tab: id }).then((moved) => { if (!moved) drawTabs(self.tabs, self.active); });
    });
  }

  const ctx = {
    api,
    uploads,
    instance,
    root,
    body: at('body'),
    /** The store as an administrator sees it, `admin: false` for anybody else; read anew by `store(true)`. */
    async store(fresh = false) {
      if (fresh) shared.delete('store');
      return once('store', async () => {
        const [overview, me] = await Promise.all([api.overview(), ctx.me().catch(() => null)]);
        // A list the server refuses is not asked for: a refusal is a line in the log.
        const mine = overview.administers ? await api.hosts() : null;
        self.admin = mine !== null;
        viewerIsAdmin(self.admin);
        viewerRunsPlatform(Boolean(me?.platform));
        return { admin: self.admin, platform: Boolean(me?.platform), hosts: [], candidates: [], manage: false, ...mine, addresses: overview.addresses, pathStyle: overview.pathStyle };
      });
    },
    /** The account with its rights outside this store. */
    account: () => once('account', () => ApiBinary.one('authMeRequest')),
    me: () => once('me', async () => {
      const me = await ctx.account();
      // An administrator of the platform also opens Mesh, where a silent node is looked at.
      return { id: uuidFromBytes(me.userId), login: me.username, platform: String(me.role || '').toLowerCase() === 'admin' };
    }),
    directory: () => once('directory', async () => readDirectory((await ctx.me().catch(() => null))?.platform)),
    projects: () => once('projects', readProjects),
    /** Buckets opened before, so that a move between their tabs draws at once. */
    buckets: new Map(),
    /** Set while a window shows what cannot be shown again; asks before the page is left. */
    holds: null,
    /** "Pokaż usunięte" stays on from folder to folder. */
    showDeleted: false,
    href: (view) => href({ instance: instance.id, ...view }),
    go,
    /** What stands around the body. `crumbs`: `[[label, view], ..., [label]]`, none on the two main tabs. */
    frame({ crumbs = null, title, sub = '', actions = '', tabs = null, active = '' }) {
      patchHtml(at('crumbs'), crumbs ? `<tf-breadcrumb class="tb-crumbs"><tf-breadcrumb-item href="${escapeAttr(ctx.href({}))}">${escapeHtml(T('title'))}</tf-breadcrumb-item>${crumbs.map(([label, view]) => `<tf-breadcrumb-item${view ? ` href="${escapeAttr(ctx.href(view))}"` : ' current'}>${escapeHtml(label)}</tf-breadcrumb-item>`).join('')}</tf-breadcrumb>` : '');
      patchHtml(at('title'), title);
      patchHtml(at('sub'), sub);
      patchHtml(at('actions'), actions);
      self.tabs = tabs;
      self.active = active;
      drawTabs(tabs, active);
    },
    /** The frame of the main tabs; the nodes are shown to whoever the server told of them. */
    mainFrame(tab, actions = '') {
      const open = all.filter((a) => a.enabled || a.id === instance.id);
      const name = open.length > 1
        ? `<tf-select data-role="instance" aria-label="${escapeAttr(T('instance.label'))}" value="${escapeAttr(instance.id)}">${open.map((a) => `<option value="${escapeAttr(a.id)}"${a.id === instance.id ? ' selected' : ''}>${escapeHtml(a.title)}</option>`).join('')}</tf-select>`
        : instance.title === T('title') ? '' : escapeHtml(instance.title);
      ctx.frame({ title: titleHtml(), sub: name, actions, tabs: TABS.filter((id) => !ADMIN_TABS.includes(id) || self.admin || tab === id).map((id) => [id, T(`tab.${id}`)]), active: tab });
    },
    /** Writes the address of what the open view shows by now; the view stays as it is. */
    address(next) {
      self.view = parseRoute(routeParams({ instance: instance.id, ...next }));
      Router.replaceParams(routeParams(self.view));
    },
    /** Draws the open view from the start, as after a reload. */
    reload() { show(self.view); },
    /** Forgets what the body shows: the next `draw` writes it anew. */
    redraw() { self.drawn = null; },
    /** One message above the body; `null` takes it away. */
    notice(html) { self.unread = false; patchHtml(at('notice'), html || ''); },
    refused(err) { ctx.notice(err ? errorBox(err) : ''); },
    /**
     * Reads an open view again and answers whether it could. A refusal stands above what was read before, and goes
     * when a reading works again; the word of anything else said there is not touched.
     */
    async reread(load) {
      const mine = self.shown;
      const here = () => self.alive && mine === self.shown;
      try {
        await load();
        if (here() && self.unread) ctx.notice('');
        return true;
      } catch (err) {
        if (!here() || ctx.lost(err)) return false;
        ctx.refused(err);
        self.unread = true;
        return false;
      }
    },
    /** The whole body is a refusal: nothing of the view could be read. */
    failed(err) {
      self.drawn = null;
      ctx.draw('failed', `<div class="section-card">${errorBox(err, btn(T('common.retry'), { act: 'retry', size: 'sm', icon: 'refresh' }))}</div>`);
    },
    /**
     * What to do when a later reading of an open view is refused. If the view is closed to this person now, it starts
     * over with nothing kept, so it shows what its link would. Answers whether it did.
     */
    lost(err) {
      if (!isClosed(err)) return false;
      // The person's own deletion makes things go too: its window, or a new secret, leads on from this page when it is done.
      if (isGone(err) && (ctx.holds || windowWorks())) return false;
      forget();
      show(self.view);
      ctx.closeWindows();
      return true;
    },
    /** A secret that cannot be shown again stays: it is the person's own, whatever the page behind it was. */
    closeWindows() { if (!ctx.holds) closeWindows(); },
    said(message) { toast(message, 'success'); },
    busy() { ctx.draw('busy', loading()); },
    /**
     * Writes the body unless it already shows `key`, and answers whether it did: a
     * view attaches its handlers then, and later only patches the parts that change.
     */
    draw(key, html) {
      if (self.drawn === key) return false;
      self.drawn = key;
      at('body').innerHTML = typeof html === 'function' ? html() : html;
      return true;
    },
  };

  /** Moves to another view; answers whether it did (unsaved changes ask first). */
  async function go(next, { replace = false } = {}) {
    const view = parseRoute(routeParams({ instance: instance.id, ...next }));
    if (self.view && href(view) === href(self.view)) return true;
    if (!(await mayLeave())) return false;
    if (!self.alive) return false;
    Router[replace ? 'replaceParams' : 'pushParams'](routeParams(view));
    show(view);
    return true;
  }

  async function mayLeave() {
    if (ctx.holds && !(await ctx.holds())) return false;
    if (!self.page?.unsaved?.()) return true;
    const leave = await confirmDialog({ title: T('leave.title'), lead: T('leave.unsaved'), confirmLabel: T('leave.drop'), cancelLabel: T('leave.stay'), variant: 'danger' });
    if (leave) self.page = { ...self.page, unsaved: null };
    return leave;
  }

  /** The context of one page: it stops reaching the screen when another page takes its place. */
  const contextOf = (current) => new Proxy(ctx, { get: (all, name) => (ON_SCREEN.has(name) && !current() ? () => false : all[name]) });

  function show(view) {
    const moved = self.view && !(self.view.bucket && self.view.bucket === view.bucket && self.view.section !== view.section);
    self.page?.stop?.();
    self.view = view;
    self.drawn = null;
    ctx.notice('');
    const make = view.make ? unitsPage : view.access ? keyPage : view.tab === 'keys' ? keysPage : view.tab === 'nodes' ? nodesPage : view.tab === 'occupancy' ? occupancyPage : view.tab === 'search' ? searchPage : !view.bucket ? bucketsPage : view.key ? filePage : bucketPage;
    self.shown += 1;
    const mine = self.shown;
    self.page = make(contextOf(() => self.alive && mine === self.shown), view);
    self.page.start();
    // A reader of the screen hears where they are; a click on a tab stays on the tab.
    if (moved && view.bucket) at('title').focus({ preventScroll: true });
  }

  let settling = null;
  whileShown(at('body'), null, null, (me) => {
    forget();
    // A change inside an application does not name the account, and a closed session has none: it is read again with the view.
    if (me?.userId) shared.set('account', Promise.resolve(me));
    if (me) self.page?.reader?.(me);
    settling ??= setTimeout(() => {
      settling = null;
      if (self.alive) self.page?.refresh?.();
    }, SETTLE_MS);
  });

  root.addEventListener('click', (e) => {
    const path = e.composedPath();
    if (path.some((n) => n.dataset?.act === 'retry')) { forget(); show(self.view); return; }
    if (path.some((n) => ['TF-BUTTON', 'TF-TOGGLE', 'TF-CHECKBOX'].includes(n.tagName))) return;
    // Every way to another view is a real link; a row of a table is the link of its name.
    const isLink = (n) => n.tagName === 'A' && n.getAttribute('href')?.startsWith('#/s3');
    const link = path.find(isLink);
    if (link && (e.ctrlKey || e.metaKey || e.shiftKey || e.altKey)) return;
    const target = link || path.find((n) => n.tagName === 'TR')?.querySelector('a[href^="#/s3"]');
    if (!target) return;
    e.preventDefault();
    const params = Object.fromEntries(new URLSearchParams(target.getAttribute('href').split('?')[1]));
    go(parseRoute(params));
  });
  root.addEventListener('change', (e) => {
    const picker = e.target.closest?.('[data-role="instance"]');
    if (picker && e.detail?.value && e.detail.value !== instance.id) Router.navigate('s3', { instance: e.detail.value });
  });

  const refresher = createRefresher({ run: async () => { await self.page?.refresh?.(); }, intervalMs: REFRESH_MS });
  function stop() {
    self.alive = false;
    clearTimeout(settling);
    refresher.dispose();
    self.page?.stop?.();
  }
  return {
    show,
    start() { refresher.start(); },
    mayLeave,
    stop,
    /** The session is over: nothing of it stays, not even behind the login page. */
    clear() {
      stop();
      closeWindows();
      root.replaceChildren();
    },
  };
}

const S3Screen = {
  get title() { return T('title'); },

  render() { return `<div id="s3-root" class="tb-root s3-root s3p">${loading()}</div>`; },

  async mount(params = {}) {
    const view = parseRoute(params);
    const root = document.getElementById('s3-root');
    let all;
    try {
      all = await instances();
    } catch (err) {
      root.innerHTML = `<div class="page-header"><div><h1>${titleHtml()}</h1></div></div>${emptyState('alert', T('title'), errorText(err), btn(T('common.retry'), { act: 'again' }))}`;
      root.querySelector('[data-act="again"]').addEventListener('click', () => Router.navigate('s3', Router.currentParams()));
      return;
    }
    // The reader may have moved on while the list was on its way.
    if (!root.isConnected) return;
    // A named store that is gone is never answered with another one's files.
    const enabled = all.filter((a) => a.enabled);
    const instance = view.instance ? all.find((a) => a.id === view.instance) : enabled.length === 1 ? enabled[0] : null;
    if (!instance) { drawChoice(root, all, Boolean(view.instance)); return; }
    shell = createShell(root, instance, all);
    shell.show({ ...view, instance: instance.id });
    shell.start();
  },

  unmount() {
    shell?.stop();
    shell = null;
  },

  async canUnmount(next) {
    if (shell && !(await shell.mayLeave())) return false;
    // Another view of this screen keeps the transfers; any other screen has no place to show them.
    if (next === 's3' || !uploads.active().length) return true;
    const leave = await confirmDialog({
      title: T('leave.title'), lead: T('leave.uploads', { n: uploads.active().length }), confirmLabel: T('leave.stop_uploads'), cancelLabel: T('leave.stay'), variant: 'danger',
    });
    if (leave) uploads.cancelAll();
    return leave;
  },
};

export default S3Screen;
