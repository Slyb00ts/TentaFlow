// ===== File: ml-studio-problems.test.js - refusals of ML Studio reach the reader as sentences =====

import './tentaquant/_test-setup.js';
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { readFile } from 'node:fs/promises';

const { I18n } = await import('/js/i18n.js');
const { datasetName, mlProblem } = await import('./ml-studio-problems.js');

const texts = JSON.parse(await readFile(new URL('../../i18n/pl.json', import.meta.url), 'utf8'));
const said = (key, vars = {}) => Object.entries(vars).reduce(
  (text, [name, value]) => text.replace(`{${name}}`, value),
  key.split('.').reduce((node, part) => node[part], texts),
);

test('a refusal names what to do, a recorded one the same as a live one', async () => {
  await I18n.setLanguage('pl');
  const live = (text) => mlProblem(new Error(`protocol error PolicyDenied: ${text}`));
  assert.equal(live('privacy review required (training_review_expired)'), said('protection_stop.copy_expired'));
  assert.equal(mlProblem('privacy review required (use_training_copy)'), said('protection_stop.use_copy'));
  assert.equal(live('privacy review required (model_version_required)'), said('protection_stop.version'));
  assert.equal(live('not authorized'), said('ml_studio.problem.not_allowed'));
  assert.equal(
    mlProblem(new Error('protocol error BadRequest: training failed: not enough labeled rows to train (have 3, need at least 10)')),
    said('ml_studio.problem.few_rows', { min: 10, count: 3 }).replace('{min|wiersza|wierszy|wierszy}', 'wierszy'),
  );
  assert.equal(
    mlProblem('LLM training failed: revision 0123456789abcdef0123456789abcdef01234567 of org/base is not available (RevisionNotFoundError)'),
    said('ml_studio.problem.base_unavailable', { name: 'org/base' }),
  );
  assert.equal(
    mlProblem('GET http://127.0.0.1:8200/status/j failed (404): unknown job: j'),
    said('ml_studio.problem.lost'),
  );
  assert.equal(mlProblem(new Error('protocol error BadRequest: something new')), 'something new');
});

test('both engines refuse a single class in the words the screen knows', async () => {
  await I18n.setLanguage('pl');
  const root = new URL('../../../../', import.meta.url);
  const engines = await Promise.all([
    'tentaflow-core/src/ml_studio/train_tabular.rs',
    'tentaflow-containers/training/python/autogluon-training/server.py',
    'tentaflow-containers/training/docker/autogluon-training/server.py',
  ].map((path) => readFile(new URL(path, root), 'utf8')));
  for (const [words, key] of [
    ['target has fewer than 2 classes - nothing to classify', 'one_class'],
    ['training rows hold fewer than 2 classes after the split', 'one_class_left'],
  ]) {
    for (const engine of engines) assert.ok(engine.includes(`"${words}"`), words);
    for (const wrapping of ['training failed: ', 'training failed: AutoGluon training failed: ']) {
      const refusal = new Error(`protocol error BadRequest: ${wrapping}${words}`);
      assert.equal(mlProblem(refusal), said(`ml_studio.problem.${key}`));
    }
  }
});

test('only the name the system gave a copy is reworded', () => {
  assert.match(datasetName('Trening · 01a29b30-0488-7e72.csv'), /^Zbiór treningowy · 2026-12-2\d \d\d:39:05\.csv$/);
  for (const name of ['Trening · marzec.csv', 'wyniki 01a29b30-0488-7e72.csv', 'Zbiór treningowy · 2026-12-22 08:00:00.csv']) {
    assert.equal(datasetName(name), name);
  }
});
