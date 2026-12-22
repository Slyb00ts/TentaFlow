// ============ File: index.js - Organization-scoped routes for the data catalog, registers and AI evidence. ============

import { Router } from '/js/router.js';
import { I18n } from '/js/i18n.js';
import { escapeHtml as e, toast } from '/js/utils.js';
import { tfConfirm } from '/js/components/tf-window.js';
import { holds, whileShown } from '/js/lib/session-rights.js';
import { init as loadManifest } from '/js/modules/catalog/manifest-store.js';
import LegalScreen from '../legal/index.js';
import { connectData } from './api.js';
import { banner, bindPage, btn, empty, href, message, on, opensHere, problem, refused, route, t } from './widgets.js';
import { showList } from './list.js';
import { showAsset } from './catalog.js';
import { showJob } from './jobs.js';
import { showRecord } from './records.js';
import { showPolicy } from './policy.js';

// [right, icon] in the order of the tabs: evidence, registers, documents, settings.
const sections = {
  jobs: ['compliance.jobs.read', 'brain'], missing: ['compliance.jobs.read', 'edit'],
  activity: ['compliance.activities.read', 'list'], breach: ['compliance.breaches.read', 'alert'],
  legal: ['legal.read', 'file-text'], policy: ['compliance.policy.manage', 'settings'],
};

export const availableSections = (me) => Object.keys(sections).filter((key) => holds(me, sections[key][0]));

function fromLink(catalog, params, allowed) {
  const tab = catalog ? 'catalog' : params.tab || allowed[0];
  const id = catalog ? params.assetId : ['jobs', 'missing'].includes(tab) ? params.taskId : params.entryId;
  // A topic's page names the rule it is about; the address holds what is needed to open it again.
  const release = tab === 'policy' && params.bus && params.topic
    ? { destination: 'bus', scope: params.bus, target: params.topic } : null;
  return { tab, id, version: params.versionId, attempt: params.attemptId, release, filter: {}, offset: 0 };
}

// Only a transition started in this view carries private search terms or scroll positions.
let transition;
let current;

async function navigate(view, state, stack) {
  if (view.signal.aborted) return;
  const target = route(state);
  const { screen } = target;
  const params = { orgId: view.orgId, ...target.params };
  const next = { params, state, stack, user: view.me.username };
  transition = next;
  try {
    return await Router.navigate(screen, params);
  } finally {
    if (transition === next) transition = null;
  }
}

/// Requests somebody waits minutes for, or whose answer is a file put together page by page.
const lasting = ['Export', 'Download', 'InstallDetector'];

function context(api, root, state, stack, signal) {
  const host = root.querySelector('[data-content]');
  const view = {
    ...api, state, host, signal, dirty: false, actions: root.querySelector('[data-page-actions]'),
    /// Each right this page was drawn by, with the answer it got.
    asked: new Map(),
    /// Reads again what the page tells of places outside the catalogue, whose rules are not among those rights.
    reread: null,
    waiting: 0,
    ask(right) {
      const held = holds(view.me, right);
      view.asked.set(right, held);
      return held;
    },
    can: (right) => view.ask(`compliance.${right}`),
    async send(action, fields) {
      const long = lasting.includes(action);
      view.waiting += long;
      try {
        return await api.send(action, fields, { signal });
      } finally {
        view.waiting -= long;
      }
    },
    go(tab, id, options = {}) {
      const { replace, ...values } = options;
      state.scroll = document.getElementById('main')?.scrollTop ?? 0;
      const next = { tab, id, filter: {}, offset: 0, ...values };
      return navigate(view, next, replace ? stack : [...stack.slice(-24), state]);
    },
    back() {
      const prior = stack.at(-1) || { tab: state.tab, id: state.mode === 'edit' ? state.id : undefined, filter: {}, offset: 0 };
      return navigate(view, prior, stack.slice(0, -1));
    },
    /// The list this entry belongs to, as the reader left it.
    toList() {
      const at = stack.findLastIndex((entry) => entry.tab === state.tab && !entry.id && !entry.mode);
      return navigate(view, stack[at] || { tab: state.tab, filter: {}, offset: 0 }, stack.slice(0, Math.max(at, 0)));
    },
    /// Names the open entry in the path above it.
    entitle(name) {
      const item = document.createElement('tf-breadcrumb-item');
      item.setAttribute('current', '');
      item.textContent = state.mode ? `${name} (${t(state.mode === 'edit' ? 'editing' : 'creating')})` : name;
      // The path redraws when an item is exchanged, not when one is reworded.
      root.querySelector('tf-breadcrumb-item[current]')?.replaceWith(item);
    },
    async saved(id, tab = state.tab) {
      view.dirty = false;
      toast(t('saved'), 'success');
      const history = stack.at(-1)?.id === id && id ? stack.slice(0, -1) : stack;
      await navigate(view, { tab, id, filter: {}, offset: 0 }, history);
    },
  };
  bindPage(host, view.go);
  const changed = () => {
    if (host.querySelector('[data-editing]')) view.dirty = true;
  };
  host.addEventListener('input', changed);
  host.addEventListener('change', changed);
  return view;
}

const mayLeave = () => !current?.view?.dirty
  || tfConfirm({ title: t('discard'), message: t('unsaved'), confirmLabel: t('discard_action'), danger: true });

/// Something on the page would be lost: a form, a filter being put together or a long request.
const busy = (view) => view.dirty || view.waiting > 0 || !!view.host.querySelector('.dg-filters:not([hidden])');

/// What was picked from a list goes by its name, which may be one the reader sees no more.
const withoutPicked = ({ names, filter = {}, ...entry }) => ({
  ...entry, filter: Object.fromEntries(Object.entries(filter).filter(([key]) => !names?.[key])),
});

/// Several changes made one after another are followed by one reading.
const SETTLE = 300;
function rereadSoon(view) {
  view.rereading ??= setTimeout(() => {
    view.rereading = null;
    if (!view.signal.aborted) view.reread?.();
  }, SETTLE);
}

/// Follows a change of the reader's rights on the open page. What was read under a right
/// that is gone leaves the page at once, with the form it was in; a new right waits until
/// nothing on the page would be lost.
function followRights(root, view, stack, tabs, me) {
  const withdrawn = me.orgId !== view.orgId || [...view.asked].some(([right, held]) => held && !holds(me, right));
  const changed = withdrawn || [...view.asked].some(([right, held]) => held !== holds(me, right))
    || (tabs && String(tabs) !== String(availableSections(me)));
  view.me = me;
  root.querySelector('[data-rights]')?.remove();
  if (!changed) {
    rereadSoon(view);
    return;
  }
  const { state } = view;
  state.tab ??= availableSections(me)[0];
  state.scroll = document.getElementById('main')?.scrollTop ?? 0;
  const again = (next, history) => {
    view.dirty = false;
    return navigate(view, next, history);
  };
  if (!withdrawn && busy(view)) {
    rereadSoon(view);
    view.host.insertAdjacentHTML('beforebegin', `<div data-rights>${banner(t('rights_changed'), btn('refresh', 'follow-rights'), 'info')}</div>`);
    on(root, 'follow-rights', async () => {
      if (await mayLeave()) await again(state, stack);
    });
    return;
  }
  if (!withdrawn) {
    again(state, stack);
    return;
  }
  if (view.dirty || me.orgId === view.orgId) toast(t(view.dirty ? 'rights_withdrawn_unsaved' : 'rights_withdrawn'), 'warn', 9000);
  const history = stack.map(withoutPicked);
  // A form gives way to what it was opened from, as on Cancel.
  const before = state.mode && (history.pop() ?? { tab: state.tab, id: state.mode === 'edit' ? state.id : undefined, filter: {}, offset: 0 });
  again(before || withoutPicked(state), history);
}

/// Tasks waiting for a purpose are the one queue a reader should see from every
/// tab. The number is an extra: without it the open page is still complete.
async function countMissing(view, tab) {
  const total = await view.send('ListTasks', { missing: true, limit: 1 }).then((page) => Number(page.total), () => 0);
  if (view.signal.aborted || !total) return;
  tab.setAttribute('count-tone', 'warn');
  tab.setAttribute('count', String(total));
}

function listHead(title, tab, allowed) {
  return `<header class="dg-header"><div><h1>${e(t(title))}</h1>${tab ? `<p>${e(t(tab + '_intro'))}</p>` : ''}</div>
      <div class="dg-actions" data-page-actions></div></header>
    ${allowed?.length ? `<tf-tabs value="${tab && 'dg-' + tab}" variant="underline" scroll-align="center" scroll-arrows>${
      allowed.map((key) => `<tf-tab id="dg-${key}" icon="${sections[key][1]}" label="${e(t(key))}"></tf-tab>`).join('')
    }</tf-tabs>` : ''}`;
}

function entryHead(title, tab, catalog) {
  return `<nav class="dg-trail">${btn('back', 'back', 'secondary', 'icon="arrow-left"')}<tf-breadcrumb>
      <tf-breadcrumb-item href="${e(href({ tab }))}">${e(t(title))}</tf-breadcrumb-item>
      ${catalog ? '' : `<tf-breadcrumb-item href="${e(href({ tab }))}">${e(t(tab))}</tf-breadcrumb-item>`}
      <tf-breadcrumb-item current>${e(I18n.t('common.loading'))}</tf-breadcrumb-item></tf-breadcrumb></nav>`;
}

/// A page that cannot be shown says so calmly and leads on to one that can.
function showRefusal(host, error, { view, allowed, retry }) {
  const denied = refused(error);
  const { tab, id } = view?.state ?? {};
  const [name, onward] = id && allowed.includes(tab) ? [t('to_list'), () => view.toList()]
    : view && allowed.length ? [t('open_section', { name: t(allowed[0]) }), () => navigate(view, { tab: allowed[0], filter: {}, offset: 0 }, [])]
      : [I18n.t('nav.apps_home'), () => Router.navigate('apps-home')];
  host.innerHTML = `<section class="dg-card">${empty(denied ? 'lock' : 'alert', t(denied ? 'denied_title' : 'view_failed'), denied ? t('denied_hint') : problem(error),
    `<tf-button variant="secondary" size="sm" data-action="onward" label="${e(name)}"></tf-button>` + btn('retry', 'retry', 'ghost'))}</section>`;
  if (id) view.entitle(t(denied ? 'denied_title' : 'view_failed'));
  on(host, 'onward', onward);
  on(host, 'retry', retry);
}

async function mount(catalog, params) {
  const root = document.getElementById('dg-view');
  const controller = new AbortController();
  const { signal } = controller;
  const instance = { controller };
  current = instance;
  const next = transition?.params === params ? transition : null;
  transition = null;
  const open = (values) => Router.navigate(catalog ? 'data-catalog' : 'data-protection', values);
  let allowed = [];
  let listed = false;
  let retry = () => open(params);
  try {
    const [api] = await Promise.all([connectData(), loadManifest()]);
    signal.throwIfAborted();
    whileShown(root, api.me, null, (me) => {
      if (instance.view) followRights(root, instance.view, next?.stack ?? [], listed && allowed, me);
      else retry();
    });
    if (!api.orgId) throw new Error(t('select_org'));
    if ((params.orgId && params.orgId !== api.orgId) || (next && api.me.username !== next.user)) {
      // The address names an entry of the other organization; only the section is common.
      retry = () => open(catalog ? {} : { tab: params.tab });
      throw new Error(t('session_changed'));
    }
    allowed = catalog ? (api.can('catalog.read') ? ['catalog'] : []) : availableSections(api.me);
    const state = next?.state ?? fromLink(catalog, params, allowed);
    const { tab, mode, id } = state;
    const permitted = allowed.includes(tab);
    const entry = permitted && (id || mode);
    listed = !catalog && !entry;
    const stack = next?.stack ?? [];
    const title = catalog ? 'catalog' : 'protection';
    root.innerHTML = (entry ? entryHead(title, tab, catalog) : listHead(title, permitted ? tab : '', catalog ? null : allowed))
      + `<div data-content>${message(I18n.t('common.loading'))}</div>`;
    const view = context(api, root, state, stack, signal);
    instance.view = view;
    if (catalog) view.can('catalog.read');
    else if (sections[tab]) view.ask(sections[tab][0]);
    on(root, 'back', () => view.back());
    root.querySelector('tf-breadcrumb')?.addEventListener('click', (event) => {
      if (!event.target.closest('a') || !opensHere(event)) return;
      event.preventDefault();
      view.toList();
    });
    const tabs = root.querySelector('tf-tabs');
    tabs?.addEventListener('change', async (event) => {
      if (event.target !== tabs) return;
      const key = event.detail.value.slice(3);
      if (allowed.includes(key)) await navigate(view, { tab: key, filter: {}, offset: 0 }, []);
      if (!signal.aborted) tabs.value = permitted ? 'dg-' + tab : '';
    });
    if (!permitted) throw new Error(t('denied'));
    if (tab === 'legal') {
      instance.legal = true;
      view.ask('legal.write');
      view.host.innerHTML = LegalScreen.render();
      await LegalScreen.mount();
    } else if (tab === 'policy') await showPolicy(view);
    else if (!id && !mode) await showList(view);
    else if (catalog) await showAsset(view);
    else if (tab === 'jobs' || tab === 'missing') await showJob(view);
    else await showRecord(view);
    signal.throwIfAborted();
    const main = document.getElementById('main');
    if (main && state.scroll !== null) main.scrollTop = state.scroll || 0;
    const waiting = root.querySelector('#dg-missing');
    if (waiting) countMissing(view, waiting);
  } catch (error) {
    if (signal.aborted) return;
    showRefusal(root.querySelector('[data-content]') || root, error, { view: instance.view, allowed, retry });
  }
}

function screen(catalog) {
  return {
    get title() { return t(catalog ? 'catalog' : 'protection'); },
    render: () => `<div class="dg-view" id="dg-view">${message(I18n.t('common.loading'))}</div>`,
    mount: (params) => mount(catalog, params),
    canUnmount: async () => mayLeave(),
    unmount() {
      current?.controller.abort();
      if (current?.legal) LegalScreen.unmount();
      current = null;
    },
  };
}

export const ProtectionScreen = screen(false);
export const DataCatalogScreen = screen(true);
