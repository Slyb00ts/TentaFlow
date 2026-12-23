// ===== File: modules/models.js - the "Modele" screen: every model there is, and what happened to each =====
//
// A plain list; a model has a page of its own (`models/page.js`, deep-linked in the hash) that opens
// at the version in use. There is nothing to fill in here: the program keeps the history by itself.

import { ApiBinary } from '/js/protocol/api-binary-shim.js';
import { Router } from '/js/router.js';
import { byId, escapeAttr, escapeHtml } from '/js/utils.js';
import { holds } from '/js/lib/session-rights.js';
import { when } from '/js/lib/who-when.js';
import { cell, drawModel, icon, stateChip } from './models/page.js';
import { T } from './models/results.js';
import { origin, person, shownVersion } from './models/story.js';
import '/js/components/tf-alert.js';
import '/js/components/tf-button.js';
import '/js/components/tf-empty-state.js';
import '/js/components/tf-searchbox.js';
import '/js/components/tf-spinner.js';
import '/js/components/tf-table.js';

const state = {
  // Grows with every move, so an answer that comes after the person went on is dropped.
  turn: 0,
  query: '',
};

const ModelsScreen = {
  get title() { return T('title'); },
  render() {
    return `<div id="mod-root"><div class="mod-busy"><tf-spinner size="md"></tf-spinner></div></div>`;
  },
  async mount(params = {}) {
    if (params.id) await openModel(params);
    else await openList();
  },
  unmount() { state.turn += 1; },
};

/** Moves within the screen: the address changes and Back leads here again. */
function go(params) {
  Router.pushParams(params);
  if (params) openModel(params);
  else openList();
}

/** Asks the server; what went wrong is said on the page. `null` when there is nothing to draw. */
async function read(again, ...request) {
  const turn = ++state.turn;
  try {
    const answer = await ApiBinary.one(...request);
    return turn === state.turn ? answer : null;
  } catch (err) {
    if (turn === state.turn) drawFailure(err, again);
    return null;
  }
}

function drawFailure(err, again) {
  const known = { NotFound: 'gone', PolicyDenied: 'denied' }[err.code];
  byId('mod-root').innerHTML = `
    <tf-alert tone="danger" live inline-actions message="${escapeAttr(known ? T(known) : T('error', { message: err.message }))}">
      <div slot="actions"><tf-button variant="secondary" size="sm" id="mod-again">${escapeHtml(T('again'))}</tf-button></div>
    </tf-alert>`;
  byId('mod-again').addEventListener('click', again);
}

// --- list -------------------------------------------------------------------------

async function openList() {
  const answer = await read(openList, 'modelRegisterListRequest');
  if (!answer) return;
  const { models } = answer;
  byId('mod-root').innerHTML = `
    <div class="page-header">
      <div>
        <h1>${icon}${escapeHtml(T('title'))}</h1>
        <div class="sub">${escapeHtml(T('subtitle'))}</div>
      </div>
    </div>
    ${models.length ? `<div class="tf-toolbar mod-toolbar"><tf-searchbox id="mod-search" placeholder="${escapeAttr(T('search'))}" value="${escapeAttr(state.query)}"></tf-searchbox></div>` : ''}
    <div id="mod-list"></div>`;
  byId('mod-search')?.addEventListener('search', (event) => {
    state.query = event.detail.value || '';
    drawRows(models);
  });
  drawRows(models);
}

function drawRows(models) {
  const host = byId('mod-list');
  const query = state.query.trim().toLowerCase();
  const shown = models.filter((model) => [model.name, origin(model)].some((text) => text.toLowerCase().includes(query)));
  if (!shown.length) {
    host.innerHTML = `<tf-empty-state icon="model" title="${escapeAttr(T(models.length ? 'none_found' : 'empty'))}" message="${escapeAttr(models.length ? '' : T('empty_hint'))}"></tf-empty-state>`;
    return;
  }
  host.innerHTML = `
    <tf-table id="mod-table">
      <tf-column key="name" label="${escapeAttr(T('col_name'))}" renderer="html" fill></tf-column>
      <tf-column key="state" label="${escapeAttr(T('col_state'))}" renderer="html"></tf-column>
      <tf-column key="changed" label="${escapeAttr(T('col_changed'))}" renderer="html"></tf-column>
    </tf-table>`;
  const table = byId('mod-table');
  table.rows = shown.map((model) => ({
    id: model.id,
    name: cell(model.name, model.versions.length > 1 ? T('origin_version', { origin: origin(model), version: shownVersion(model).number }) : origin(model)),
    state: stateChip(model.state),
    changed: cell(when(model.last.atEpoch), person(model.last)),
  }));
  table.addEventListener('row-click', (event) => go({ id: event.detail.row.id }));
}

// --- one model --------------------------------------------------------------------

async function openModel({ id, tab, version }) {
  const [answer, me] = await Promise.all([
    read(() => openModel({ id, tab, version }), 'modelRegisterGetRequest', { id }),
    ApiBinary.one('authMeRequest').catch(() => null),
  ]);
  if (answer) drawModel(answer, { tab, version, evidence: holds(me, 'compliance.jobs.read'), back: () => go(null) });
}

export default ModelsScreen;
