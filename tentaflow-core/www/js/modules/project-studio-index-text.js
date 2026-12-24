// ============ File: project-studio-index-text.js - Shows the text the index holds for a project file that has no text of its own to preview. ============

import { ApiBinary } from '/js/protocol/api-binary-shim.js';
import { I18n } from '/js/i18n.js';
import { escapeHtml } from '/js/utils.js';
import { whileShown } from '/js/lib/session-rights.js';
import { isOutOfReach } from './project-studio-files.js';
import '/js/components/tf-button.js';
import '/js/components/tf-spinner.js';
import { serverText } from '/js/protocol/server-words.js';

const PART = 50;
const t = (key, vars) => I18n.t(`project_files.${key}`, vars);

/// Whether the preview of the original was refused because the file is not a text file.
export const isNotText = (error) => /only for text files/i.test(serverText(error));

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
  const { code } = error;
  const message = serverText(error);
  if (code === 'Conflict') return t('index_changed');
  if (isOutOfReach(error)) return t('index_denied');
  if (code !== 'NotAvailable') return '';
  if (/not in the index/.test(message)) return t('index_none');
  return /not proven/.test(message) ? `${t('index_unproven')} ${t(canChange ? 'hint_again' : 'hint_ask')}` : '';
}

/// Reads the indexed fragments of a file into `place`, part by part. All parts come from one
/// indexing: the server refuses the next one after the file was replaced or indexed again. `me` is
/// the answer `place` is drawn for; `canChange`: whether the reader may index the source again;
/// `outOfReach` hears that the reader may not see the file any more. `refresh()` of the result is
/// called each time the indexing of the file moved on, `close()` takes everything off the screen.
export function showIndexedText(place, { projectId, fileId, me, canChange, outOfReach }) {
  const host = document.createElement('div');
  host.className = 'ps-index-text';
  host.tabIndex = -1;
  place.replaceChildren(host);
  // What is on the screen or on its way there. An answer to any other reading is dropped.
  let reading = null;
  // How many fragments the reader had loaded: text that was indexed again is loaded as far.
  let depth = 0;
  const live = (asked) => reading === asked && host.isConnected;
  const ask = (revision, offset, limit) => ApiBinary.one('projectStudioSourceFileIndexedTextRequest', {
    projectId, fileId, revision, offset, limit,
  });

  // A reader whose focus is on what goes away must not be sent back to the start of the page.
  function draw(html) {
    const held = host.contains(document.activeElement);
    host.innerHTML = html;
    if (held) host.focus({ preventScroll: true });
  }

  function start() {
    draw(`<div class="ps-loading"><tf-spinner size="sm"></tf-spinner> ${escapeHtml(I18n.t('project_studio.loading'))}</div>`);
    readAgain();
  }

  // What is on the screen stays until the answer replaces it.
  function readAgain() {
    reading = { revision: '', shown: 0, busy: false };
    load(reading);
  }

  function takeOff(error) {
    reading = null;
    if (isOutOfReach(error)) { outOfReach(); return; }
    const refused = refusal(error, canChange);
    draw(`<p class="ps-files-note" role="status">${escapeHtml(refused || t('index_failed'))}</p>`);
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
      draw(`
        <div class="ps-banner-info"><svg class="icon"><use href="#i-info"/></svg><span>${escapeHtml(noteOf(part.mime))} ${escapeHtml(t('index_place'))}</span></div>
        <div class="ps-index-foot"><span data-index-state role="status"></span>
          <tf-button variant="ghost" size="sm" data-index-more>${escapeHtml(I18n.t('governance.more'))}</tf-button></div>`);
      host.querySelector('[data-index-more]').addEventListener('click', () => load(asked));
    }
    if (part.masked && !host.querySelector('.ps-banner-warn')) host.insertAdjacentHTML('afterbegin', maskedHtml(canChange));
    asked.shown += part.fragments.length;
    host.querySelector('.ps-index-foot').insertAdjacentHTML('beforebegin', part.fragments.map(fragmentHtml).join(''));
    host.querySelector('[data-index-state]').textContent = t('index_shown', { shown: asked.shown, total: part.total });
    host.querySelector('[data-index-more]').hidden = asked.shown >= part.total;
    depth = Math.max(depth, asked.shown);
    if (part.fragments.length && asked.shown < Math.min(depth, part.total)) load(asked);
  }

  // Text on the screen is only checked. Without any, or with a first part that may have been
  // answered before the change, the text is asked for again.
  function refresh() {
    const asked = reading;
    if (!asked?.revision) { readAgain(); return; }
    ask(asked.revision, 0, 0).catch((error) => {
      if (!live(asked)) return;
      if (error.code === 'Conflict') readAgain();
      else takeOff(error);
    });
  }

  // Any right may have changed, or the connection was down.
  whileShown(host, me, null, () => { if (reading) refresh(); });
  start();
  return {
    refresh,
    close() {
      reading = null;
      host.remove();
    },
  };
}
