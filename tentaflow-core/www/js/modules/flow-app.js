// ===== File: modules/flow-app.js - an application with a form: fill it in, read what the flow made of it =====
//
// `#/flow-app?instance=<flow id>`. The author of the flow chose the fields (flows-builder/form-app.js). The
// work goes on without the page (dispatch/flow_apps.rs), so whoever comes back finds the result in the list.

import { ApiBinary } from '/js/protocol/api-binary-shim.js';
import { I18n } from '/js/i18n.js';
import { Router } from '/js/router.js';
import { byId, escapeAttr, escapeHtml, toast } from '/js/utils.js';
import { buildField, validateFields } from '/js/lib/actions/fields.js';
import { formatSize } from '/js/lib/generated-documents.js';
import { createRefresher } from '/js/lib/refresh.js';
import { UnreadableFile, sendFile } from '/js/lib/upload.js';
import { when } from '/js/lib/who-when.js';
import { showResult } from './flow-app/result.js';
import '/js/components/tf-alert.js';
import '/js/components/tf-button.js';
import '/js/components/tf-chip.js';
import '/js/components/tf-file-input.js';
import '/js/components/tf-spinner.js';

const T = (key, params) => I18n.t(`flow_app.${key}`, params);

const POLL_MS = 1500;
// The limit of the server for all files of one form.
const FILES_MAX = 25 * 1024 * 1024;
const LIVE = new Set(['waiting', 'running']);
const TONES = { waiting: 'info', running: 'info', done: 'ok', failed: 'err', cancelled: 'pending' };
const FAILURES = {
  data_protection_error: 'protection',
  model_not_found: 'model',
  service_unavailable: 'busy',
  rate_limit_exceeded: 'busy',
  timeout_error: 'timeout',
  interrupted: 'interrupted',
};
const KINDS = { Text: 'text', LongText: 'area', Number: 'number', Choice: 'select', YesNo: 'select', Date: 'date' };

// Grows with every page shown, so what comes back after the person went on is dropped.
let turn = 0;
let leaving = [];

const FlowAppScreen = {
  get title() { return T('title'); },
  render() {
    return '<div id="fa-root"><div class="img-busy"><tf-spinner size="md"></tf-spinner></div></div>';
  },
  async mount(params) { await open(params?.instance ?? ''); },
  unmount() { leave(); },
};

function leave() {
  turn += 1;
  leaving.splice(0).forEach((end) => end());
}

async function open(id) {
  leave();
  const mine = turn;
  try {
    const app = await ApiBinary.one('flowAppsGetRequest', { id });
    if (mine === turn) draw(id, app);
  } catch (err) {
    if (mine === turn) drawFailure(err, () => open(id));
  }
}

const back = `<tf-button variant="ghost" size="sm" icon="arrow-left" id="fa-back"></tf-button>`;

function bindBack() {
  const button = byId('fa-back');
  button.setAttribute('label', T('back'));
  button.addEventListener('click', () => Router.navigate('apps-home'));
}

function drawFailure(err, again) {
  const gone = err.code === 'NotFound';
  byId('fa-root').innerHTML = `${back}
    <tf-alert tone="danger" live inline-actions message="${escapeAttr(gone ? T('gone') : T('error', { message: err.message }))}">
      ${gone ? '' : `<div slot="actions"><tf-button variant="secondary" size="sm" id="fa-again">${escapeHtml(T('again'))}</tf-button></div>`}
    </tf-alert>`;
  byId('fa-again')?.addEventListener('click', again);
  bindBack();
}

/** A field for a file, with the same face as the ones of `buildField`. */
function fileField({ name, required }) {
  const el = document.createElement('div');
  el.className = 'tf-act__field tf-act__field--wide';
  const caption = document.createElement('div');
  caption.className = 'fa-caption';
  caption.textContent = `${name}${required ? ' *' : ''}`;
  const input = document.createElement('tf-file-input');
  input.setAttribute('icon', 'upload');
  input.setAttribute('label', T('file_pick'));
  const picked = document.createElement('div');
  picked.className = 'fa-hint';
  const error = document.createElement('div');
  error.className = 'tf-act__field-error';
  el.append(caption, input, picked, error);
  let file = null;
  input.addEventListener('change', (event) => {
    file = event.detail.files[0] ?? null;
    picked.textContent = file ? T('file_picked', { name: file.name, size: formatSize(file.size, I18n.getLanguage()) }) : '';
    error.textContent = '';
  });
  const markError = (message) => { error.textContent = message; };
  return {
    el,
    markError,
    file: () => file,
    validate() {
      if (!required || file) return true;
      markError(T('file_missing'));
      return false;
    },
    focus: () => input.querySelector('[role="button"]')?.focus(),
  };
}

function fieldOf(field) {
  const { id, name, kind, required, options = [] } = field;
  if (kind === 'File') return { ...field, control: fileField(field) };
  const control = buildField({
    key: id, label: name, required, kind: KINDS[kind] ?? 'text',
    ...(kind === 'YesNo' ? { options: [{ value: 'true', label: I18n.t('common.yes') }, { value: 'false', label: I18n.t('common.no') }] } : { options }),
    ...(kind === 'Number' ? { step: 'any' } : {}),
  });
  const read = () => {
    const value = control.read();
    if (value === '' || value === null) return null;
    return kind === 'YesNo' ? value === 'true' : value;
  };
  return { ...field, control, read };
}

function draw(id, app) {
  const mine = turn;
  const known = () => mine === turn;
  const fields = app.fields.map(fieldOf);
  const names = Object.fromEntries(app.fields.map((field) => [field.id, field.name]));
  const results = new Map();
  let runs = app.runs;
  let shown = runs.find((run) => LIVE.has(run.state))?.id ?? null;
  let sending = null;

  byId('fa-root').innerHTML = `${back}
    <div class="page-header"><div>
      <h1><svg class="icon"><use href="#i-file-text"/></svg>${escapeHtml(app.name)}</h1>
      <div class="sub">${escapeHtml(app.description)}</div>
    </div></div>
    <div class="fa-work">
      <section class="card fa-card">
        <div class="tf-act__fields" id="fa-fields"></div>
        <tf-alert id="fa-problem" tone="danger" live hidden></tf-alert>
        <div class="fa-send"><span class="fa-hint" id="fa-sending"></span><tf-button variant="primary" icon="play" id="fa-send"></tf-button></div>
      </section>
      <section class="card fa-card" id="fa-result" aria-live="polite"></section>
    </div>
    <section class="fa-before" id="fa-before"></section>`;
  bindBack();
  byId('fa-fields').append(...fields.map(({ control }) => control.el));

  const drawResult = () => {
    const host = byId('fa-result');
    const run = runs.find((one) => one.id === shown);
    const title = `<div class="fa-result-head"><h2>${escapeHtml(T('result'))}</h2>${run ? `<span class="fa-hint">${escapeHtml(when(Number(run.createdMs) / 1000))}</span>` : ''}</div>`;
    if (!run) {
      host.innerHTML = `${title}<p class="fa-hint">${escapeHtml(T('result_empty'))}</p>`;
    } else if (LIVE.has(run.state)) {
      host.innerHTML = `${title}<div class="fa-wait"><tf-spinner size="sm"></tf-spinner>${escapeHtml(T(`doing_${run.state}`))}</div>
        <p class="fa-hint">${escapeHtml(T('may_leave'))}</p>
        <div><tf-button variant="secondary" size="sm" icon="stop" data-stop>${escapeHtml(T('stop'))}</tf-button></div>`;
      host.querySelector('[data-stop]').addEventListener('click', () => end(run));
    } else if (run.state !== 'done') {
      const why = run.state === 'cancelled' ? T('stopped') : T(`failed_${FAILURES[run.error] ?? 'other'}`);
      host.innerHTML = `${title}<tf-alert tone="${run.state === 'cancelled' ? 'info' : 'danger'}" live message="${escapeAttr(why)}"></tf-alert>`;
    } else if (results.has(run.id)) {
      host.innerHTML = title;
      const place = document.createElement('div');
      place.className = 'fa-made';
      host.append(place);
      leaving.push(showResult(place, results.get(run.id), names));
    } else {
      host.innerHTML = `${title}<div class="fa-wait"><tf-spinner size="sm"></tf-spinner></div>`;
      load(run);
    }
  };

  const drawBefore = () => {
    byId('fa-before').innerHTML = runs.length ? `
      <h2>${escapeHtml(T('before'))}</h2><p class="fa-hint">${escapeHtml(T('before_hint'))}</p>
      <ul class="fa-runs">${runs.map((run) => `<li class="fa-run${run.id === shown ? ' is-shown' : ''}">
        <button type="button" class="fa-run__open" data-open="${escapeAttr(run.id)}"${run.id === shown ? ' aria-current="true"' : ''}>${escapeHtml(when(Number(run.createdMs) / 1000))}<tf-chip status="${TONES[run.state]}">${escapeHtml(T(`state_${run.state}`))}</tf-chip></button>
        ${LIVE.has(run.state) ? '' : `<tf-button variant="ghost" size="sm" icon="trash" data-drop="${escapeAttr(run.id)}" aria-label="${escapeAttr(T('delete'))}" title="${escapeAttr(T('delete'))}"></tf-button>`}
      </li>`).join('')}</ul>` : '';
  };

  const refresher = createRefresher({
    intervalMs: POLL_MS,
    run: async () => {
      const { runs: now } = await ApiBinary.one('flowAppsRunsRequest', { id });
      if (known()) take(now);
    },
  });
  leaving.push(() => refresher.dispose(), () => sending?.abort());

  /** The runs as the server has them now. */
  function take(now) {
    const before = runs.find((run) => run.id === shown)?.state;
    runs = now;
    if (runs.find((run) => run.id === shown)?.state !== before) drawResult();
    drawBefore();
    if (runs.some((run) => LIVE.has(run.state))) refresher.start();
    else refresher.stop();
  }

  const show = (runId) => {
    shown = runId;
    drawResult();
    drawBefore();
  };

  async function load(run) {
    try {
      const parts = [];
      let [offset, total, made] = [0, Infinity, null];
      while (offset < total) {
        made = await ApiBinary.one('flowAppsResultRequest', { id, runId: run.id, offset });
        if (!known()) return;
        total = Number(made.total);
        parts.push(made.bytes);
        offset += made.bytes.length;
        if (!made.bytes.length) break;
      }
      results.set(run.id, { mime: made.mime, name: made.name, blob: new Blob(parts, { type: made.mime ?? '' }), sent: when(Number(run.createdMs) / 1000) });
      if (shown === run.id) drawResult();
    } catch (err) {
      if (!known() || shown !== run.id) return;
      byId('fa-result').innerHTML = `<tf-alert tone="danger" live message="${escapeAttr(T('error', { message: err.message }))}"></tf-alert>`;
    }
  }

  async function end(run) {
    try {
      const { runs: now } = await ApiBinary.one('flowAppsStopRequest', { id, runId: run.id });
      if (!known()) return;
      if (!now.some((one) => one.id === shown)) shown = null;
      results.delete(run.id);
      runs = now;
      drawResult();
      take(now);
    } catch (err) {
      if (known()) toast(T('error', { message: err.message }), 'error');
    }
  }

  const button = byId('fa-send');
  const problem = (message) => {
    byId('fa-problem').hidden = !message;
    byId('fa-problem').setAttribute('message', message);
  };
  const busy = (on) => {
    button.toggleAttribute('disabled', on);
    button.setAttribute('label', T(on ? 'sending' : 'send'));
    if (!on) byId('fa-sending').textContent = '';
  };
  busy(false);

  button.addEventListener('click', async () => {
    problem('');
    if (!validateFields(fields.map(({ control }) => control))) return;
    const picked = fields.filter(({ kind, control }) => kind === 'File' && control.file());
    const size = picked.reduce((sum, { control }) => sum + control.file().size, 0);
    if (size > FILES_MAX) {
      picked[0].control.markError(T('files_too_large', { max: formatSize(FILES_MAX, I18n.getLanguage()) }));
      picked[0].control.focus();
      return;
    }
    busy(true);
    sending = new AbortController();
    const { signal } = sending;
    try {
      const files = [];
      for (const { id: field, control } of picked) {
        const file = control.file();
        const uploadId = await sendFile(file, { signal, onPart: (part) => { byId('fa-sending').textContent = T('sending_file', { name: file.name, percent: Math.round(part * 100) }); } });
        files.push({ field, uploadId, name: file.name, mime: file.type || 'application/octet-stream' });
      }
      const values = Object.fromEntries(fields.filter(({ kind }) => kind !== 'File').map(({ id: field, read }) => [field, read()]));
      const { run } = await ApiBinary.one('flowAppsStartRequest', { id, values, files });
      if (!known()) return;
      shown = run.id;
      runs = [run, ...runs];
      drawResult();
      take(runs);
      byId('fa-result').scrollIntoView?.({ block: 'nearest' });
    } catch (err) {
      if (!known()) return;
      if (err instanceof UnreadableFile) problem(T('file_unreadable', { name: err.message }));
      else if (err.reason?.code === 'busy') problem(T('failed_busy'));
      else if (err.reason?.code === 'field') problem(T('field_refused', err.reason.params));
      else problem(T('error', { message: err.message }));
    } finally {
      sending = null;
      if (known()) busy(false);
    }
  });

  byId('fa-before').addEventListener('click', (event) => {
    const opened = event.target.closest('[data-open]');
    const dropped = event.target.closest('[data-drop]');
    if (opened) show(opened.dataset.open);
    else if (dropped) end({ id: dropped.dataset.drop });
  });

  drawResult();
  take(runs);
}

export default FlowAppScreen;
