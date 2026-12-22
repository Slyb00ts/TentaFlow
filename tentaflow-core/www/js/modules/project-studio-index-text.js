// ============ File: project-studio-index-text.js - Shows the text the index holds for a project file that has no text of its own to preview. ============

import { ApiBinary } from '/js/protocol/api-binary-shim.js';
import { I18n } from '/js/i18n.js';
import { escapeHtml } from '/js/utils.js';
import { whileShown } from '/js/lib/session-rights.js';
import { isOutOfReach } from './project-studio-files.js';
import '/js/components/tf-button.js';
import '/js/components/tf-spinner.js';

const PART = 50;
const t = (key, vars) => I18n.t(`project_files.${key}`, vars);

/// Whether the preview of the original was refused because the file is not a text file.
export const isNotText = (error) => /only for text files/i.test(error?.message ?? '');

/// The number the evidence of an AI task and the footnotes of a chat give the same fragment.
export const fragmentName = (index) => I18n.t('governance.selected_passage', { n: Number(index ?? 0) + 1 });

function noteOf(mime) {
  if (mime === 'application/pdf') return t('index_note_pdf');
  return t(mime?.startsWith('image/') ? 'index_note_image' : 'index_note_other');
}

const fragmentHtml = ({ index, text }) => `
  <section class="ps-index-frag">
    <h4>${escapeHtml(fragmentName(index))} · ${escapeHtml(I18n.t('governance.characters', { count: [...text].length }))}</h4>
    <div class="ps-index-frag-text">${escapeHtml(text)}</div>
  </section>`;

// The mask replaced the value before the text was stored, so no later reading of the index
// brings it back. Only the file itself has it.
const maskedHtml = (canChange) => `
  <div class="ps-banner-warn"><svg class="icon"><use href="#i-warning"/></svg><span>${escapeHtml(t('index_masked'))}
    ${escapeHtml(canChange ? t('hint_masked', { action: I18n.t('project_studio.action_reingest') }) : t('hint_ask'))}</span></div>`;

// Empty when the server decided nothing about the text: a lost connection says neither that
// the reader may not see it nor that it is another version.
function refusal(error, canChange) {
  const { code, message } = error;
  if (code === 'Conflict') return t('index_changed');
  if (isOutOfReach(error)) return t('index_denied');
  if (code !== 'NotAvailable') return '';
  if (/not in the index/.test(message)) return t('index_none');
  return /not proven/.test(message) ? `${t('index_unproven')} ${t(canChange ? 'hint_again' : 'hint_ask')}` : '';
}

/// Reads the indexed fragments of a file into `place`, part by part, and returns what takes them
/// off the screen. All parts come from one indexing: the server refuses the next one after the
/// file was replaced or indexed again. `me` is the answer `place` is drawn for; `canChange`:
/// whether the reader may index the source again; `outOfReach` hears that the reader may not see
/// the file any more.
export function showIndexedText(place, { projectId, fileId, me, canChange, outOfReach }) {
  const host = document.createElement('div');
  host.className = 'ps-index-text';
  place.replaceChildren(host);
  // What is on the screen or on its way there. An answer to any other reading is dropped.
  let reading = null;
  const live = (asked) => reading === asked && host.isConnected;
  const ask = (revision, offset, limit) => ApiBinary.one('projectStudioSourceFileIndexedTextRequest', {
    projectId, fileId, revision, offset, limit,
  });

  function start() {
    reading = { revision: '', shown: 0, busy: false };
    host.innerHTML = `<div class="ps-loading"><tf-spinner size="sm"></tf-spinner> ${escapeHtml(I18n.t('project_studio.loading'))}</div>`;
    load(reading);
  }

  function takeOff(error) {
    reading = null;
    if (isOutOfReach(error)) { outOfReach(); return; }
    const refused = refusal(error, canChange);
    host.innerHTML = `<p class="ps-files-note" role="status">${escapeHtml(refused || t('index_failed'))}</p>`;
    if (refused && error.code !== 'Conflict') return;
    host.insertAdjacentHTML('beforeend', `<tf-button variant="ghost" size="sm" icon="refresh" data-index-start>${escapeHtml(t('index_again'))}</tf-button>`);
    host.querySelector('[data-index-start]').addEventListener('click', start);
  }

  async function load(asked) {
    if (asked.busy) return;
    asked.busy = true;
    let part;
    try {
      part = await ask(asked.revision, asked.shown, PART);
    } catch (error) {
      if (!live(asked)) return;
      asked.busy = false;
      if (!asked.revision || refusal(error, canChange)) takeOff(error);
      else host.querySelector('[data-index-state]').textContent = t('index_failed');
      return;
    }
    if (!live(asked)) return;
    asked.busy = false;
    if (!asked.revision) {
      asked.revision = part.revision;
      host.innerHTML = `
        <div class="ps-banner-info"><svg class="icon"><use href="#i-info"/></svg><span>${escapeHtml(noteOf(part.mime))} ${escapeHtml(t('index_place'))}</span></div>
        <div class="ps-index-foot"><span data-index-state role="status"></span>
          <tf-button variant="ghost" size="sm" data-index-more>${escapeHtml(I18n.t('governance.more'))}</tf-button></div>`;
      host.querySelector('[data-index-more]').addEventListener('click', () => load(asked));
    }
    if (part.masked && !host.querySelector('.ps-banner-warn')) host.insertAdjacentHTML('afterbegin', maskedHtml(canChange));
    asked.shown += part.fragments.length;
    host.querySelector('.ps-index-foot').insertAdjacentHTML('beforebegin', part.fragments.map(fragmentHtml).join(''));
    host.querySelector('[data-index-state]').textContent = t('index_shown', { shown: asked.shown, total: part.total });
    host.querySelector('[data-index-more]').hidden = asked.shown >= part.total;
  }

  // Any right may have changed, or the connection was down. A first part still on its way may
  // have been allowed before that, so it is asked for again.
  whileShown(host, me, null, () => {
    if (!reading) return;
    if (!reading.revision) { start(); return; }
    const asked = reading;
    ask(asked.revision, 0, 0).catch((error) => { if (live(asked)) takeOff(error); });
  });
  start();
  return () => {
    reading = null;
    host.remove();
  };
}
