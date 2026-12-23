// ===== File: modules/prompts.js - the "Prompty" screen: texts for models, written once and used in many flows =====
//
// A plain list; each prompt has a page of its own (deep-linked in the hash) with its
// text, its history and a place to try it out. Every save is a new version. A text that
// was not saved is kept when the page is drawn again and asked about when it is left.
// An auditor reads the texts and their history; what writes or asks a model is left out.

import { ApiBinary } from '/js/protocol/api-binary-shim.js';
import { Router } from '/js/router.js';
import { byId, escapeAttr, escapeHtml, toast } from '/js/utils.js';
import { confirmDialog } from '/js/lib/confirm-dialog.js';
import { fieldNames } from '/js/lib/prompt-fields.js';
import { lockForReaders, readsOnly } from '/js/lib/read-only.js';
import { DRAFT, T, followsNewest, icon, placeNames, placesHtml, problem, promptName, showProblem, versionName, when, who, written } from './prompts/common.js';
import { drawHistory, firstPair } from './prompts/history.js';
import { drawTry, newTry, stopTry } from './prompts/try-out.js';
import '/js/components/tf-alert.js';
import '/js/components/tf-button.js';
import '/js/components/tf-chip.js';
import '/js/components/tf-empty-state.js';
import '/js/components/tf-input.js';
import '/js/components/tf-searchbox.js';
import '/js/components/tf-spinner.js';
import '/js/components/tf-table.js';
import '/js/components/tf-tabs.js';
import '/js/components/tf-textarea.js';

const TABS = ['text', 'history', 'try'];
const tabs = () => (readsOnly() ? TABS.filter((tab) => tab !== 'try') : TABS);
// The limits of the server (`dispatch/prompts.rs`).
const MAX = { name: 120, description: 500, note: 500, content: 100000 };

const state = {
  disposed: true,
  query: '',
  mayReadEvents: false,
  // The open prompt; `id` is null while a new one is being written. `draft` is
  // what the person typed, `texts` the versions already read, by version id.
  page: null,
};

const saved = ({ prompt, content }) => ({ name: prompt.name, description: prompt.description, content });

/** Whether the page holds something typed that exists nowhere else. */
function edited(page) {
  const base = page.prompt ? saved(page) : { name: '', description: '', content: '' };
  return Object.keys(base).some((key) => page.draft[key].trim() !== base[key].trim());
}

const address = (page) => (page.id ? { id: page.id, ...(page.tab !== 'text' && { tab: page.tab }) } : { id: 'new' });

function newPage(draft = {}) {
  return {
    id: null, tab: 'text', prompt: null, content: '', versions: [], uses: [], outdated: null, texts: new Map(),
    draft: { name: '', description: '', content: '', note: '', ...draft },
  };
}

/** Puts the prompt as the server holds it into `page`; an unsaved text stays. */
function take(page, { prompt, content, versions, uses }, keepDraft = false) {
  if (page.attempt) stopTry(page.attempt);
  Object.assign(page, { id: prompt.id, prompt, content, versions, uses, outdated: null, kept: null, pair: null, attempt: null });
  page.texts.set(prompt.versionId, saved(page));
  if (!keepDraft) page.draft = { ...saved(page), note: '' };
}

async function textOf(page, id) {
  if (id === DRAFT) return page.draft;
  if (!page.texts.has(id)) {
    const { version, content } = await ApiBinary.one('promptsVersionRequest', { id: page.id, versionId: id });
    page.texts.set(id, { name: version.name, description: version.description, content });
  }
  return page.texts.get(id);
}

function dropPage() {
  if (state.page?.attempt) stopTry(state.page.attempt);
  state.page = null;
}

async function mayDrop() {
  if (!state.page || !edited(state.page)) return true;
  const ok = await confirmDialog({ title: T('drop_title'), lead: T('drop_lead'), confirmLabel: T('drop') });
  if (ok) dropPage();
  return ok;
}

const PromptsScreen = {
  get title() { return T('title'); },
  render() {
    return `<div id="prm-root"><div class="prm-busy"><tf-spinner size="md"></tf-spinner></div></div>`;
  },
  async mount({ id, tab, copy } = {}) {
    state.disposed = false;
    ApiBinary.one('authMeRequest').then((me) => {
      state.mayReadEvents = ['events.read', 'events.read_all'].some((right) => me.orgPermissions?.includes(right));
    }).catch(() => { /* Without the rights only the way to Events is left out. */ });
    if (copy) await openCopy(copy);
    else if (id === 'new') openNew();
    else if (id) await openPrompt(id, tab);
    else await openList();
  },
  canUnmount: mayDrop,
  unmount() {
    state.disposed = true;
    if (state.page?.attempt) stopTry(state.page.attempt);
  },
};

// --- list -------------------------------------------------------------------------

async function openList() {
  dropPage();
  let prompts;
  try {
    prompts = await ApiBinary.list('promptsListRequest', { arrayKey: 'prompts' });
  } catch (err) {
    if (!state.disposed) drawFailure(problem(err), openList);
    return;
  }
  if (state.disposed || state.page) return;
  byId('prm-root').innerHTML = `
    <div class="page-header">
      <div>
        <h1>${icon('prompt')}${escapeHtml(T('title'))}</h1>
        <div class="sub">${escapeHtml(T('subtitle'))}</div>
      </div>
      <div class="actions" data-write><tf-button variant="primary" icon="plus" id="prm-new">${escapeHtml(T('new'))}</tf-button></div>
    </div>
    <div class="tf-toolbar prm-toolbar"><tf-searchbox id="prm-search" placeholder="${escapeAttr(T('search'))}" value="${escapeAttr(state.query)}"></tf-searchbox></div>
    <div id="prm-list"></div>`;
  byId('prm-new').addEventListener('click', openNew);
  byId('prm-search').addEventListener('search', (event) => {
    state.query = event.detail.value || '';
    drawRows(prompts);
  });
  drawRows(prompts);
}

function drawFailure(message, again) {
  byId('prm-root').innerHTML = `
    <tf-alert tone="danger" live inline-actions message="${escapeAttr(message)}">
      <div slot="actions"><tf-button variant="secondary" size="sm" id="prm-again">${escapeHtml(T('again'))}</tf-button></div>
    </tf-alert>`;
  byId('prm-again').addEventListener('click', again);
}

const cell = (main, sub) => `<div class="tf-table__cell-title">${escapeHtml(main)}</div>${sub ? `<div class="tf-table__cell-sub">${escapeHtml(sub)}</div>` : ''}`;

function drawRows(prompts) {
  const host = byId('prm-list');
  const query = state.query.trim().toLowerCase();
  const shown = prompts.filter((prompt) => [promptName(prompt), prompt.description].some((text) => text.toLowerCase().includes(query)));
  if (!shown.length) {
    host.innerHTML = `<tf-empty-state icon="prompt" title="${escapeAttr(T(prompts.length ? 'none_found' : 'empty'))}" message="${escapeAttr(prompts.length || readsOnly() ? '' : T('empty_hint'))}"></tf-empty-state>`;
    return;
  }
  host.innerHTML = `
    <tf-table id="prm-table">
      <tf-column key="name" label="${escapeAttr(T('col_name'))}" renderer="html" fill></tf-column>
      <tf-column key="version" label="${escapeAttr(T('col_version'))}" renderer="num"></tf-column>
      <tf-column key="changed" label="${escapeAttr(T('col_changed'))}" renderer="html"></tf-column>
      <tf-column key="used" label="${escapeAttr(T('col_used'))}" hide-below="720"></tf-column>
    </tf-table>`;
  const table = byId('prm-table');
  table.rows = shown.map((prompt) => ({
    id: prompt.id,
    name: cell(promptName(prompt), prompt.description),
    version: prompt.version,
    changed: cell(when(prompt.updatedAtEpoch), who(prompt.author)),
    used: prompt.usedIn ? T('used_in', { count: prompt.usedIn }) : T('not_used'),
  }));
  table.addEventListener('row-click', (event) => go({ id: event.detail.row.id }));
}

// --- one prompt -------------------------------------------------------------------

/** Moves within the screen: the address changes and Back leads here again. */
function go(params) {
  Router.pushParams(params);
  if (params?.id === 'new') openNew();
  else if (params?.id) openPrompt(params.id);
  else openList();
}

async function backToList() {
  if (await mayDrop()) go(null);
}

function openNew() {
  // A text typed before the page was drawn again (a change of language) is still here.
  if (state.page?.id !== null) state.page = newPage();
  Router.replaceParams({ id: 'new' });
  drawPage();
}

/** A new prompt that starts as the newest version of another one. */
async function openCopy(id) {
  try {
    const { prompt, content } = await ApiBinary.one('promptsGetRequest', { id });
    if (state.disposed) return;
    state.page = newPage({
      name: T('copy_name', { name: prompt.name }).slice(0, MAX.name),
      description: prompt.description,
      content,
      note: T('copy_note', { name: prompt.name, version: prompt.version }).slice(0, MAX.note),
    });
    Router.replaceParams({ id: 'new' });
    drawPage();
  } catch (err) {
    if (!state.disposed) drawFailure(problem(err), () => openCopy(id));
  }
}

async function openPrompt(id, tab = 'text') {
  const kept = state.page?.id === id && edited(state.page) ? state.page : null;
  const page = kept ?? newPage();
  page.tab = tabs().includes(tab) ? tab : 'text';
  state.page = page;
  try {
    const answer = await ApiBinary.one('promptsGetRequest', { id });
    if (state.disposed || state.page !== page) return;
    if (!kept || page.prompt.versionId === answer.prompt.versionId) take(page, answer, !!kept);
  } catch (err) {
    if (state.disposed || state.page !== page) return;
    state.page = null;
    drawFailure(problem(err), () => openPrompt(id, tab));
    return;
  }
  drawPage();
}

function drawPage() {
  const { page } = state;
  const { prompt } = page;
  byId('prm-root').innerHTML = `
    <tf-button variant="ghost" size="sm" icon="arrow-left" id="prm-back">${escapeHtml(T('back'))}</tf-button>
    <div class="page-header">
      <div>
        <h1>${icon('prompt')}${escapeHtml(prompt ? promptName(prompt) : T('new'))}</h1>
        <div class="sub">${escapeHtml(prompt ? `${versionName(prompt)}, ${when(prompt.updatedAtEpoch)}, ${who(prompt.author)}` : T('new_sub'))}</div>
      </div>
      ${prompt ? `<div class="actions" data-write>
        <tf-button variant="secondary" icon="copy" id="prm-copy">${escapeHtml(T('copy'))}</tf-button>
        <tf-button variant="danger" icon="trash" id="prm-delete">${escapeHtml(T('delete'))}</tf-button>
      </div>` : ''}
    </div>
    ${prompt ? `<tf-tabs variant="underline" value="${page.tab}" id="prm-tabs" class="prm-tabs">
      <tf-tab id="text" icon="edit">${escapeHtml(T('tab_text'))}</tf-tab>
      <tf-tab id="history" icon="history" count="${page.versions.length}">${escapeHtml(T('tab_history'))}</tf-tab>
      ${tabs().includes('try') ? `<tf-tab id="try" icon="play">${escapeHtml(T('tab_try'))}</tf-tab>` : ''}
    </tf-tabs>` : ''}
    ${page.kept ? `<tf-alert tone="warning" live class="prm-in-use" message="${escapeAttr(page.kept)}"></tf-alert>` : ''}
    <div id="prm-body"></div>`;
  byId('prm-back').addEventListener('click', backToList);
  byId('prm-copy')?.addEventListener('click', async () => {
    if (!await mayDrop()) return;
    Router.pushParams({ copy: prompt.id });
    openCopy(prompt.id);
  });
  byId('prm-delete')?.addEventListener('click', deletePrompt);
  byId('prm-tabs')?.addEventListener('change', (event) => {
    page.tab = event.detail.value;
    Router.replaceParams(address(page));
    drawTab();
  });
  drawTab();
}

function drawTab() {
  const { page } = state;
  // A fresh element each time, so what listened to the last one goes with it.
  const host = document.createElement('div');
  byId('prm-body').replaceChildren(host);
  page.edited = edited(page);
  const gone = (versions) => versions.includes(DRAFT) && !page.edited;
  if (page.tab === 'history') {
    if (!page.pair || gone(Object.values(page.pair))) page.pair = firstPair(page);
    drawHistory(host, page, { textOf: (id) => textOf(page, id), restore });
  } else if (page.tab === 'try') {
    if (!page.attempt || gone(page.attempt.versions)) {
      if (page.attempt) stopTry(page.attempt);
      page.attempt = newTry(page);
    }
    drawTry(host, page, { textOf: (id) => textOf(page, id), mayReadEvents: state.mayReadEvents });
  } else drawText(host);
}

// --- text -------------------------------------------------------------------------

function outdatedHtml({ outdated }) {
  if (!outdated) return '';
  return `
    <tf-alert tone="warning" live message="${escapeAttr(T('outdated', { version: outdated.version, written: written(outdated) }))}">
      <div slot="actions" class="prm-alert-actions">
        <tf-button variant="secondary" size="sm" icon="diff" id="prm-see-newer">${escapeHtml(T('outdated_compare'))}</tf-button>
        <tf-button variant="secondary" size="sm" id="prm-save-anyway">${escapeHtml(T('outdated_save'))}</tf-button>
      </div>
    </tf-alert>`;
}

function drawText(host) {
  const { page } = state;
  const { draft } = page;
  const affected = page.uses.filter(followsNewest);
  host.innerHTML = `
    <div class="prm-edit${page.id ? '' : ' prm-edit--new'}">
      <section class="card prm-card">
        <div id="prm-outdated">${outdatedHtml(page)}</div>
        <tf-input data-draft="name" maxlength="${MAX.name}" label="${escapeAttr(T('name'))}" value="${escapeAttr(draft.name)}"></tf-input>
        <tf-input data-draft="description" maxlength="${MAX.description}" label="${escapeAttr(T('description'))}" value="${escapeAttr(draft.description)}"></tf-input>
        <tf-textarea data-draft="content" class="prm-content" rows="12" autogrow maxlength="${MAX.content}" label="${escapeAttr(T('content'))}" value="${escapeAttr(draft.content)}"></tf-textarea>
        <div id="prm-fields" aria-live="polite"></div>
        ${page.id ? `<tf-input data-write data-draft="note" maxlength="${MAX.note}" label="${escapeAttr(T('note'))}" placeholder="${escapeAttr(T('note_placeholder'))}" value="${escapeAttr(draft.note)}"></tf-input>` : ''}
        ${affected.length ? `<tf-alert data-write tone="warning" message="${escapeAttr(T('changes_now', { places: placeNames(affected) }))}"></tf-alert>` : ''}
        <div class="prm-save" data-write><tf-button variant="primary" icon="save" id="prm-save">${escapeHtml(T(page.id ? 'save' : 'create'))}</tf-button></div>
      </section>
      ${page.id ? `<aside class="card prm-card">
        <h2 class="prm-heading">${escapeHtml(T('used_title'))}</h2>
        ${page.uses.length ? placesHtml(page.uses) : `<p class="prm-hint">${escapeHtml(T('used_nowhere'))}</p>`}
      </aside>` : ''}
    </div>`;
  const drawFields = () => {
    const names = fieldNames(draft.content);
    byId('prm-fields').innerHTML = names.length
      ? `<div class="prm-fields"><span>${escapeHtml(T('fields'))}</span>${names.map((name) => `<tf-chip variant="tag" size="sm" tone="info" label="${escapeAttr(name)}"></tf-chip>`).join('')}</div><p class="prm-hint">${escapeHtml(T('fields_hint'))}</p>`
      : `<p class="prm-hint">${escapeHtml(T('fields_none', { example: `{${T('field_example')}}` }))}</p>`;
  };
  const sync = () => byId('prm-save').toggleAttribute('disabled', !edited(page));
  host.addEventListener('input', ({ target }) => {
    const field = target.closest('[data-draft]');
    if (!field) return;
    draft[field.dataset.draft] = field.value;
    field.removeAttribute('error');
    if (field.dataset.draft === 'content') drawFields();
    sync();
  });
  byId('prm-save').addEventListener('click', () => save(page.prompt?.versionId));
  byId('prm-see-newer')?.addEventListener('click', compareWithNewer);
  byId('prm-save-anyway')?.addEventListener('click', () => save(page.outdated.id));
  drawFields();
  sync();
  lockForReaders(host);
}

/** Reads what somebody else saved meanwhile and shows it beside the text typed here. */
async function compareWithNewer() {
  const { page } = state;
  try {
    const answer = await ApiBinary.one('promptsGetRequest', { id: page.id });
    if (state.disposed || state.page !== page) return;
    take(page, answer, true);
    page.tab = 'history';
    Router.replaceParams(address(page));
    drawPage();
  } catch (err) {
    showProblem(err);
  }
}

async function save(baseVersionId) {
  const { page } = state;
  const { draft } = page;
  const needed = ['name', 'content', ...(page.id ? ['note'] : [])].filter((key) => !draft[key].trim());
  for (const key of needed) document.querySelector(`[data-draft="${key}"]`).setAttribute('error', T(`${key}_missing`));
  if (needed.length) {
    document.querySelector(`[data-draft="${needed[0]}"]`).focus();
    return;
  }
  const button = byId('prm-save');
  button.setAttribute('disabled', '');
  await write('promptsSaveRequest', { id: page.id, baseVersionId, ...draft });
  button.removeAttribute('disabled');
}

async function restore(version) {
  const { page } = state;
  const affected = page.uses.filter(followsNewest);
  const ok = await confirmDialog({
    title: T('restore_title', { version: version.version }),
    lead: [
      T('restore_lead'),
      edited(page) && T('restore_drops'),
      affected.length && T('changes_now', { places: placeNames(affected) }),
    ].filter(Boolean).join(' '),
    confirmLabel: T('restore'),
    variant: 'primary',
  });
  if (ok) await write('promptsRestoreRequest', { id: page.id, versionId: version.id, baseVersionId: page.prompt.versionId });
}

/** Sends a write; a new version opens on the page, one written meanwhile by somebody else is shown. */
async function write(kind, payload) {
  const { page } = state;
  try {
    const answer = await ApiBinary.action(kind, payload);
    if (state.disposed || state.page !== page) return;
    if (answer._variant === 'PromptsBody.OutdatedResponse') {
      page.outdated = answer.latest;
      page.tab = 'text';
      drawPage();
      return;
    }
    const now = answer.changedNow.length ? ` ${T('changed_now', { places: placeNames(answer.changedNow) })}` : '';
    toast(`${T('saved', { version: answer.version })}${now}`, 'success', now ? 9000 : 4000);
    const fresh = await ApiBinary.one('promptsGetRequest', { id: answer.id });
    if (state.disposed || state.page !== page) return;
    take(page, fresh);
    Router.replaceParams(address(page));
    drawPage();
  } catch (err) {
    showProblem(err);
  }
}

// --- delete -----------------------------------------------------------------------

async function deletePrompt() {
  const { page } = state;
  const refuse = (uses, unread) => {
    const kept = uses.length
      ? T('delete_in_use', { places: placeNames(uses) })
      : T('delete_unread', { places: placeNames(unread.map((place) => ({ place }))) });
    Object.assign(page, { uses, kept });
    drawPage();
  };
  if (page.uses.length) {
    refuse(page.uses);
    return;
  }
  const ok = await confirmDialog({
    title: T('delete_title', { name: page.prompt.name }),
    lead: T('delete_lead', { count: page.versions.length }),
    confirmLabel: T('delete'),
    confirmIcon: 'trash',
  });
  if (!ok) return;
  try {
    const { deleted, uses, unread } = await ApiBinary.action('promptsDeleteRequest', { id: page.id });
    if (state.disposed || state.page !== page) return;
    if (!deleted) {
      refuse(uses, unread);
      return;
    }
    toast(T('deleted', { name: page.prompt.name }), 'success');
    go(null);
  } catch (err) {
    showProblem(err);
  }
}

export default PromptsScreen;
