// =============================================================================
// File: modules/ml-studio.test.js
// Description: What a viewer of a project sees in ML Studio, against the real
// Polish texts and components: the same data without anything that starts work,
// and a refusal of the server said in the language of the reader.
// =============================================================================

import { window } from './tentabus/_test-setup.js';
import { test, afterEach } from 'node:test';
import assert from 'node:assert/strict';

if (typeof globalThis.Document === 'undefined' && window.Document) globalThis.Document = window.Document;

const { ApiBinary } = await import('/js/protocol/api-binary-shim.js');
const { default: Screen } = await import('./ml-studio.js');

const settle = () => new Promise((r) => setTimeout(r, 25));
const real = { one: ApiBinary.one, list: ApiBinary.list, action: ApiBinary.action };

const SCHEMA = JSON.stringify({ classes: [{ name: 'auto', color: '#60a5fa', shape: 'box', attributes: [{ name: 'kolor', type: 'text' }] }] });
const DETECTOR = { modelId: 'm-1', name: 'auta', framework: 'rfdetr', baseModel: '', status: 'ready', metricsJson: '{}' };
const TEXT_MODELS = [
  { modelId: 'm-2', name: 'wdrozony', framework: 'unsloth', baseModel: 'qwen', status: 'ready', metricsJson: '{"inference_status":"deployed"}' },
  { modelId: 'm-3', name: 'wyeksportowany', framework: 'unsloth', baseModel: 'qwen', status: 'ready', metricsJson: '{"export_status":"succeeded","gguf_path":"/x"}' },
];

function answers(type, role, over = {}) {
  return {
    authMeRequest: { userId: 'u-1', username: 'anna', role: 'user' },
    mlStudioProjectTypesListRequest: { types: [] },
    mlStudioProjectDetailRequest: { project: { projectId: 'p-1', name: 'Parking', projectType: type, role, isOwner: role === 'owner' } },
    mlStudioProjectMembersListRequest: { members: [] },
    mlStudioProjectResourcesRequest: { grants: [] },
    mlStudioTrainingRunsListRequest: { runs: [{ runId: 'run-12345', status: 'running', configJson: '{"kind":"detection"}' }] },
    mlStudioModelsListRequest: { models: type === 'recognition' ? [DETECTOR] : TEXT_MODELS },
    mlStudioVisionModelsListRequest: { models: [{ name: 'auta', visionModelId: 'v-1', status: 'active' }] },
    mlStudioSchemaGetRequest: { schemaJson: SCHEMA },
    mlStudioDatasetsListRequest: { datasets: [{ datasetId: 'd-1', name: 'zdjecia', kind: type === 'recognition' ? 'coco_path' : 'csv', rowCount: 1 }] },
    mlStudioDatasetRowsRequest: { rows: ['{"question":"Ile?","answer":"Dwa."}'], total: 1 },
    ...over,
  };
}

async function open(type, role, over) {
  const table = answers(type, role, over);
  const reply = async (kind, payload) => {
    const answer = table[kind];
    return typeof answer === 'function' ? answer(payload) : (answer ?? {});
  };
  ApiBinary.one = reply;
  ApiBinary.action = reply;
  ApiBinary.list = async () => [];
  document.body.innerHTML = `<main id="main">${Screen.render({ projectId: 'p-1' })}</main>`;
  await Screen.mount({ projectId: 'p-1' });
  await settle();
  return document.getElementById('main');
}

const tabLabels = (root) => [...root.querySelectorAll('#ml-studio-tabs tf-tab')].map((t) => (t.getAttribute('label') || t.textContent).trim());

async function go(root, label) {
  const i = tabLabels(root).findIndex((l) => l.startsWith(label));
  assert.ok(i >= 0, `no tab ${label} in ${tabLabels(root)}`);
  root.querySelector('#ml-studio-tabs').dispatchEvent(new window.CustomEvent('change', { detail: { value: `ml-tab-${i}` } }));
  await settle();
}

const rowActionLabels = (root) => [...root.querySelectorAll('tf-table')]
  .flatMap((t) => (t.rowActions ? t.rows.map((row, i) => t.rowActions(row, i, () => row)) : []))
  .filter(Boolean)
  .flatMap((el) => (el.tagName === 'TF-BUTTON' ? [el] : [...el.querySelectorAll('tf-button')]))
  .map((b) => b.textContent.trim());

afterEach(() => {
  Screen.unmount();
  document.body.innerHTML = '';
  Object.assign(ApiBinary, real);
});

// tab -> what starts work there. An editor has every one of them, so a renamed
// button fails here instead of quietly returning to the viewer.
const WORK = {
  recognition: {
    Przegląd: ['#ml-studio-hdr-data', '#ml-studio-hdr-annot'],
    Schemat: ['#ml-studio-schema-save', '#ml-studio-schema-add-class', '#ml-studio-schema-del-class', '#ml-studio-schema-class-name', '#ml-studio-schema-add-attr', '[data-attr-del]'],
    Dane: ['#ml-studio-source-tiles', '#ml-studio-recog-register'],
    Anotacje: ['#ml-studio-annotate-prelabel', '#ml-studio-annotate-models', '.ml-studio-class-add'],
    Trening: ['#ml-studio-recog-cancel'],
    Treningi: ['[data-cancel]'],
    Modele: ['[data-vision-share]'],
  },
  tabular_anomaly: { Dane: ['#ml-studio-data-file'] },
  distillation: { Dane: ['#ml-distill-go', '#ml-distill-edit-save', '#ml-distill-edit-add'] },
};

const inTable = (root, selector) => [root, ...[...root.querySelectorAll('tf-table')].map((t) => t.shadowRoot).filter(Boolean)]
  .some((r) => r.querySelector(selector));

for (const [type, tabs] of Object.entries(WORK)) {
  test(`${type}: an editor works on every tab, a viewer only looks`, async () => {
    for (const role of ['editor', 'viewer']) {
      const root = await open(type, role);
      for (const [tab, selectors] of Object.entries(tabs)) {
        await go(root, tab);
        for (const selector of selectors) {
          assert.equal(inTable(root, selector), role === 'editor', `${role}, ${tab}, ${selector}`);
        }
      }
      Screen.unmount();
    }
  });
}

test('tabs that hold nothing but work are not offered to a viewer', async () => {
  for (const [type, hidden] of [
    ['ft_llm', ['Model bazowy', 'Trening']],
    ['distillation', ['Model bazowy', 'Trening']],
    ['ft_vision_audio', ['Nagrania i korekty', 'Trening']],
    ['tabular_anomaly', ['Trenuj']],
  ]) {
    const editor = tabLabels(await open(type, 'editor'));
    const viewer = tabLabels(await open(type, 'viewer'));
    assert.deepEqual(editor.filter((t) => !viewer.includes(t)), hidden, type);
  }
});

test('models: an editor tries, exports, deploys and publishes, a viewer sees the list', async () => {
  for (const [type, expected] of [
    ['recognition', ['Wykryj na zdjęciu', 'Publikuj do kamer', 'Udostępnij', 'Usuń']],
    ['ft_llm', ['Zapytaj', 'Eksportuj GGUF', 'Wdróż', 'Usuń']],
  ]) {
    let root = await open(type, 'editor');
    await go(root, 'Modele');
    const offered = rowActionLabels(root);
    for (const label of expected) assert.ok(offered.some((o) => o.startsWith(label)), `${type}: ${label} not in ${offered}`);
    root = await open(type, 'viewer');
    await go(root, 'Modele');
    assert.deepEqual(rowActionLabels(root), [], type);
    assert.ok(root.querySelector('#ml-studio-models-table tf-table').rows.length > 0, 'the list itself stays');
  }
});

test('only the owner exports and shares a project', async () => {
  for (const role of ['owner', 'editor', 'viewer']) {
    const root = await open('recognition', role);
    for (const id of ['#ml-studio-ov-export', '#ml-studio-ov-share-project', '#ml-studio-ov-share']) {
      assert.equal(!!root.querySelector(id), role === 'owner', `${role} ${id}`);
    }
  }
});

test('a viewer reads the attributes of a box and changes nothing', async () => {
  const root = await open('recognition', 'viewer', {
    mlStudioRecogImagesListRequest: {
      imagesJson: '[{"image_id":1,"file_name":"a.jpg","width":100,"height":100,"ann_count":1}]',
      categoriesJson: '[{"id":1,"name":"auto"}]',
    },
    mlStudioRecogImageRequest: {
      origWidth: 100, origHeight: 100, imageB64: '',
      annotationsJson: '[{"category_id":1,"bbox":[10,10,20,20],"attributes":{"kolor":"czerwony"}}]',
    },
  });
  await go(root, 'Anotacje');
  const attrs = root.querySelector('#ml-studio-annotate-attrs-body');
  assert.match(attrs.textContent, /Kliknij ramkę, aby zobaczyć/);
  const svg = root.querySelector('#annot-svg');
  const press = (target) => svg.onpointerdown({ target, pointerId: 1, clientX: 5, clientY: 5, preventDefault() {} });
  press(svg.querySelector('[data-box="0"]'));
  const field = attrs.querySelector('[data-attr="kolor"]');
  assert.equal(field.getAttribute('value'), 'czerwony');
  assert.ok(field.hasAttribute('disabled'));
  for (const id of ['#ml-studio-annotate-del', '#ml-studio-annot-cat', '#ml-studio-annotate-confirm', '#ml-studio-annotate-save']) {
    assert.equal(root.querySelector(id), null, id);
  }
  // Dragging over the empty picture draws no box; Delete removes none.
  press(svg);
  svg.onpointermove({ clientX: 60, clientY: 60 });
  svg.onpointerup({ clientX: 60, clientY: 60 });
  press(svg.querySelector('[data-box="0"]'));
  document.dispatchEvent(new window.KeyboardEvent('keydown', { key: 'Delete' }));
  assert.equal(svg.querySelectorAll('[data-box]').length, 1);
});

test('with nothing training a viewer is told so instead of getting the start form', async () => {
  const root = await open('recognition', 'viewer', { mlStudioTrainingRunsListRequest: { runs: [] } });
  await go(root, 'Trening');
  assert.equal(root.querySelector('#ml-studio-recog-run'), null);
  assert.equal(root.querySelector('#ml-studio-recog-live tf-empty-state').getAttribute('title'), 'Teraz nic się nie trenuje');
});

test('a refusal is said in the language of the reader, without protocol words', async () => {
  const refused = (code) => () => {
    const err = new Error('protocol error PolicyDenied: you can only view this project');
    if (code) err.reason = { code, params: {} };
    throw err;
  };
  let root = await open('recognition', 'viewer', { mlStudioModelsListRequest: refused('viewer_only_looks') });
  await go(root, 'Modele');
  const said = () => root.querySelector('#ml-studio-tab-panel tf-empty-state').getAttribute('message');
  assert.equal(said(), 'W tym projekcie możesz tylko oglądać. Aby w nim pracować, poproś właściciela projektu o rolę edytora.');
  root = await open('recognition', 'viewer', { mlStudioModelsListRequest: refused(null) });
  await go(root, 'Modele');
  assert.equal(said(), 'you can only view this project');
});

test('the list offers new projects only to an account that may work', async () => {
  const listed = [{ projectId: 'p-1', name: 'Parking', projectType: 'recognition', role: 'viewer' }];
  const starts = '#ml-studio-new, #ml-studio-import, #ml-studio-import-url, [data-new-project], tf-empty-state tf-button';
  for (const [permissions, projects, offered] of [
    [['mlstudio.read', 'mlstudio.write'], listed, 4],
    [['mlstudio.read'], listed, 0],
    [['mlstudio.read', 'mlstudio.write'], [], 4],
    [['mlstudio.read'], [], 0],
  ]) {
    const table = answers('recognition', 'viewer', { mlStudioProjectsListRequest: { projects } });
    ApiBinary.one = async (kind) => table[kind] ?? {};
    ApiBinary.list = async (kind) => (kind === 'appsListRequest' ? [{ packageId: 'ml-studio', permissions }] : []);
    document.body.innerHTML = `<main id="main">${Screen.render()}</main>`;
    await Screen.mount();
    await settle();
    const root = document.getElementById('main');
    const what = `${permissions}, ${projects.length} projects`;
    assert.equal(root.querySelectorAll(starts).length, offered, what);
    assert.equal(/Utwórz pierwszy projekt/.test(root.querySelector('tf-empty-state')?.getAttribute('message') ?? ''), offered > 0 && !projects.length, what);
    Screen.unmount();
  }
});

test('a shared project names its owner', async () => {
  const project = { projectId: 'p-1', name: 'Parking', projectType: 'recognition', role: 'viewer', ownerUserId: 'u-2' };
  for (const [ownerName, said] of [['Ewa Nowak', 'Właściciel: Ewa Nowak'], [undefined, 'Właściciel: Użytkownik niedostępny']]) {
    const table = answers('recognition', 'viewer', { mlStudioProjectsListRequest: { projects: [{ ...project, ownerName }] } });
    ApiBinary.one = async (kind) => table[kind] ?? {};
    ApiBinary.list = async () => [];
    document.body.innerHTML = `<main id="main">${Screen.render()}</main>`;
    await Screen.mount();
    await settle();
    assert.equal(document.querySelector('.ml-studio-card-owner').textContent.trim().split('\n')[0], said);
    Screen.unmount();
  }
});

test('a finished training and its model are named in the language of the reader', async () => {
  const cell = (root, host, key) => root.querySelector(`${host} tf-table`).rows[0][key];
  for (const [type, config, kind] of [
    ['recognition', '{"kind":"recognition","variant":"nano"}', 'Detekcja'],
    ['ft_llm', '{"base_model":"qwen","method":"qlora"}', 'LLM'],
  ]) {
    const root = await open(type, 'viewer', {
      mlStudioTrainingRunsListRequest: { runs: [{ runId: 'run-1', status: 'succeeded', modelName: 'x', configJson: config }] },
      mlStudioModelsListRequest: { models: [{ ...DETECTOR, status: 'trained' }] },
    });
    assert.match(cell(root, '#ml-studio-ov-runs', 'job'), new RegExp(`>${kind}<`), type);
    await go(root, 'Modele');
    assert.match(cell(root, '#ml-studio-models-table', 'status'), /value="gotowy"/, type);
  }
});

test('a published camera model says when it was added and where it comes from', async () => {
  const root = await open('recognition', 'viewer', {
    mlStudioVisionModelsListRequest: { models: [{ modelName: 'auta', op: 'detect', source: 'trained', classes: ['auto'], createdAt: Math.floor(Date.now() / 1000) - 7200 }] },
  });
  await go(root, 'Modele');
  const [row] = root.querySelector('[data-vision-registry-body] tf-table').rows;
  assert.equal(row.createdAt, '2 godz. temu');
  assert.equal(row.source, 'wytrenowany tutaj');
});
