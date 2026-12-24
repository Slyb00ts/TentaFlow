// =============================================================================
// File: modules/catalog/local-model.js
// Purpose: Two of the places the deploy wizard takes a model from: this computer
//       ("upload") and a folder of the server ("path"). Both end with a model the
//       server has looked at, so the wizard goes on only with one the engine can load.
//       The files of an upload go one after another in pieces; a piece whose answer
//       was lost is asked about again, so a broken connection costs no work.
// Example: const own = new LocalModels({ engine, node, changed, alive });
//          box.innerHTML = own.html(); own.show('path'); own.model('path') -> { path, name }
// =============================================================================

import { escapeHtml, escapeAttr, fmtDuration } from '/js/utils.js';
import { ApiBinary } from '/js/protocol/api-binary-shim.js';
import { I18n } from '/js/i18n.js';
import '/js/components/tf-button.js';
import '/js/components/tf-input.js';
import '/js/components/tf-file-input.js';
import '/js/components/tf-progress-bar.js';

/** Fits into one frame (2 MiB) with everything around it. */
const PIECE_BYTES = 1_500_000;
const TYPING_MS = 500;
const RETRY_FIRST_MS = 1000;
const RETRY_LAST_MS = 15_000;
/** The speed is that of the last while, not of the whole upload: networks change. */
const SPEED_OVER_MS = 20_000;
const SPEED_AFTER_MS = 3000;
const PAINT_EVERY_MS = 250;

/** What an engine reads (`DiskModel` of its manifest) -> how its files are picked. */
const KINDS = {
  folder: { text: 'folder', format: 'safetensors' },
  'safetensors-folder': { text: 'folder', format: 'safetensors' },
  gguf: { text: 'file', format: 'GGUF', accept: '.gguf' },
  ggml: { text: 'file', format: 'GGML (.bin)', accept: '.bin' },
};

/** Answers after which the same request may well succeed; the other ones it only repeats. */
const PASSING = new Set([undefined, 'Disconnected', 'NodeUnreachable', 'StreamCancelled', 'RateLimited']);

const T = (key, vars) => I18n.t(`wizard.localModel.${key}`, vars);
const pause = (ms) => new Promise((resolve) => { setTimeout(resolve, ms); });

function size(bytes) {
  const units = ['B', 'KB', 'MB', 'GB', 'TB'];
  let value = Number(bytes) || 0;
  let unit = 0;
  while (value >= 1023.95 && unit < units.length - 1) { value /= 1024; unit += 1; }
  const digits = value < 100 && unit > 0 ? 1 : 0;
  return `${new Intl.NumberFormat(I18n.getLanguage(), { maximumFractionDigits: digits }).format(value)} ${units[unit]}`;
}

/** The same rule as the server's: a name travels in requests and in arguments of the engine. */
const NAME = /^[A-Za-z0-9_](?:[A-Za-z0-9_.-]*[A-Za-z0-9_])?$/;
/** A model of the HuggingFace cache keeps its name there, `organisation/model`. */
const NAME_ON_SERVER = /^[A-Za-z0-9_](?:[A-Za-z0-9_./-]*[A-Za-z0-9_])?$/;
const named = (raw) => raw.replace(/[^A-Za-z0-9_.-]/g, '-').replace(/^[-.]+|[-.]+$/g, '');
const SPLIT = /-\d+-of-\d+$/;

export class LocalModels {
  /**
   * @param {object} opts
   * @param {object} opts.engine  - the engine of the manifest, with `model_from_disk`
   * @param {() => {id: string, name: string, isLocal: boolean}} opts.node - where the service will run
   * @param {() => void} opts.changed - `busy()` or `model()` may answer something else now
   * @param {() => boolean} opts.alive - whether the wizard is still on the page
   */
  constructor({ engine, node, changed, alive }) {
    this.engine = engine;
    this.kind = KINDS[engine.model_from_disk];
    this.node = node;
    this.changed = changed;
    this.alive = alive;
    this.onPath = { typed: '', name: '', checking: 0, found: null, problem: '' };
    this.upload = this._nothingPicked();
    this.run = null;
    this._beforeUnload = (e) => e.preventDefault();
  }

  // ---- What the wizard asks -------------------------------------------------

  handles(mode) { return mode === 'upload' || mode === 'path'; }

  get uploading() { return this.run !== null; }

  /** While this is true the wizard does not go on. */
  busy(mode) { return this.uploading || (mode === 'path' && this.onPath.checking > 0); }

  /** The model to deploy, or null while there is none. */
  model(mode) {
    const { found, name } = mode === 'path' ? this.onPath : mode === 'upload' ? this.upload : {};
    return found?.model && NAME_ON_SERVER.test(name) ? { path: found.model.path, name } : null;
  }

  /** Why `model()` has none. */
  missing(mode) {
    const { found, problem } = mode === 'path' ? this.onPath : this.upload;
    if (found?.model) return T('name_wrong');
    if (found?.choices?.length) return T('choose');
    return problem || T(mode === 'path' ? `needed_path_${this.kind.text}` : 'needed_upload');
  }

  html() { return '<div id="edw-local-model"></div>'; }

  show(mode) {
    this.mode = mode;
    this.box = document.getElementById('edw-local-model');
    if (!this.box) return;
    if (mode === 'path') this._showPath();
    else this._showUpload();
  }

  /** Another server was chosen: what was found or sent lies on the former one. */
  forget() {
    this.stop();
    Object.assign(this.onPath, { checking: 0, found: null, problem: '' });
    if (this.upload.found) this.upload = this._nothingPicked();
  }

  /** Ends an upload; the picked files stay, to be sent again. */
  stop() {
    const { run } = this;
    if (!run) return;
    this._ended();
    this._backToFiles('');
    if (run.uploadId) this._ask('localModelUploadCancelRequest', { uploadId: run.uploadId }, run.node).catch(() => {});
  }

  _ask(kind, payload, node = this.node()) {
    return ApiBinary.action(kind, payload, node.isLocal ? undefined : { targetNodeId: node.id });
  }

  /** A refusal of the server in the words of the wizard. */
  _refused({ problem, detail }) {
    const { name } = this.node();
    const wanted = this.upload.files.reduce((sum, { file }) => sum + file.size, 0);
    const vars = { node: name, engine: this.engine.name, format: this.kind.format, detail };
    if (problem === 'no_space') Object.assign(vars, { free: size(detail), size: size(wanted) });
    return T(`problem.${problem}`, vars);
  }

  _card(title, model) {
    const facts = [T('files', { count: model.files }), size(model.sizeBytes), T('fits', { engine: this.engine.name })];
    return `
      <div class="model-list">
        <div class="model-item selected">
          <div class="model-item-main">
            <div class="model-item-name">${escapeHtml(title)}</div>
            <div class="model-item-info">${escapeHtml(facts.join(' · '))}</div>
          </div>
        </div>
      </div>`;
  }

  _nameField(name, attrs = '') {
    return `
      <div class="form-group">
        <tf-input id="edw-local-name" type="text" maxlength="96" autocomplete="off" label="${escapeAttr(T('name'))}"
          hint="${escapeAttr(T('name_hint'))}" value="${escapeAttr(name)}" ${attrs}></tf-input>
      </div>`;
  }

  _bindName(state, rule) {
    const field = this.box.querySelector('#edw-local-name');
    field?.addEventListener('input', (e) => {
      state.name = String(e.detail?.value ?? field.value).trim();
      field.setAttribute('error', rule.test(state.name) ? '' : T('name_wrong'));
      this.changed();
    });
  }

  // ---- A folder of the server -----------------------------------------------

  _showPath() {
    const state = this.onPath;
    this.box.innerHTML = `
      <div class="form-group">
        <tf-input id="edw-local-path" type="text" autocomplete="off" spellcheck="false"
          label="${escapeAttr(T(`path_${this.kind.text}`, { node: this.node().name }))}"
          placeholder="${escapeAttr(T(`path_example_${this.kind.text}`))}" value="${escapeAttr(state.typed)}"></tf-input>
      </div>
      <div id="edw-local-found"></div>`;
    const field = this.box.querySelector('#edw-local-path');
    field.addEventListener('input', (e) => {
      state.typed = String(e.detail?.value ?? field.value).trim();
      clearTimeout(this._typing);
      Object.assign(state, { found: null, problem: '' });
      this._showFound();
      if (state.typed) this._typing = setTimeout(() => this._check(), TYPING_MS);
    });
    this._showFound();
    if (state.typed && !state.found && !state.problem && !state.checking) this._check();
  }

  async _check() {
    const state = this.onPath;
    const asked = state.typed;
    const node = this.node();
    const stale = () => state.typed !== asked || this.node().id !== node.id;
    state.checking += 1;
    this._showFound();
    try {
      const found = await this._ask('localModelCheckRequest', { engineId: this.engine.id, path: asked });
      if (stale()) return;
      state.found = found;
      state.problem = found.refusal ? this._refused(found.refusal) : '';
      state.name = found.model?.name ?? '';
    } catch (err) {
      if (!stale()) state.problem = err.message;
    } finally {
      state.checking = Math.max(0, state.checking - 1);
      this._showFound();
    }
  }

  _showFound() {
    this.changed();
    const box = this.mode === 'path' ? this.box?.querySelector('#edw-local-found') : null;
    if (!box) return;
    const { found, problem, checking } = this.onPath;
    this.box.querySelector('#edw-local-path').setAttribute('error', problem);
    if (found?.model) {
      box.innerHTML = `
        ${this._card(T('found', { name: found.model.name }), found.model)}
        <p class="form-hint">${escapeHtml(T('stays'))}</p>
        ${this._nameField(this.onPath.name)}`;
      this._bindName(this.onPath, NAME_ON_SERVER);
    } else if (found?.choices?.length) {
      const items = found.choices.map(({ path, sizeBytes }) => `
        <div class="model-item" data-local-choice="${escapeAttr(path)}">
          <div class="model-item-main">
            <div class="model-item-name mono">${escapeHtml(path.split(/[\\/]/).pop())}</div>
            <div class="model-item-info">${escapeHtml(size(sizeBytes))}</div>
          </div>
        </div>`).join('');
      box.innerHTML = `<p class="form-hint">${escapeHtml(T('choose'))}</p><div class="model-list">${items}</div>`;
      box.querySelectorAll('[data-local-choice]').forEach((item) => item.addEventListener('click', () => {
        Object.assign(this.onPath, { typed: item.dataset.localChoice, found: null });
        this._showPath();
      }));
    } else {
      box.innerHTML = checking ? `<p class="form-hint">${escapeHtml(T('checking'))}</p>` : '';
    }
  }

  // ---- A model of this computer ---------------------------------------------

  _nothingPicked(problem = '') { return { files: [], name: '', found: null, problem }; }

  _showUpload() {
    const { files, name, found, problem } = this.upload;
    if (found?.model) {
      this.box.innerHTML = `
        ${this._card(T('uploaded', { name }), found.model)}
        <tf-button id="edw-local-other" variant="ghost">${escapeHtml(T('other'))}</tf-button>`;
    } else if (files.length) {
      this._showFiles(files, name, problem);
    } else {
      const folder = this.kind.text === 'folder';
      this.box.innerHTML = `
        <tf-file-input id="edw-local-files" icon="upload" label="${escapeAttr(T(`drop_${this.kind.text}`, { format: this.kind.accept }))}"
          hint="${escapeAttr(T('drop_hint', { node: this.node().name }))}"
          ${folder ? 'folder' : `multiple accept="${this.kind.accept}"`}></tf-file-input>
        ${problem ? `<div class="adv-error-box" role="alert">${escapeHtml(problem)}</div>` : ''}`;
      const picker = this.box.querySelector('#edw-local-files');
      picker.addEventListener('change', (e) => this._take(e.detail.files, e.detail.paths));
    }
    this.box.querySelector('#edw-local-other')?.addEventListener('click', () => {
      this.upload = this._nothingPicked();
      this._showUpload();
      this.changed();
    });
  }

  _showFiles(files, name, problem) {
    const all = files.reduce((sum, { file }) => sum + file.size, 0);
    const rows = files.map(({ path }) => `
      <div class="model-item">
        <div class="model-item-main">
          <div class="model-item-name mono">${escapeHtml(path)}</div>
          <div class="model-item-info" data-local-file></div>
        </div>
      </div>`).join('');
    this.box.innerHTML = `
      ${this._nameField(name, this.uploading ? 'disabled' : '')}
      <div class="model-list">${rows}</div>
      ${this.uploading ? `
        <tf-progress-bar size="sm" value="0" style="margin-top:12px"></tf-progress-bar>
        <p class="form-hint" id="edw-local-progress" role="status"></p>
        <tf-button id="edw-local-stop" variant="ghost">${escapeHtml(T('stop'))}</tf-button>` : `
        ${problem ? `<div class="adv-error-box" role="alert">${escapeHtml(problem)}</div>` : ''}
        <div style="display:flex;gap:8px;margin-top:12px">
          <tf-button id="edw-local-send" variant="primary" icon="upload">${escapeHtml(T('send', { size: size(all) }))}</tf-button>
          <tf-button id="edw-local-other" variant="ghost">${escapeHtml(T('other'))}</tf-button>
        </div>`}`;
    this._rows = [...this.box.querySelectorAll('[data-local-file]')];
    this._paint(true);
    this._bindName(this.upload, NAME);
    this.box.querySelector('#edw-local-send')?.addEventListener('click', () => this._send());
    this.box.querySelector('#edw-local-stop')?.addEventListener('click', () => this.stop());
  }

  _take(files, paths) {
    let list = [...files].map((file, i) => ({ file, path: paths?.[i] ?? file.name, sent: 0 }));
    let name = '';
    // The folder that was picked is the model itself, so it is no part of the paths in it.
    const top = list[0]?.path.split('/')[0];
    if (paths && list.every(({ path }) => path.startsWith(`${top}/`))) {
      name = named(top);
      list = list.map((item) => ({ ...item, path: item.path.slice(top.length + 1) }));
    } else if (!paths && list.length) {
      name = named(list[0].path.replace(/\.[^.]+$/, '').replace(SPLIT, ''));
    }
    // `.git`, `.cache` and `.DS_Store` are not of the model.
    list = list.filter(({ path }) => !path.split('/').some((part) => part.startsWith('.')));
    list.sort((a, b) => (a.path < b.path ? -1 : 1));
    this.upload = { ...this._nothingPicked(list.length ? '' : T('nothing_read')), files: list, name };
    this._showUpload();
  }

  /** Back to the picked files, with what went wrong. */
  _backToFiles(problem) {
    this.upload.files.forEach((item) => { item.sent = 0; });
    this.upload.problem = problem;
    if (this.mode === 'upload' && this.box?.isConnected) this._showUpload();
    this.changed();
  }

  _ended() {
    this.run = null;
    window.removeEventListener('beforeunload', this._beforeUnload);
  }

  async _send() {
    const { upload } = this;
    if (!NAME.test(upload.name)) {
      this.box.querySelector('#edw-local-name').setAttribute('error', T('name_wrong'));
      return;
    }
    const run = { node: this.node(), uploadId: null, offline: false, speed: [] };
    this.run = run;
    window.addEventListener('beforeunload', this._beforeUnload);
    this._showUpload();
    this.changed();
    try {
      await this._sendAll(run, upload);
      if (this.run !== run) return;
      this._ended();
      if (this.mode === 'upload' && this.box?.isConnected) this._showUpload();
      this.changed();
    } catch (err) {
      if (this.run !== run) return;
      this.stop();
      this._backToFiles(err.message);
    }
  }

  async _sendAll(run, upload) {
    const files = upload.files.map(({ path, file }) => ({ path, size: file.size }));
    const start = this._accepted(await this._ask('localModelUploadStartRequest', { engineId: this.engine.id, name: upload.name, files }, run.node));
    run.uploadId = start.uploadId;
    if (this.run !== run) {
      // Stopped while the server was opening it.
      await this._ask('localModelUploadCancelRequest', { uploadId: run.uploadId }, run.node);
      return;
    }
    for (const [number, item] of upload.files.entries()) {
      while (item.sent < item.file.size) {
        const bytes = await this._read(item);
        const piece = { uploadId: run.uploadId, file: number, offset: item.sent, bytes };
        const answer = this._accepted(await this._insist(run, 'localModelUploadChunkRequest', piece));
        if (!answer) return;
        item.sent = answer.receivedBytes;
        this._paint();
      }
    }
    const found = this._accepted(await this._insist(run, 'localModelUploadFinishRequest', { uploadId: run.uploadId }));
    if (found) upload.found = found;
  }

  _accepted(answer) {
    if (answer?.refusal) throw new Error(this._refused(answer.refusal));
    return answer;
  }

  async _read({ file, path, sent }) {
    try {
      return new Uint8Array(await file.slice(sent, sent + PIECE_BYTES).arrayBuffer());
    } catch {
      throw new Error(T('read_failed', { file: path }));
    }
  }

  /** Asks until there is an answer; null once the upload was stopped meanwhile. */
  async _insist(run, kind, payload) {
    for (let wait = RETRY_FIRST_MS; ; wait = Math.min(wait * 2, RETRY_LAST_MS)) {
      if (!this.alive()) this.stop();
      if (this.run !== run) return null;
      try {
        const answer = await this._ask(kind, payload, run.node);
        run.offline = false;
        return this.run === run ? answer : null;
      } catch (err) {
        if (!PASSING.has(err.code)) throw err;
        Object.assign(run, { offline: true, speed: [] });
        this._paint(true);
        await pause(wait);
      }
    }
  }

  _paint(now = false) {
    if (this.mode !== 'upload' || !this.box?.isConnected || !this._rows) return;
    if (!now && Date.now() - this._painted < PAINT_EVERY_MS) return;
    this._painted = Date.now();
    const { files } = this.upload;
    files.forEach(({ file, sent }, i) => {
      const state = !this.uploading ? '' : sent >= file.size ? T('file_done') : sent ? `${Math.floor((sent / file.size) * 100)}%` : T('file_waits');
      const text = [size(file.size), state].filter(Boolean).join(' · ');
      if (this._rows[i].textContent !== text) this._rows[i].textContent = text;
    });
    if (!this.uploading) return;
    const all = files.reduce((sum, { file }) => sum + file.size, 0);
    const sent = files.reduce((sum, item) => sum + item.sent, 0);
    this.box.querySelector('tf-progress-bar').setAttribute('value', String(all ? (sent / all) * 100 : 100));
    const left = this._timeLeft(sent, all);
    this.box.querySelector('#edw-local-progress').textContent = this.run.offline
      ? T('offline')
      : [T('progress', { sent: size(sent), all: size(all) }), left && T('time_left', { time: left })].filter(Boolean).join(' ');
  }

  _timeLeft(sent, all) {
    const { speed } = this.run;
    const at = Date.now();
    speed.push({ at, sent });
    while (at - speed[0].at > SPEED_OVER_MS) speed.shift();
    const ms = at - speed[0].at;
    const bytes = sent - speed[0].sent;
    return ms >= SPEED_AFTER_MS && bytes > 0 ? fmtDuration(((all - sent) * ms) / bytes, I18n.getLanguage()) : '';
  }
}
