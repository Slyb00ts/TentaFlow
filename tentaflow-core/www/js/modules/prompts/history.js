// ===== File: modules/prompts/history.js - the versions of a prompt: who, when, what, side by side, and back =====

import { byId, escapeAttr, escapeHtml } from '/js/utils.js';
import { lineDiff } from '/js/lib/text-diff.js';
import { DRAFT, T, optionsHtml, showProblem, versionName, versionOptions, written } from './common.js';
import '/js/components/tf-diff.js';
import '/js/components/tf-select.js';
import '/js/components/tf-chip.js';
import '/js/components/tf-spinner.js';

const listed = (count) => T('lines', { count });

function rowHtml(version, page, compared) {
  const newest = version.id === page.prompt.versionId;
  const what = version.restoredFrom ? T('restored_from', { version: version.restoredFrom }) : version.note;
  return `
    <li class="prm-version${compared === version.id ? ' is-on' : ''}">
      <div class="prm-version-head"><b>${escapeHtml(versionName(version))}</b>${newest ? `<tf-chip variant="tag" size="sm" tone="success" label="${escapeAttr(T('newest_now'))}"></tf-chip>` : ''}</div>
      <div class="prm-version-what">${escapeHtml(what || (version === page.versions.at(-1) ? T('first_version') : T('no_note')))}</div>
      <div class="prm-version-who">${escapeHtml(written(version))}</div>
      <div class="prm-version-actions">
        <tf-button variant="ghost" size="sm" icon="diff" data-show="${escapeAttr(version.id)}">${escapeHtml(T('show_changes'))}</tf-button>
        ${newest ? '' : `<tf-button variant="ghost" size="sm" icon="rotate" data-write data-restore="${escapeAttr(version.id)}">${escapeHtml(T('restore'))}</tf-button>`}
      </div>
    </li>`;
}

/** The pair shown first: the newest version against the one before it, or the text being typed against the newest. */
export function firstPair({ versions, edited }) {
  if (edited) return { left: versions[0].id, right: DRAFT };
  return { left: (versions[1] ?? versions[0]).id, right: versions[0].id };
}

/**
 * Draws the history into `host`. `page` holds `prompt`, `versions` (newest first), `edited` (there is an
 * unsaved text) and `pair` (what is compared); `textOf(id)` resolves with `{ name, description, content }`
 * of a version or of the draft, `restore(version)` brings one back.
 */
export function drawHistory(host, page, { textOf, restore }) {
  const { versions } = page;
  const options = versionOptions(versions, page.edited);
  host.innerHTML = `
    <div class="prm-history">
      <section class="card prm-card">
        <ol class="prm-versions">${versions.map((version) => rowHtml(version, page, page.pair.right)).join('')}</ol>
      </section>
      <section class="card prm-card">
        <div class="prm-pair">
          <tf-select id="prm-left" label="${escapeAttr(T('compare_left'))}" value="${escapeAttr(page.pair.left)}">${optionsHtml(options, page.pair.left)}</tf-select>
          <tf-select id="prm-right" label="${escapeAttr(T('compare_right'))}" value="${escapeAttr(page.pair.right)}">${optionsHtml(options, page.pair.right)}</tf-select>
        </div>
        <div id="prm-compared" aria-live="polite"></div>
      </section>
    </div>`;

  const compare = async () => {
    const box = byId('prm-compared');
    const { left, right } = page.pair;
    box.innerHTML = '<div class="prm-busy"><tf-spinner size="sm"></tf-spinner></div>';
    let texts;
    try {
      texts = await Promise.all([textOf(left), textOf(right)]);
    } catch (err) {
      if (box.isConnected) box.innerHTML = '';
      showProblem(err);
      return;
    }
    if (!box.isConnected || page.pair.left !== left || page.pair.right !== right) return;
    const [before, after] = texts;
    const heads = ['name', 'description'].filter((key) => before[key] !== after[key])
      .map((key) => `<p class="prm-head-change">${escapeHtml(T(`${key}_changed`, { before: before[key] || T('nothing'), after: after[key] || T('nothing') }))}</p>`);
    const { rows, added, removed } = lineDiff(before.content, after.content);
    box.innerHTML = heads.join('');
    const label = (id) => (id === DRAFT ? T('draft_version') : versionName(versions.find((version) => version.id === id)));
    const diff = document.createElement('tf-diff');
    diff.setAttribute('mode', 'split');
    diff.setAttribute('wrap', '');
    diff.labels = { diff: T('compare'), side_base: label(left), side_result: label(right), empty: T('same_text') };
    diff.hunks = added || removed
      ? [{ id: 'text', header: T('change_size', { added: listed(added), removed: listed(removed) }), lines: rows }] : [];
    box.append(diff);
  };

  const choose = (left, right) => {
    page.pair = { left, right };
    drawHistory(host, page, { textOf, restore });
  };
  host.querySelectorAll('[data-show]').forEach((button) => button.addEventListener('click', () => {
    const at = versions.findIndex((version) => version.id === button.dataset.show);
    choose((versions[at + 1] ?? versions[at]).id, versions[at].id);
  }));
  host.querySelectorAll('[data-restore]').forEach((button) => button.addEventListener('click', () => {
    restore(versions.find((version) => version.id === button.dataset.restore));
  }));
  byId('prm-left').addEventListener('change', (event) => choose(event.detail.value, page.pair.right));
  byId('prm-right').addEventListener('change', (event) => choose(page.pair.left, event.detail.value));
  compare();
}
