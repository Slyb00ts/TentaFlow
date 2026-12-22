// ============ File: project-studio-original.js - Shows the original of a project file page by page, as pictures the server draws. ============

import { ApiBinary } from '/js/protocol/api-binary-shim.js';
import { I18n } from '/js/i18n.js';
import { escapeAttr, escapeHtml } from '/js/utils.js';
import { whileShown } from '/js/lib/session-rights.js';
import { isOutOfReach, originalProblem } from './project-studio-files.js';
import '/js/components/tf-button.js';
import '/js/components/tf-input.js';
import '/js/components/tf-spinner.js';

// The server may wait for its turn to draw behind the indexing of another document.
const DRAW_DEADLINE_MS = 60000;
const t = (key, vars) => I18n.t(`project_files.${key}`, vars);

/// Draws the original of a file into `place`. All pages come from one version of the file. `me` is
/// the answer `place` is drawn for, `version` the digest the file has now; `outOfReach` hears that
/// the reader may not see the file any more. `follow(version)` of the result is told each time the
/// file or its indexing changed, `close()` takes everything off the screen.
export function showOriginal(place, { projectId, fileId, me, version, outOfReach }) {
  const host = document.createElement('section');
  host.className = 'ps-original';
  host.innerHTML = `
    <div class="ps-original-bar">
      <h3 class="ps-index-title">${escapeHtml(t('original_title'))}</h3>
      <div class="ps-original-pages" data-pages hidden>
        <tf-button variant="ghost" size="sm" icon="chevron-left" title="${escapeAttr(t('original_back'))}" aria-label="${escapeAttr(t('original_back'))}" data-back></tf-button>
        <tf-input type="number" min="1" step="1" prefix="${escapeAttr(t('original_page'))}" data-page></tf-input>
        <tf-button variant="ghost" size="sm" icon="chevron-right" title="${escapeAttr(t('original_next'))}" aria-label="${escapeAttr(t('original_next'))}" data-next></tf-button>
      </div>
      <tf-button variant="ghost" size="sm" data-zoom hidden></tf-button>
    </div>
    <div class="ps-original-sheet" tabindex="0" role="group" aria-label="${escapeAttr(t('original_title'))}" data-sheet></div>`;
  place.replaceChildren(host);
  const part = (name) => host.querySelector(`[data-${name}]`);
  const sheet = part('sheet');
  const number = part('page');
  number.querySelector('input')?.setAttribute('aria-label', t('original_page'));

  let revision = '';
  let pages = 0;
  let page = 0;
  // The request whose answer is awaited. Pages turned meanwhile are asked for once it ends, and
  // only the last of them, so quick turning does not make the server draw all it passes.
  let asking = null;
  let address = '';

  function release() {
    if (address) URL.revokeObjectURL(address);
    address = '';
  }

  function say(html) {
    release();
    sheet.innerHTML = html;
  }

  function mark() {
    part('pages').hidden = pages < 2;
    number.setAttribute('max', String(pages));
    number.setAttribute('suffix', t('original_of', { pages }));
    number.value = String(page + 1);
    part('back').toggleAttribute('disabled', page === 0);
    part('next').toggleAttribute('disabled', page >= pages - 1);
  }

  // The button is called by what the next click does, so its name changes with the size of the page.
  function resize(large) {
    host.classList.toggle('is-large', large);
    part('zoom').setAttribute('icon', large ? 'zoom-out' : 'zoom-in');
    part('zoom').setAttribute('label', t(large ? 'original_reduce' : 'original_enlarge'));
  }

  function turnTo(to) {
    const next = Math.min(Math.max(Math.trunc(to) || 0, 0), pages - 1);
    const turned = next !== page;
    page = next;
    mark();
    if (turned) load();
  }

  function takeOff(error) {
    asking = null;
    if (isOutOfReach(error)) { say(''); outOfReach(); return; }
    const { text, again } = originalProblem(error);
    // A page that cannot be drawn leaves the way to the others; a new version has other pages.
    if (error.code === 'Conflict') { revision = ''; pages = 0; page = 0; resize(false); }
    host.classList.toggle('is-bare', !pages);
    mark();
    part('zoom').hidden = true;
    say(`<p class="ps-files-note" role="status">${escapeHtml(text)}</p>
      ${again ? `<tf-button variant="ghost" size="sm" icon="refresh" data-again>${escapeHtml(t('original_again'))}</tf-button>` : ''}`);
    part('again')?.addEventListener('click', load);
  }

  async function load() {
    if (asking) return;
    const turn = { page };
    asking = turn;
    host.classList.add('is-loading');
    if (!address) say(`<div class="ps-loading"><tf-spinner size="sm"></tf-spinner> ${escapeHtml(t('original_loading'))}</div>`);
    let drawn = null;
    let refused = null;
    try {
      drawn = await ApiBinary.action('projectStudioSourceFilePageRequest', { projectId, fileId, revision, page: turn.page }, { timeoutMs: DRAW_DEADLINE_MS });
    } catch (error) { refused = error; }
    if (asking !== turn) return;
    asking = null;
    if (drawn) ({ revision, pages } = drawn);
    if (page !== turn.page && !(refused && isOutOfReach(refused))) { load(); return; }
    host.classList.remove('is-loading');
    if (refused) takeOff(refused);
    else show(drawn.image);
  }

  function show(bytes) {
    const next = URL.createObjectURL(new Blob([bytes], { type: 'image/jpeg' }));
    const picture = document.createElement('img');
    picture.alt = pages > 1 ? t('original_alt', { page: page + 1, pages }) : t('original_title');
    picture.src = next;
    release();
    address = next;
    sheet.replaceChildren(picture);
    sheet.scrollTop = 0;
    host.classList.remove('is-bare');
    part('zoom').hidden = false;
    mark();
  }

  part('back').addEventListener('click', () => turnTo(page - 1));
  part('next').addEventListener('click', () => turnTo(page + 1));
  number.addEventListener('change', (event) => turnTo(Number(event.detail.value) - 1));
  part('zoom').addEventListener('click', () => resize(!host.classList.contains('is-large')));

  // Whether the page on the screen may still be seen and is still of this file. Sends no bytes.
  function check() {
    const shown = address;
    ApiBinary.one('projectStudioSourceFileOriginalRequest', { projectId, fileId, revision, offset: 0, maxBytes: 0 })
      .catch((error) => { if (address === shown) takeOff(error); });
  }

  // Any right may have changed, or the connection was down. A page still on its way may have been
  // allowed before that, so it is asked for again; one on the screen is only checked.
  whileShown(host, me, null, () => {
    if (asking) { asking = null; load(); return; }
    if (address) check();
  });
  resize(false);
  load();
  return {
    // Indexing the same bytes again leaves the page, its size and its scroll as they are.
    follow(next) {
      const replaced = next !== version;
      version = next;
      if (address) { if (revision !== version) check(); return; }
      // What the server could not draw of one version says nothing about the next one.
      if (replaced && !asking) load();
    },
    close() {
      asking = null;
      release();
      host.remove();
    },
  };
}
