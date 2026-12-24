// ===== File: modules/flow-app.test.js - filling in the form of an application and reading its result =====

import { window } from './tentabus/_test-setup.js';
import { afterEach, test } from 'node:test';
import assert from 'node:assert/strict';

globalThis.Document ??= window.Document;
globalThis.location ??= { origin: 'https://szpital.example:8090' };
await import('/js/components/index.js');
const { ApiBinary } = await import('/js/protocol/api-binary-shim.js');
const { default: Screen } = await import('/js/modules/flow-app.js');
const { valueNode } = await import('/js/modules/flow-app/result.js');

const settle = (ms = 15) => new Promise((resolve) => setTimeout(resolve, ms));
const byId = (id) => document.getElementById(id);
afterEach(() => { Screen.unmount(); document.body.replaceChildren(); });

const FIELDS = [
  { id: 'wiek', name: 'Wiek', kind: 'Number', required: true, options: [] },
  { id: 'pali', name: 'Czy pali', kind: 'YesNo', required: false, options: [] },
  { id: 'badanie', name: 'Badanie', kind: 'File', required: false, options: [] },
];

/** Opens an application on a server where the work ends after one look at it, with `made` as its result. */
async function open({ runs = [], made = { ryzyko: 0.125, pilne: true }, end = { state: 'done' } } = {}) {
  const server = { asked: [], parts: 0, runs };
  const bytes = new TextEncoder().encode(JSON.stringify(made));
  ApiBinary.one = async (kind, request) => {
    server.asked.push([kind, request]);
    switch (kind) {
      case 'flowAppsGetRequest': return { name: 'Ryzyko zawału', description: 'Ocena ryzyka', fields: FIELDS, runs: server.runs };
      case 'flowAppsStartRequest':
        server.runs = [{ id: 'r1', state: 'running', createdMs: 1_800_000_000_000, endedMs: null, error: null }, ...server.runs];
        return { run: server.runs[0] };
      case 'flowAppsRunsRequest':
        server.runs = server.runs.map((run) => (run.state === 'running' ? { ...run, error: null, ...end } : run));
        return { runs: server.runs };
      // Two parts, as a longer result comes.
      case 'flowAppsResultRequest': return { mime: 'application/json', name: null, total: bytes.length, bytes: bytes.slice(request.offset, request.offset + 10) };
      case 'flowAppsStopRequest':
        server.runs = server.runs.filter((run) => run.id !== request.runId);
        return { runs: server.runs };
      default: throw new Error(kind);
    }
  };
  ApiBinary.action = async (kind) => { if (kind === 'documentsUploadChunkRequest') server.parts += 1; return {}; };
  document.body.innerHTML = `<main id="main">${Screen.render()}</main>`;
  await Screen.mount({ instance: 'f1' });
  await settle();
  return server;
}

const field = (name) => document.querySelector(`[data-field="${name}"]`).querySelector('tf-input, tf-select');

test('a person fills in the form, waits and reads the result', async () => {
  const server = await open();
  byId('fa-send').click();
  await settle();
  assert.ok(!server.asked.some(([kind]) => kind === 'flowAppsStartRequest'), 'a required field is empty');
  field('wiek').value = '54,5';
  field('pali').value = 'false';
  document.querySelector('tf-file-input').dispatchEvent(new CustomEvent('change', { detail: { files: [new File(['a;b'], 'wynik.csv', { type: 'text/csv' })] } }));
  byId('fa-send').click();
  await settle();
  const { values, files } = server.asked.find(([kind]) => kind === 'flowAppsStartRequest')[1];
  assert.deepEqual(values, { wiek: 54.5, pali: false });
  assert.deepEqual(files.map(({ field: id, name, mime }) => [id, name, mime]), [['badanie', 'wynik.csv', 'text/csv']]);
  assert.equal(server.parts, 1);
  assert.match(byId('fa-result').textContent, /Liczę wynik.*Możesz zamknąć tę stronę/s);
  await settle(1700);
  assert.match(byId('fa-result').textContent, /Ryzyko0,125.*PilneTak/s);
  assert.match(byId('fa-before').textContent, /gotowy/);
});

test('whoever comes back finds the earlier results and can delete one', async () => {
  const server = await open({ runs: [{ id: 'old', state: 'done', createdMs: 1_800_000_000_000, endedMs: 1_800_000_001_000, error: null }] });
  assert.match(byId('fa-result').textContent, /Tu pojawi się wynik/);
  document.querySelector('[data-open="old"]').click();
  await settle();
  assert.match(byId('fa-result').textContent, /Ryzyko/);
  document.querySelector('[data-drop="old"]').click();
  await settle();
  assert.deepEqual(server.runs, []);
  assert.match(byId('fa-result').textContent, /Tu pojawi się wynik/);
  assert.equal(byId('fa-before').textContent.trim(), '');
});

test('a failure is said in plain words', async () => {
  for (const [error, says] of [['service_unavailable', /zajęty/], ['interrupted', /Wyślij dane jeszcze raz/], ['internal_error', /Sprawdź dane/]]) {
    await open({ runs: [{ id: 'r', state: 'failed', createdMs: 1_800_000_000_000, endedMs: 1, error }] });
    document.querySelector('[data-open="r"]').click();
    assert.match(byId('fa-result').querySelector('tf-alert').getAttribute('message'), says);
    Screen.unmount();
  }
});

test('any answer of a model has a face', () => {
  const shown = (value, names) => {
    const el = valueNode(value, names);
    document.body.replaceChildren(el);
    return [el.localName, el.textContent];
  };
  assert.deepEqual(shown(0.98765), ['p', '0,98765']);
  assert.deepEqual(shown({ text: 'Bez zmian.' }), ['p', 'Bez zmian.']);
  assert.equal(shown({ text: `${'Długi opis zmian. '.repeat(5)}<img src=x onerror=alert(1)>` })[0], 'div');
  assert.equal(document.body.querySelector('img'), null);
  assert.deepEqual(shown(['a', 2]), ['p', 'a, 2']);
  assert.equal(shown([{ klasa: 'A', wynik: 0.9 }, { klasa: 'B', wynik: 0.1 }])[0], 'tf-table');
  assert.match(shown({ wiek: 54, model_id: 'm1' }, { wiek: 'Wiek pacjenta' })[1], /Wiek pacjenta54Model idm1/);
  assert.equal(shown([[1, 2], [3, 4]])[0], 'tf-mime-output');
});
