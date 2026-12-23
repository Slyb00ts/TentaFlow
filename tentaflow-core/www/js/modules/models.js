// ===== File: modules/models.js - the "Modele" screen: every model there is, and what happened to each =====
//
// A plain list; a model has a page of its own (deep-linked in the hash) that opens at the
// version in use. There is nothing to fill in here: the program keeps the history by itself.
// What the steps say is put together in `models/story.js`, the looks live in `css/models.css`.

import { ApiBinary } from '/js/protocol/api-binary-shim.js';
import { Router } from '/js/router.js';
import { byId, escapeAttr, escapeHtml } from '/js/utils.js';
import { holds } from '/js/lib/session-rights.js';
import { when, who } from '/js/lib/who-when.js';
import { T, origin, shownVersion, story } from './models/story.js';
import '/js/components/tf-alert.js';
import '/js/components/tf-button.js';
import '/js/components/tf-chip.js';
import '/js/components/tf-disclosure.js';
import '/js/components/tf-empty-state.js';
import '/js/components/tf-key-value.js';
import '/js/components/tf-searchbox.js';
import '/js/components/tf-select.js';
import '/js/components/tf-spinner.js';
import '/js/components/tf-table.js';
import '/js/components/tf-timeline.js';

const TONES = { in_use: 'ok', unused: 'offline', withdrawn: 'offline' };

const state = {
  // Grows with every move, so an answer that comes after the person went on is dropped.
  turn: 0,
  query: '',
  mayReadEvidence: false,
};

const icon = `<svg class="icon"><use href="#i-model"/></svg>`;
const cell = (main, sub) => `<div class="tf-table__cell-title">${escapeHtml(main)}</div><div class="tf-table__cell-sub">${escapeHtml(sub)}</div>`;

const ModelsScreen = {
  get title() { return T('title'); },
  render() {
    return `<div id="mod-root"><div class="mod-busy"><tf-spinner size="md"></tf-spinner></div></div>`;
  },
  async mount({ id, version } = {}) {
    if (id) await openModel(id, version);
    else await openList();
  },
  unmount() { state.turn += 1; },
};

/** Moves within the screen: the address changes and Back leads here again. */
function go(params) {
  Router.pushParams(params);
  if (params) openModel(params.id);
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
    state: `<tf-chip status="${TONES[model.state]}" label="${escapeAttr(T(`state_${model.state}`))}"></tf-chip>`,
    changed: cell(when(model.last.atEpoch), person(model.last)),
  }));
  table.addEventListener('row-click', (event) => go({ id: event.detail.row.id }));
}

/** What was written down later from old records does not always say who did it. */
const person = ({ actor, reconstructed }) => (!actor && reconstructed ? T('nobody_known') : who(actor));

// --- one model --------------------------------------------------------------------

async function openModel(id, version) {
  const [answer, me] = await Promise.all([
    read(() => openModel(id, version), 'modelRegisterGetRequest', { id }),
    ApiBinary.one('authMeRequest').catch(() => null),
  ]);
  if (!answer) return;
  state.mayReadEvidence = holds(me, 'compliance.jobs.read');
  const { model } = answer;
  const used = model.versions.find((one) => one.state === 'in_use');
  byId('mod-root').innerHTML = `
    <tf-button variant="ghost" size="sm" icon="arrow-left" id="mod-back">${escapeHtml(T('back'))}</tf-button>
    <div class="page-header">
      <div>
        <h1>${icon}${escapeHtml(model.name)}</h1>
        <div class="sub">${escapeHtml([`${origin(model)}.`, used && model.versions.length > 1 ? T('used_version', { version: used.number }) : T(`is_${model.state}`)].join(' '))}</div>
      </div>
    </div>
    <section class="card mod-card">
      ${model.versions.length > 1 ? `<tf-select id="mod-version" class="mod-version" label="${escapeAttr(T('which_version'))}">
        ${model.versions.map((one) => `<option value="${escapeAttr(one.id)}">${escapeHtml(T(`option_${one.state}`, { version: one.number }))}</option>`).join('')}
      </tf-select>` : ''}
      <tf-timeline id="mod-story"></tf-timeline>
    </section>`;
  byId('mod-back').addEventListener('click', () => go(null));
  const chosen = model.versions.find((one) => one.id === version) ?? shownVersion(model);
  const picker = byId('mod-version');
  if (picker) {
    picker.value = chosen.id;
    picker.addEventListener('change', () => {
      Router.replaceParams({ id, version: picker.value });
      drawStory(answer, picker.value);
    });
  }
  drawStory(answer, chosen.id);
}

function drawStory(answer, version) {
  const steps = story(answer, version);
  const timeline = byId('mod-story');
  timeline.entries = steps.map((step) => ({
    icon: step.icon,
    title: escapeHtml(step.title),
    tag: step.warning && escapeHtml(step.warning),
    tagTone: 'warn',
    time: escapeHtml(when(step.atEpoch)),
    by: step.moment && escapeHtml(person(step.moment)),
    description: `${escapeHtml(step.says.join(' '))}${step.more.length ? `<tf-disclosure class="mod-more" label="${escapeAttr(step.moreLabel)}"><tf-key-value></tf-key-value></tf-disclosure>` : ''}${step.taskId && state.mayReadEvidence ? `<div><a class="mod-link" href="#/data-protection?${escapeAttr(new URLSearchParams({ tab: 'jobs', taskId: step.taskId }))}">${escapeHtml(T('evidence'))}</a></div>` : ''}`,
  }));
  const details = timeline.querySelectorAll('tf-key-value');
  steps.filter((step) => step.more.length).forEach((step, i) => { details[i].entries = step.more; });
}

export default ModelsScreen;
