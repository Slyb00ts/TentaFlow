// =============================================================================
// File: modules/config-import.js
// Description: Preview before an import of the settings of another server, and
//              its result (`#/config-import?pull=<id>`). The file or the other
//              server was read on the screen before; the server keeps it for a
//              quarter of an hour. Nothing changes until "Import" is pressed,
//              and each thing is imported or refused on its own.
// =============================================================================

import { ApiBinary } from '/js/protocol/api-binary-shim.js';
import { I18n } from '/js/i18n.js';
import { Router } from '/js/router.js';
import { toast } from '/js/utils.js';
import { promptDialog } from '/js/lib/confirm-dialog.js';
import { inReadingOrder, keyOf, T } from '/js/modules/config-import/words.js';
import { changesHtml, loadingHtml, previewHtml, problemHtml, resultHtml } from '/js/modules/config-import/view.js';
import '/js/components/tf-alert.js';
import '/js/components/tf-button.js';
import '/js/components/tf-checkbox.js';
import '/js/components/tf-chip.js';
import '/js/components/tf-empty-state.js';
import { serverText } from '/js/protocol/server-words.js';

let root = null;
let pullId = '';
let preview = null;
// The settings of every kind of block, by its type: what the captions come from.
let templates = new Map();

const ConfigImportScreen = {
  get title() { return T('title'); },

  render: () => `<div class="config-import" data-role="config-import">${loadingHtml()}</div>`,

  async mount(params = {}) {
    root = document.querySelector('[data-role="config-import"]');
    root.addEventListener('click', onClick);
    root.addEventListener('change', onChange);
    pullId = params.pull ?? '';
    await load();
  },

  unmount() {
    root = null;
    preview = null;
    templates = new Map();
  },
};

const isExpired = (error) => /unknown pull_id/.test(serverText(error));

async function load() {
  const here = root;
  here.innerHTML = loadingHtml();
  try {
    const answer = await ApiBinary.one('environmentImportPreviewDiffRequest', { pullId });
    if (answer.changed.some((entry) => entry.table === 'flows')) templates = await readTemplates();
    if (root !== here) return;
    preview = { ...answer, order: inReadingOrder([...answer.added, ...answer.changed]), skipped: inReadingOrder(answer.skipped) };
    here.innerHTML = previewHtml(preview, answer.added, answer.changed);
  } catch (error) {
    console.error('[config-import]', error);
    if (root !== here) return;
    here.innerHTML = problemHtml(isExpired(error)
      ? { title: T('expired'), message: T('expired_hint') }
      : { title: T('load_failed'), message: T('load_failed_hint'), again: true });
  }
}

/** Without them the changes still show, only the settings of blocks have no captions. */
async function readTemplates() {
  const list = await ApiBinary.list('flowNodeTemplatesListRequest', { arrayKey: 'templates' }).catch(() => []);
  return new Map(list.map(({ nodeType, paramsSchema }) => {
    try {
      return [nodeType, JSON.parse(paramsSchema || '{}').properties ?? {}];
    } catch {
      return [nodeType, {}];
    }
  }));
}

const boxes = () => [...root.querySelectorAll('.config-import-list tf-checkbox')];
const chosenKeys = () => boxes().filter((box) => box.checked).map((box) => box.closest('[data-key]').dataset.key);

function onChange(event) {
  const box = event.target.closest('tf-checkbox');
  if (!box) return;
  if (box.dataset.act === 'all') boxes().forEach((one) => { one.checked = event.detail.checked; });
  const chosen = chosenKeys().length;
  const all = root.querySelector('[data-act="all"]');
  all.checked = chosen === boxes().length;
  all.indeterminate = chosen > 0 && chosen < boxes().length;
  const go = root.querySelector('[data-act="import"]');
  go.textContent = T('import', { count: chosen });
  go.toggleAttribute('disabled', !chosen);
}

function onClick(event) {
  const act = event.target.closest('[data-act]')?.dataset.act;
  if (act === 'back') void Router.navigate('settings', { tab: 'environment' });
  else if (act === 'reload') void load();
  else if (act === 'import') void importChosen();
  else if (!event.target.closest('tf-checkbox, .config-import-changes')) toggleChanges(event.target.closest('.can-open'));
}

function toggleChanges(row) {
  if (!row) return;
  const open = !row.classList.contains('is-open');
  row.classList.toggle('is-open', open);
  row.querySelector('.config-import-open').setAttribute('aria-expanded', String(open));
  if (open && !row.querySelector('.config-import-changes')) {
    const entry = preview.changed.find((changed) => keyOf(changed) === row.dataset.key);
    row.insertAdjacentHTML('beforeend', changesHtml(entry, templates));
  }
}

/** The name of the environment typed by the person, '' when it needs none, null when they gave up. */
async function confirmation(count) {
  if (!preview.needsConfirmation) return '';
  const word = preview.toEnvironment.toUpperCase();
  const typed = await promptDialog({
    title: T('confirm_title', { environment: word }),
    label: T('confirm_label', { word }),
    hint: T('confirm_hint', { count }),
    confirmLabel: T('import', { count }),
    cancelLabel: I18n.t('common.cancel'),
  });
  if (typed == null || typed.toUpperCase() === word) return typed && word;
  toast(T('confirm_wrong', { word }), 'error');
  return null;
}

async function importChosen() {
  const here = root;
  const chosen = chosenKeys();
  const confirmEnvironmentName = await confirmation(chosen.length);
  if (confirmEnvironmentName == null || root !== here) return;
  const go = here.querySelector('[data-act="import"]');
  go.setAttribute('disabled', '');
  go.textContent = T('importing');
  try {
    const result = await ApiBinary.action('environmentImportApplyRequest', {
      pullId, selectedResourceKeys: chosen, confirmEnvironmentName: confirmEnvironmentName || null,
    });
    if (root !== here) return;
    here.innerHTML = resultHtml({ imported: inReadingOrder(result.imported), failed: inReadingOrder(result.failed) });
    document.querySelector('#main')?.scrollTo?.(0, 0);
  } catch (error) {
    console.error('[config-import]', error);
    if (root !== here) return;
    if (isExpired(error)) {
      here.innerHTML = problemHtml({ title: T('expired'), message: T('expired_hint') });
      return;
    }
    toast(T('import_failed'), 'error');
    go.removeAttribute('disabled');
    go.textContent = T('import', { count: chosen.length });
  }
}

export default ConfigImportScreen;
