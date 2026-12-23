// ===== File: modules/models/page.js - the page of one model: its history, its versions and how good they are =====

import { Router } from '/js/router.js';
import { byId, escapeAttr, escapeHtml } from '/js/utils.js';
import { when } from '/js/lib/who-when.js';
import { T, results } from './results.js';
import { madeBy, origin, person, shownVersion, story } from './story.js';
import '/js/components/tf-alert.js';
import '/js/components/tf-button.js';
import '/js/components/tf-chip.js';
import '/js/components/tf-disclosure.js';
import '/js/components/tf-empty-state.js';
import '/js/components/tf-key-value.js';
import '/js/components/tf-select.js';
import '/js/components/tf-table.js';
import '/js/components/tf-tabs.js';
import '/js/components/tf-timeline.js';

const TABS = ['history', 'versions', 'quality'];
const TONES = { in_use: 'ok', training: 'info', unused: 'offline', withdrawn: 'offline' };

export const icon = `<svg class="icon"><use href="#i-model"/></svg>`;
export const cell = (main, sub) => `<div class="tf-table__cell-title">${escapeHtml(main)}</div><div class="tf-table__cell-sub">${escapeHtml(sub)}</div>`;
export const stateChip = (state, label = T(`state_${state}`)) => `<tf-chip status="${TONES[state]}" label="${escapeAttr(label)}"></tf-chip>`;

/**
 * Draws the model of `answer` (`modelRegisterGetRequest`). `tab` and `version` come from the address;
 * `evidence` says whether the reader may open the evidence of a training.
 */
export function drawModel(answer, { tab, version, evidence, back }) {
  const { model } = answer;
  const used = model.versions.find((one) => one.state === 'in_use');
  const shown = {
    tab: TABS.includes(tab) ? tab : TABS[0],
    version: (model.versions.find((one) => one.id === version) ?? shownVersion(model)).id,
  };
  byId('mod-root').innerHTML = `
    <tf-button variant="ghost" size="sm" icon="arrow-left" id="mod-back">${escapeHtml(T('back'))}</tf-button>
    <div class="page-header">
      <div>
        <h1>${icon}${escapeHtml(model.name)}</h1>
        <div class="sub">${escapeHtml([`${origin(model)}.`, used && model.versions.length > 1 ? T('used_version', { version: used.number }) : T(`is_${model.state}`)].join(' '))}</div>
      </div>
    </div>
    <tf-tabs variant="underline" value="${shown.tab}" id="mod-tabs" class="mod-tabs">
      <tf-tab id="history" icon="history">${escapeHtml(T('tab_history'))}</tf-tab>
      <tf-tab id="versions" icon="layers" count="${model.versions.length}">${escapeHtml(T('tab_versions'))}</tf-tab>
      <tf-tab id="quality" icon="check-circle">${escapeHtml(T('tab_quality'))}</tf-tab>
    </tf-tabs>
    <div id="mod-tab"></div>`;
  byId('mod-back').addEventListener('click', back);
  const tabs = byId('mod-tabs');
  const show = (next) => {
    Object.assign(shown, next);
    Router.replaceParams({ id: model.id, tab: shown.tab, version: shown.version });
    draw();
  };
  const draw = () => {
    if (shown.tab === 'versions') drawVersions(answer, open);
    else if (shown.tab === 'quality') drawQuality(answer, open);
    else drawHistory(answer, shown.version, evidence, (id) => show({ version: id }));
  };
  // A version is a way into what happened to it.
  const open = (id) => {
    tabs.setAttribute('value', 'history');
    show({ tab: 'history', version: id });
  };
  tabs.addEventListener('change', (event) => show({ tab: event.detail.value }));
  draw();
}

function drawHistory(answer, version, evidence, choose) {
  const { versions } = answer.model;
  byId('mod-tab').innerHTML = `
    <section class="card mod-card">
      ${versions.length > 1 ? `<tf-select id="mod-version" class="mod-version" aria-label="${escapeAttr(T('which_version'))}">
        ${versions.map((one) => `<option value="${escapeAttr(one.id)}">${escapeHtml(T(`option_${one.state}`, { version: one.number }))}</option>`).join('')}
      </tf-select>` : ''}
      <tf-timeline id="mod-story"></tf-timeline>
    </section>`;
  const picker = byId('mod-version');
  if (picker) {
    picker.value = version;
    picker.addEventListener('change', () => choose(picker.value));
  }
  const steps = story(answer, version);
  const timeline = byId('mod-story');
  timeline.entries = steps.map((step) => ({
    icon: step.icon,
    title: escapeHtml(step.title),
    tag: step.warning && escapeHtml(step.warning),
    tagTone: 'warn',
    time: escapeHtml(when(step.atEpoch)),
    by: step.moment && escapeHtml(person(step.moment)),
    description: `${escapeHtml(step.says.join(' '))}${step.more.length ? `<tf-disclosure class="mod-more" label="${escapeAttr(step.moreLabel)}"><tf-key-value></tf-key-value></tf-disclosure>` : ''}${step.taskId && evidence ? `<div><a class="mod-link" href="#/data-protection?${escapeAttr(new URLSearchParams({ tab: 'jobs', taskId: step.taskId }))}">${escapeHtml(T('evidence'))}</a></div>` : ''}`,
  }));
  const details = timeline.querySelectorAll('tf-key-value');
  steps.filter((step) => step.more.length).forEach((step, i) => { details[i].entries = step.more; });
}

function drawVersions(answer, open) {
  byId('mod-tab').innerHTML = `
    <tf-table id="mod-versions">
      <tf-column key="name" label="${escapeAttr(T('col_version'))}" renderer="html" fill></tf-column>
      <tf-column key="state" label="${escapeAttr(T('col_state'))}" renderer="html"></tf-column>
      <tf-column key="made" label="${escapeAttr(T('col_made'))}" renderer="html"></tf-column>
    </tf-table>`;
  const table = byId('mod-versions');
  table.rows = answer.model.versions.map((version) => {
    const { made, says } = madeBy(answer, version.id);
    return {
      id: version.id,
      name: cell(T('version', { version: version.number }), says),
      state: stateChip(version.state, T(`version_${version.state}`)),
      made: cell(when(version.sinceEpoch), person(made.moment)),
    };
  });
  table.addEventListener('row-click', (event) => open(event.detail.row.id));
}

function drawQuality(answer, open) {
  const host = byId('mod-tab');
  const { measures, rows, best, caution } = results(answer);
  if (!rows.length) {
    const hint = answer.model.state === 'training' ? 'quality_later' : answer.model.origin === 'trained' ? 'quality_none' : 'quality_elsewhere';
    host.innerHTML = `<tf-empty-state icon="check-circle" title="${escapeAttr(T('quality_empty'))}" message="${escapeAttr(T(hint))}"></tf-empty-state>`;
    return;
  }
  const used = answer.model.versions.find(({ state }) => state === 'in_use');
  const says = best && [
    T('quality_best', { version: best.number }),
    used && T(used.id === best.id ? 'quality_best_used' : 'quality_other_used', { version: used.number }),
    caution,
  ].filter(Boolean).join(' ');
  host.innerHTML = `
    ${says ? `<p class="mod-says">${escapeHtml(says)}</p>` : ''}
    <tf-table id="mod-quality">
      <tf-column key="name" label="${escapeAttr(T('col_version'))}" renderer="html" fill></tf-column>
      ${measures.map((label, i) => `<tf-column key="m${i}" label="${escapeAttr(label)}" align="num"></tf-column>`).join('')}
    </tf-table>`;
  const table = byId('mod-quality');
  table.rows = rows.map(({ version, cells }) => ({
    id: version.id,
    name: cell(T('version', { version: version.number }), T(`version_${version.state}`)),
    ...Object.fromEntries(cells.map((value, i) => [`m${i}`, value || T('not_measured')])),
  }));
  table.addEventListener('row-click', (event) => open(event.detail.row.id));
}
