// ===== File: modules/models/story.test.js - what the page of a model tells about its past =====

import '../tentabus/_test-setup.js';
import { test } from 'node:test';
import assert from 'node:assert/strict';

const { ApiBinary } = await import('/js/protocol/api-binary-shim.js');
const { madeBy, shownVersion, story } = await import('./story.js');
const { default: ModelsScreen } = await import('../models.js');

const ANNA = { id: 'u1', name: 'Anna Kowalska' };
const event = (versionId, stage, atEpoch, fields = {}) => ({
  versionId, moment: { stage, atEpoch, actor: ANNA, reconstructed: false }, server: null, algorithm: '', algorithmVersion: '',
  parameters: [], metrics: [], compared: [], data: [], dataTotal: null, seconds: null, source: '', service: '', servedAs: '', taskId: null, ...fields,
});
const dataset = (state) => ({ assetId: 'a', versionId: 'd1', digest: 'f'.repeat(64), name: 'Zgłoszenia', rows: 12480n, createdAtEpoch: 5, state });
const version = (id, number, state) => ({ id, number, state, sinceEpoch: number });

const answer = {
  model: {
    id: 'm', name: 'Kolejka reklamacji', origin: 'trained', source: '', state: 'in_use',
    versions: [version('v3', 3, 'unused'), version('v2', 2, 'in_use'), version('v1', 1, 'withdrawn')],
    last: { stage: 'training', atEpoch: 40, actor: ANNA, reconstructed: false },
  },
  events: [
    event('v1', 'training', 10, { algorithm: 'LightGBM', seconds: 840, parameters: [['num_leaves', '31'], ['learning_rate', '0.0003000000142492354']], data: [dataset('changed')], taskId: 'run-1' }),
    event('v1', 'evaluation', 10, { metrics: [['accuracy', 0.911], ['f1_macro', 0.9]] }),
    event('v1', 'deployment', 20, { service: 'Reklamacje', servedAs: 'ft-1' }),
    event('v2', 'training', 25, { algorithm: 'LightGBM', data: [dataset('current')] }),
    event('v2', 'evaluation', 25, { metrics: [['accuracy', 0.942]] }),
    event('v2', 'deployment', 30, { service: 'Reklamacje', servedAs: 'ft-1' }),
    event('v1', 'withdrawal', 30, { service: 'Reklamacje', servedAs: 'ft-1' }),
    event('v3', 'training', 40, { algorithm: 'CatBoost', data: [dataset('removed')] }),
  ],
};
const say = (id, step) => story(answer, id).find((one) => one.icon === step).says;

test('a version tells its whole way, from its data to the version that replaced it', () => {
  const steps = story(answer, 'v1');
  assert.deepEqual(steps.map(({ icon }) => icon), ['database', 'cpu', 'check-circle', 'play', 'ban']);
  assert.deepEqual(steps.map(({ warning }) => !!warning), [true, false, false, false, false]);
  assert.match(steps[1].says.join(' '), /LightGBM.*14/);
  assert.deepEqual(steps[1].more.slice(-2), [{ key: 'num_leaves', value: '31' }, { key: 'learning_rate', value: '0,0003' }]);
  assert.match(steps.at(-1).says[0], /2/);
});

test('what is known of a training is told in words, the rest under its own name', () => {
  const taught = {
    ...answer,
    events: [
      event('v1', 'training', 10, { parameters: [['early_stopping', 'true'], ['num_leaves', '31'], ['resolution', '640'], ['target', 'true'], ['task', 'classification']] }),
      event('v1', 'evaluation', 10, { metrics: [['accuracy', 0.911], ['holdout_rows', 12483]] }),
    ],
  };
  const [training, evaluation] = story(taught, 'v1').map(({ more }) => more.map(({ key, value }) => [key, value.replace(/\s/g, ' ')]));
  assert.deepEqual(training, [
    ['Koniec nauki, gdy wynik przestaje rosnąć', 'tak'], ['num_leaves', '31'], ['Rozmiar obrazu w pikselach', '640'],
    ['Co model przewiduje', 'true'], ['Rodzaj zadania', 'wybór jednej z grup'],
  ]);
  assert.deepEqual(evaluation, [['Trafne odpowiedzi', '91,1%'], ['Sprawdzono na przykładach', '12 483']]);
});

test('a result is compared with the version before it', () => {
  assert.equal(say('v1', 'check-circle').length, 1);
  const [value, change] = say('v2', 'check-circle');
  assert.match(value, /94/);
  assert.match(change, /91/);
});

test('the page opens at the version in use, not at the newest one', () => {
  assert.equal(shownVersion(answer.model).id, 'v2');
  assert.equal(shownVersion({ versions: [version('v1', 1, 'withdrawn')] }).id, 'v1');
});

test('a model that is being taught says so instead of telling how long it took', () => {
  const taught = { model: { ...answer.model, versions: [version('run', 1, 'training')] }, events: [event('run', 'training', 10, { data: [dataset('current')] })] };
  const [, step] = story(taught, 'run');
  assert.deepEqual(step.says, ['Trening jeszcze trwa.']);
  assert.equal(madeBy(taught, 'run').says.replace(/\s/g, ' '), 'na danych „Zgłoszenia” z 1 sty 1970 (12 480 pozycji)');
});

test('the screen draws the list and the page of a model', async () => {
  const asked = [];
  ApiBinary.one = async (request, payload) => {
    asked.push(request);
    if (request === 'authMeRequest') return { orgId: 'o', orgPermissions: ['compliance.jobs.read'] };
    if (request === 'modelRegisterListRequest') return { models: [answer.model] };
    return payload.id === 'm' ? answer : Promise.reject(Object.assign(new Error('x'), { code: 'NotFound' }));
  };
  document.body.innerHTML = ModelsScreen.render();
  await ModelsScreen.mount();
  assert.equal(document.querySelector('#mod-table').rows.length, 1);

  await ModelsScreen.mount({ id: 'm' });
  assert.equal(document.querySelector('#mod-version').value, 'v2');
  const steps = () => document.querySelectorAll('.tf-timeline-item').length;
  assert.equal(steps(), 4);
  assert.match(document.querySelector('#mod-story').textContent, /Anna Kowalska/);

  // An older version by its address, with the way to the evidence.
  await ModelsScreen.mount({ id: 'm', version: 'v1' });
  assert.equal(steps(), 5);
  assert.equal(document.querySelector('.mod-link').getAttribute('href'), '#/data-protection?tab=jobs&taskId=run-1');

  // The other tabs, and a version in one of them as the way to its history.
  await ModelsScreen.mount({ id: 'm', tab: 'versions' });
  const versions = document.querySelector('#mod-versions');
  assert.equal(versions.rows.length, 3);
  assert.match(versions.rows[2].name, /LightGBM, na danych „Zgłoszenia” z 1 sty 1970/);
  versions.dispatchEvent(new CustomEvent('row-click', { detail: { row: { id: 'v1' } } }));
  await Promise.resolve();
  assert.equal(document.querySelector('#mod-version').value, 'v1');
  assert.equal(document.querySelector('#mod-tabs').getAttribute('value'), 'history');
  assert.match(window.location.hash, /version=v1/);

  await ModelsScreen.mount({ id: 'm', tab: 'quality' });
  assert.match(document.querySelector('.mod-says').textContent, /Najlepszy wynik ma wersja 2. To ona jest w użyciu/);
  assert.equal(document.querySelector('#mod-quality').rows.length, 2);

  await ModelsScreen.mount({ id: 'nie ma' });
  assert.ok(document.querySelector('tf-alert'));
  ModelsScreen.unmount();
});
