// ===== File: modules/takeout/view.js - how the takeout of all data looks =====
//
// Only markup from data; what a click does is in modules/takeout.js. Buttons
// have a key each, so a repaint replaces one by another instead of relabelling.

import { escapeAttr, escapeHtml } from '/js/utils.js';
import { when } from '/js/lib/who-when.js';
import {
  leftText, missedText, numberText, partHint, partIcon, partName, problemText, refusalText, sizeText, T,
} from '/js/modules/takeout/words.js';

const icon = (name) => `<svg class="icon" aria-hidden="true"><use href="#i-${name}"/></svg>`;

const button = (act, label, { variant = 'secondary', disabled = false, ...rest } = {}) => `
  <tf-button variant="${variant}" data-act="${act}" data-key="${act}" ${disabled ? 'disabled' : ''}
    ${Object.entries(rest).map(([name, value]) => `${name}="${escapeAttr(value)}"`).join(' ')}>${escapeHtml(label)}</tf-button>`;

const head = (title, lead = '') => `
  <h1>${escapeHtml(title)}</h1>
  ${lead ? `<p class="takeout-lead">${escapeHtml(lead)}</p>` : ''}`;

const aside = (title, text, more = '') => `
  <section class="takeout-aside"><h2>${escapeHtml(title)}</h2><p>${escapeHtml(text)}</p>${more}</section>`;

const rowHtml = (main, acts) => `<div class="takeout-row">${main}<div class="takeout-acts">${acts}</div></div>`;

const sum = (parts, field) => parts.reduce((all, part) => all + Number(part[field]), 0);

export const loadingHtml = () => `<p class="takeout-note">${escapeHtml(T('loading'))}</p>`;

export const failedHtml = () => `
  <tf-alert tone="danger" title="${escapeAttr(T('load_failed'))}" message="${escapeAttr(T('load_failed_hint'))}">
    <div slot="actions">${button('reload', T('try_again'), { size: 'sm', icon: 'refresh' })}</div>
  </tf-alert>`;

// ----- before the start -----

/** Whether it fits, as far as it is known already. */
function roomHtml({ room }, survey) {
  const free = sizeText(room);
  if (!survey) return `<p>${escapeHtml(T('counting', { room: free }))}</p>`;
  const need = sum(survey.parts, 'expected');
  const fits = need <= Number(room);
  return `<p><b class="${fits ? 'is-good' : 'is-bad'}">${escapeHtml(T(fits ? 'fits' : 'too_small'))}</b>
    ${escapeHtml(T('need', { need: sizeText(need), room: free }))}
    ${fits ? '' : escapeHtml(T('other_disk'))}</p>`;
}

function placeHtml({ place, refused, survey, busy }) {
  if (!place && !refused) return `<p class="takeout-note">${escapeHtml(T('looking_for_place'))}</p>`;
  if (!place) {
    return rowHtml(
      `<div class="takeout-where"><small>${escapeHtml(T('where'))}</small><p><b class="is-bad">${escapeHtml(refusalText(refused))}</b></p></div>`,
      button('choose', T('choose'), { variant: 'primary', icon: 'folder' }),
    );
  }
  const small = !!survey && sum(survey.parts, 'expected') > Number(place.room);
  const where = `<div class="takeout-where"><small>${escapeHtml(T('where'))}</small><strong>${escapeHtml(place.folder)}</strong>${roomHtml(place, survey)}</div>`;
  const acts = button('choose', T('change'), { variant: 'ghost', icon: 'folder' })
    + button('start', T('start'), { variant: 'primary', disabled: small || busy });
  return `${rowHtml(where, acts)}
    <p class="takeout-open">${icon('unlock')}<span>${escapeHtml(T('not_encrypted'))}
      ${place.keepsRights ? '' : `<b>${escapeHtml(T('no_rights'))}</b>`}</span></p>`;
}

const surveyHtml = ({ parts }) => `
  <ul class="takeout-list">${parts.filter((part) => Number(part.expected) > 0)
    .sort((a, b) => Number(b.expected) - Number(a.expected))
    .map(({ part, expected }) => `
    <li>${icon(partIcon(part))}<div><strong>${escapeHtml(partName(part))}</strong><span>${escapeHtml(partHint(part))}</span></div>
      <em>${escapeHtml(sizeText(expected))}</em></li>`).join('')}</ul>`;

const staysHtml = (name, title, text) => `
  <li>${icon(name)}<div><strong>${escapeHtml(title)}</strong><p>${escapeHtml(text)}</p></div></li>`;

export function startHtml(state) {
  const { survey, surveyFailed, unfinished } = state;
  const people = Number(survey?.people ?? 0);
  const unknown = Number(survey?.unknown ?? 0);
  return `
    ${head(T('start_title'), T('start_lead'))}
    ${unfinished ? `<div class="takeout-unfinished"><span>${escapeHtml(T('has_unfinished'))}</span>${button('back', T('back_to_it'), { size: 'sm' })}</div>` : ''}
    <section class="takeout-hero">${placeHtml(state)}</section>
    <div class="takeout-columns">
      <section><h2>${escapeHtml(T('takes'))}</h2>
        ${survey ? surveyHtml(survey) : `<p class="takeout-note">${escapeHtml(T(surveyFailed ? 'survey_failed' : 'surveying'))}</p>`}
      </section>
      <section><h2>${escapeHtml(T('stays'))}</h2>
        <ul class="takeout-stays">
          ${staysHtml('key', T('stay.secrets'), T('stay.secrets_hint'))}
          ${staysHtml('lock', people ? T('stay.private_of', { count: people }) : T('stay.private'), T('stay.private_hint'))}
          ${staysHtml('shield', T('stay.protection'), T('stay.protection_hint'))}
          ${staysHtml('host', T('stay.server'), T('stay.server_hint'))}
          ${unknown ? staysHtml('question', T('stay.unknown', { count: unknown }), T('stay.unknown_hint')) : ''}
        </ul>
      </section>
    </div>`;
}

// ----- during the work and after it -----

const WORKING = ['looking', 'writing', 'checking'];

const barHtml = (done, all, kind = '') => `
  <div class="takeout-bar ${kind}"><b style="width:${all ? Math.min(100, (100 * done) / all).toFixed(1) : 0}%"></b></div>`;

const bigHtml = (size, rest, line) => `
  <div class="takeout-main"><div class="takeout-big">${escapeHtml(size)} <span>${escapeHtml(rest)}</span></div>
    <p class="takeout-left">${escapeHtml(line)}</p></div>`;

/** Bytes written so far or, during the final check, read back so far. */
function progressOf({ phase, parts, fileBytes, checkedBytes }) {
  const written = sum(parts, 'written');
  if (phase === 'checking') return { done: Number(checkedBytes), all: written };
  const done = written + Number(fileBytes);
  const expected = parts.reduce((bytes, part) => bytes + Math.max(Number(part.expected), Number(part.written)), 0);
  return { done, all: Math.max(expected, done) };
}

function progressHtml(takeout, { busy, pausing }) {
  const { phase, parts, problem, secondsLeft, endedAt } = takeout;
  if (phase === 'done') {
    const files = sum(parts, 'files');
    const inFiles = T('in_files', { count: files, number: numberText(files) });
    return rowHtml(
      bigHtml(sizeText(sum(parts, 'written')), inFiles, T('checked', { time: when(Date.parse(endedAt) / 1000) })),
      button('anew', T('once_more'), { icon: 'refresh' }),
    );
  }
  const working = WORKING.includes(phase);
  const acts = working
    ? button('pause', T('pause'), { icon: 'pause', disabled: busy || pausing })
    : button('anew', T('anew'), { variant: 'ghost' }) + button('resume', T('resume'), { variant: 'primary', icon: 'play', disabled: busy });
  // Until the server knows how much there is.
  if (!parts.length) {
    const line = phase === 'stopped' ? problemText(problem) : T(working ? 'looking_hint' : 'paused_early');
    return rowHtml(`<div class="takeout-main"><p class="takeout-left">${escapeHtml(line)}</p></div>`, acts);
  }
  const { done, all } = progressOf(takeout);
  const left = working && secondsLeft != null ? leftText(secondsLeft) : '';
  const line = phase === 'stopped' ? problemText(problem) : pausing ? T('pausing') : left;
  return rowHtml(bigHtml(sizeText(done), T('of_all', { all: sizeText(all) }), line), acts)
    + barHtml(done, all);
}

const folderHtml = ({ phase, folder }) => `
  <div class="takeout-place">
    <div><small>${escapeHtml(T(phase === 'writing' ? 'folder_now' : 'folder_there'))}</small><strong>${escapeHtml(folder)}</strong></div>
    ${button('copy', T('copy_path'), { variant: 'ghost', icon: 'copy' })}
  </div>`;

function partHtml(takeout, { part, expected, written, whole }) {
  const row = (state, mark, name, size) => `
    <li class="is-${state}" data-key="${escapeAttr(part)}">${mark}<div>${name}</div><em>${escapeHtml(size)}</em></li>`;
  const name = `<strong>${escapeHtml(partName(part))}</strong>`;
  if (whole) return row('done', icon('check-circle'), name, sizeText(written));
  const now = takeout.filePart === part;
  const done = Number(written) + (now ? Number(takeout.fileBytes) : 0);
  const all = Math.max(Number(expected), done);
  const size = done ? T('of', { done: sizeText(done), all: sizeText(all) }) : sizeText(all);
  if (!now) return row('waiting', icon(partIcon(part)), name, size);
  return row('now', '<i class="takeout-spin"></i>', `${name}<span>${escapeHtml(T('now', { name: takeout.file }))}</span>${barHtml(done, all, 'is-thin')}`, size);
}

const partsHtml = (takeout) => `
  <section><h2>${escapeHtml(T(takeout.phase === 'done' ? 'inside_done' : 'inside'))}</h2>
    <ul class="takeout-list">${takeout.parts.filter((part) => Number(part.expected) || Number(part.written)).map((part) => partHtml(takeout, part)).join('')}</ul>
  </section>`;

const HINTS = { checking: ['may_close'], done: ['next', 'keep_safe'], paused: ['later'], stopped: [] };

export function workHtml(takeout, state) {
  const missed = Number(takeout.missed);
  return `
    ${head(T(`title.${takeout.phase}`))}
    <section class="takeout-hero is-${takeout.phase}">${progressHtml(takeout, state)}${folderHtml(takeout)}</section>
    <div class="takeout-columns">
      ${takeout.parts.length ? partsHtml(takeout) : '<div></div>'}
      <div>
        ${(HINTS[takeout.phase] ?? ['may_close', 'at_the_end']).map((hint) => aside(T(`hint.${hint}`), T(`hint.${hint}_text`))).join('')}
        ${missed ? aside(T('missed_title', { count: missed }), T('missed_hint'), button('missed', T('missed_show'), { size: 'sm' })) : ''}
      </div>
    </div>`;
}

// ----- what could not be taken -----

export function missedListHtml(missed, count) {
  const rest = Number(count) - missed.length;
  return `
    <ul class="takeout-missed">${missed.map(({ what, why }) => `
      <li><strong>${escapeHtml(what)}</strong><span>${escapeHtml(missedText(why))}</span></li>`).join('')}</ul>
    ${rest > 0 ? `<p class="takeout-note">${escapeHtml(T('missed_rest', { count: rest }))}</p>` : ''}`;
}
