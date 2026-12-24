// ===== File: modules/catalog/engine-deploy-wizard.test.js - where the deploy wizard takes a model from =====
//
// A model of one's own is deployed like any other: only its place joins the request. A preset and a
// repository of HuggingFace are asked for exactly as before.

import { window } from '../../sdk-runtime/_dom-test-harness.js';
import { register } from 'node:module';
import test from 'node:test';
import assert from 'node:assert/strict';

for (const name of ['MutationObserver', 'ResizeObserver', 'Document', 'CSS']) globalThis[name] = window[name];
globalThis.localStorage ??= { getItem: () => null, setItem: () => {}, removeItem: () => {} };

// The manifest is written by the build; the wizard gets the two engines it is asked about here.
const docker = { deploy: { docker: { platforms: ['linux', 'macos'] } } };
const manifest = `export const SCHEMA_VERSION = 1; export const SERVICES = ${JSON.stringify([
  {
    engine: { id: 'vllm', name: 'vLLM', category: 'llm', model_from_disk: 'folder', default_port: 8000 },
    ...docker,
    model_preset: [{ id: 'bielik', display_name: 'Bielik 11B', repo: 'speakleash/Bielik-11B', recommended: true }],
  },
  { engine: { id: 'llama-cpp', name: 'llama.cpp', category: 'llm', model_from_disk: 'gguf', default_port: 8000 }, ...docker, model_preset: [] },
  { engine: { id: 'ollama', name: 'Ollama', category: 'llm', default_port: 11434 }, ...docker, model_preset: [{ id: 'q', repo: 'org/q' }] },
])};`;
register(`data:text/javascript,${encodeURIComponent(`
  export async function resolve(spec, ctx, next) {
    if (spec === '/js/generated/services-manifest.js') return { url: ${JSON.stringify(`data:text/javascript,${encodeURIComponent(manifest)}`)}, shortCircuit: true };
    return next(spec, ctx);
  }`)}`, import.meta.url);

const { I18n } = await import('../../i18n.js');
await I18n.setLanguage('pl').catch(() => {});
const { ApiBinary } = await import('../../protocol/api-binary-shim.js');
const { openDeployWizard, close } = await import('./engine-deploy-wizard.js');

const NODES = [
  { nodeId: 'n1', hostname: 'serwer-1', isLocal: true, platform: 'linux', gpus: [] },
  { nodeId: 'n2', hostname: 'serwer-2', source: 'trusted', platform: 'linux', gpus: [] },
];
const tick = (ms = 20) => new Promise((resolve) => { setTimeout(resolve, ms); });
const byId = (id) => document.getElementById(id);
const text = (el) => el.textContent.replace(/\s+/g, ' ').trim();
const waits = () => byId('edw-next').hasAttribute('disabled');
const press = async (id) => { byId(id).click(); await tick(); };
const tab = async (value) => {
  byId('edw-model-tabs').dispatchEvent(new CustomEvent('change', { bubbles: true, detail: { value } }));
  await tick();
};
const write = (id, value) => {
  byId(id).value = value;
  byId(id).dispatchEvent(new CustomEvent('input', { bubbles: true, detail: { value } }));
};

/** Opens the wizard at the step of the model against a server that answers `answers`; returns what it was asked. */
async function open(t, engineId, answers = {}, { node = 'n1' } = {}) {
  const asked = [];
  ApiBinary.list = async () => NODES;
  ApiBinary.one = async () => ({ members: [] });
  ApiBinary.action = async (kind, payload, options) => {
    asked.push({ kind, payload, to: options?.targetNodeId });
    const answer = await answers[kind]?.(payload, asked);
    if (answer instanceof Error) throw answer;
    return answer ?? {};
  };
  t.after(async () => { close(); await tick(300); document.querySelectorAll('tf-window, .tf-window-backdrop, .toast').forEach((el) => el.remove()); });
  await openDeployWizard(engineId, { nodeId: node });
  await press('edw-next');
  return asked;
}

const of = (asked, kind) => asked.filter((request) => request.kind === kind);

/** Goes through the steps that are left and gives the config the deploy was asked with. */
async function deployed(asked) {
  for (let i = 0; i < 6 && byId('edw-next'); i += 1) await press('edw-next');
  await press('edw-deploy');
  return JSON.parse(of(asked, 'serviceManifestDeployRequest').at(-1).payload.configJson);
}

const FOUND = { model: { path: '/dane/modele/final', name: 'final', files: 4, sizeBytes: 10_200_547_328 } };

test('a preset is deployed as before, and an engine that reads no folder has no new tabs', async (t) => {
  const asked = await open(t, 'vllm');
  assert.deepEqual([...document.querySelectorAll('#edw-model-tabs tf-tab')].map((el) => el.id), ['preset', 'hf', 'upload', 'path']);
  const config = await deployed(asked);
  assert.equal(config.model_preset_id, 'bielik');
  assert.equal(config.model_repo, null);
  assert.ok(!('local_model' in config));
  assert.ok(of(asked, 'deployVllmRecommendRequest').every(({ payload, to }) => !('local_model' in payload) && !to));
  close();
  await open(t, 'ollama');
  assert.deepEqual([...document.querySelectorAll('#edw-model-tabs tf-tab')].map((el) => el.id), ['preset', 'hf']);
});

test('a folder of the server is looked at where the service will run, and deployed under its name', async (t) => {
  const asked = await open(t, 'vllm', { localModelCheckRequest: () => FOUND }, { node: 'n2' });
  await tab('path');
  await press('edw-next');
  assert.ok(byId('edw-local-path'), 'without a model there is no next step');
  assert.ok(byId('edw-local-path').getAttribute('label').includes('serwer-2'));

  write('edw-local-path', '/dane/modele/final');
  await tick(600);
  assert.deepEqual(of(asked, 'localModelCheckRequest'), [{ kind: 'localModelCheckRequest', payload: { engineId: 'vllm', path: '/dane/modele/final' }, to: 'n2' }]);
  assert.match(text(byId('edw-local-found')), /Znaleziony model: final 4 pliki · 9,5 GB · pasuje do vLLM/);
  write('edw-local-name', 'raporty ż');
  await press('edw-next');
  assert.ok(byId('edw-local-name'), 'a name the engine would not take stops here');
  write('edw-local-name', 'raporty');
  const config = await deployed(asked);
  assert.equal(config.local_model, '/dane/modele/final');
  assert.equal(config.model_repo, 'raporty');
  assert.equal(config.model_preset_id, null);
  const reads = of(asked, 'deployVllmRecommendRequest');
  assert.ok(reads.every(({ payload, to }) => payload.local_model === '/dane/modele/final' && payload.model === 'raporty' && to === 'n2'));
});

test('a preset chosen after a folder is the preset again, and another server knows nothing of the folder', async (t) => {
  const asked = await open(t, 'vllm', { localModelCheckRequest: () => FOUND });
  await tab('path');
  write('edw-local-path', '/dane/modele/final');
  await tick(600);
  await press('edw-next');
  await press('edw-back');
  assert.match(text(byId('edw-local-found')), /Znaleziony model/);
  await tab('preset');
  await press('edw-next');
  assert.ok(byId('edw-model-tabs'), 'the folder is not taken from the tab of the presets');
  document.querySelector('.model-item[data-preset-id]').click();
  await tick();
  await press('edw-back');
  byId('edw-node-select').dispatchEvent(new CustomEvent('change', { detail: { value: 'n2' } }));
  await press('edw-next');
  await tab('path');
  await tick();
  assert.equal(of(asked, 'localModelCheckRequest').at(-1).to, 'n2', 'the same path is looked for on the other server');
  await tab('preset');
  const config = await deployed(asked);
  assert.equal(config.model_preset_id, 'bielik');
  assert.ok(!('local_model' in config));
});

test('what is wrong with a path is said under it, and one of several files is chosen from a list', async (t) => {
  const files = [{ path: '/m/a-Q4_K_M.gguf', sizeBytes: 2048 }, { path: '/m/a-Q8_0.gguf', sizeBytes: 4096 }];
  await open(t, 'llama-cpp', {
    localModelCheckRequest: ({ path }) => ({
      '/m': { choices: files },
      '/m/a-Q8_0.gguf': { model: { path: '/m/a-Q8_0.gguf', name: 'a-Q8_0', files: 1, sizeBytes: 4096 } },
    }[path] ?? { refusal: { problem: 'missing_file', detail: 'a-00002-of-00002.gguf' } }),
  });
  await tab('path');
  write('edw-local-path', '/x');
  assert.ok(!waits());
  await tick(600);
  assert.equal(byId('edw-local-path').getAttribute('error'), 'Model nie jest kompletny. Brakuje pliku a-00002-of-00002.gguf.');
  write('edw-local-path', '/m');
  assert.equal(byId('edw-local-path').getAttribute('error'), '');
  await tick(600);
  const items = [...document.querySelectorAll('[data-local-choice]')];
  assert.deepEqual(items.map(text), ['a-Q4_K_M.gguf 2 KB', 'a-Q8_0.gguf 4 KB']);
  items[1].click();
  await tick();
  assert.equal(byId('edw-local-path').value, '/m/a-Q8_0.gguf');
  assert.match(text(byId('edw-local-found')), /Znaleziony model: a-Q8_0 1 plik · 4 KB · pasuje do llama\.cpp/);
});

/** A folder as the browser hands it over. */
function pickFolder(files) {
  const list = Object.entries(files).map(([path, body]) => ({ path, file: new File([body], path.split('/').pop()) }));
  byId('edw-local-files').dispatchEvent(new CustomEvent('change', {
    bubbles: true, detail: { files: list.map(({ file }) => file), paths: list.map(({ path }) => path) },
  }));
}

/** The server's side of an upload, kept as text. */
function uploads() {
  const kept = {};
  return {
    kept,
    localModelUploadStartRequest: ({ files }) => { files.forEach(({ path }) => { kept[path] = ''; }); return { uploadId: 'u1' }; },
    localModelUploadChunkRequest: async ({ file, offset, bytes }) => {
      const path = Object.keys(kept)[file];
      if (kept[path].length === offset) kept[path] += new TextDecoder().decode(bytes);
      return { receivedBytes: kept[path].length };
    },
    localModelUploadFinishRequest: () => ({ model: { path: '/models/uploaded/Bielik-raporty', name: 'Bielik-raporty', files: 2, sizeBytes: 17 } }),
  };
}

test('a folder of this computer is sent piece by piece, over a broken connection too', async (t) => {
  const server = uploads();
  let lost = 0;
  const add = server.localModelUploadChunkRequest;
  server.localModelUploadChunkRequest = async (piece) => {
    const answer = await add(piece);
    // The server has the piece; the page never hears of it.
    if (piece.file === 1 && !lost) { lost += 1; throw Object.assign(new Error('offline'), { code: 'Disconnected' }); }
    return answer;
  };
  const asked = await open(t, 'vllm', server);
  await tab('upload');
  pickFolder({ 'Bielik raporty/model.safetensors': 'weights', 'Bielik raporty/config.json': '{"a": "ab"}'.slice(0, 10), 'Bielik raporty/.git/HEAD': 'x', 'Bielik raporty/.DS_Store': 'x' });
  assert.equal(byId('edw-local-name').value, 'Bielik-raporty');
  assert.deepEqual([...document.querySelectorAll('.model-item-name')].map(text), ['config.json', 'model.safetensors']);
  await press('edw-local-send');
  assert.ok(waits(), 'the wizard waits for the files');
  assert.match(text(byId('edw-local-progress')), /Nie ma połączenia z serwerem/);
  await tick(1100);
  assert.deepEqual(server.kept, { 'config.json': '{"a": "ab"', 'model.safetensors': 'weights' });
  assert.deepEqual(of(asked, 'localModelUploadStartRequest')[0].payload, {
    engineId: 'vllm', name: 'Bielik-raporty', files: [{ path: 'config.json', size: 10 }, { path: 'model.safetensors', size: 7 }],
  });
  assert.ok(!waits());
  assert.match(text(byId('edw-local-model')), /Wgrany model: Bielik-raporty 2 pliki · 17 B · pasuje do vLLM/);
  const config = await deployed(asked);
  assert.equal(config.local_model, '/models/uploaded/Bielik-raporty');
  assert.equal(config.model_repo, 'Bielik-raporty');
  assert.equal(of(asked, 'localModelUploadCancelRequest').length, 0);
});

test('an upload the server refuses says why and keeps the picked files', async (t) => {
  let answer = { refusal: { problem: 'name_taken', detail: '/models/uploaded/a' } };
  const asked = await open(t, 'vllm', { localModelUploadStartRequest: () => answer });
  await tab('upload');
  pickFolder({ 'a/config.json': '{}', 'a/model.safetensors': 'w' });
  await press('edw-local-send');
  assert.match(text(byId('edw-local-model')), /Na serwerze serwer-1 jest już wgrany model o tej nazwie, w folderze \/models\/uploaded\/a/);
  answer = { refusal: { problem: 'no_space', detail: '1073741824' } };
  await press('edw-local-send');
  assert.match(text(byId('edw-local-model')), /Wolne jest 1 GB, a model ma 3 B/);
  assert.equal(document.querySelectorAll('.model-item').length, 2);
  await press('edw-next');
  assert.ok(byId('edw-local-send'), 'and there is no next step without the model');
  assert.equal(of(asked, 'localModelUploadCancelRequest').length, 0);
});

test('closing the window during an upload asks first, and then ends it on the server', async (t) => {
  const server = uploads();
  let go;
  server.localModelUploadChunkRequest = () => new Promise((resolve) => { go = resolve; });
  const asked = await open(t, 'vllm', server);
  await tab('upload');
  pickFolder({ 'a/config.json': '{}', 'a/model.safetensors': 'w' });
  await press('edw-local-send');
  const question = () => document.querySelector('.tf-window--confirm');
  await press('edw-cancel');
  assert.match(text(question()), /Model nie jest jeszcze cały na serwerze/);
  question().close();
  await tick(300);
  assert.ok(byId('engine-deploy-wizard') !== null && waits(), 'the upload goes on');
  document.querySelector('#engine-deploy-wizard').close();
  await tick();
  // happy-dom does not bring a click of a slotted button to the footer it lies in.
  question().dispatchEvent(new CustomEvent('action', { detail: { action: 'confirm' } }));
  await tick(300);
  assert.ok(!byId('engine-deploy-wizard'));
  assert.deepEqual(of(asked, 'localModelUploadCancelRequest').map(({ payload }) => payload), [{ uploadId: 'u1' }]);
  go({ receivedBytes: 2 });
  await tick();
  assert.equal(of(asked, 'localModelUploadChunkRequest').length, 1, 'nothing is sent after it');
});

test('a dropped folder gives every file under it with its path', async () => {
  const entry = (name, inner) => (typeof inner === 'string'
    ? { name, isFile: true, file: (done) => done(new File([inner], name)) }
    : {
      name,
      isFile: false,
      createReader() {
        const batches = [...inner.map((one) => [one]), []];
        return { readEntries: (done) => done(batches.shift()) };
      },
    });
  const picker = document.createElement('tf-file-input');
  picker.setAttribute('folder', '');
  document.body.append(picker);
  assert.ok(picker.querySelector('input').hasAttribute('webkitdirectory'));
  const picked = new Promise((resolve) => { picker.addEventListener('change', (e) => resolve(e.detail)); });
  const drop = new Event('drop', { cancelable: true });
  const folder = entry('model', [entry('config.json', '{}'), entry('1_Pooling', [entry('config.json', '[]')])]);
  drop.dataTransfer = { items: [{ webkitGetAsEntry: () => folder }], files: [] };
  picker.querySelector('.tf-file-input-dropzone').dispatchEvent(drop);
  const { files, paths } = await picked;
  assert.deepEqual(paths, ['model/config.json', 'model/1_Pooling/config.json']);
  assert.deepEqual(files.map(({ name }) => name), ['config.json', 'config.json']);
  picker.remove();
});
