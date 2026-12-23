// ===== File: modules/models/results.test.js - which version of a model did best =====

import '../tentabus/_test-setup.js';
import { test } from 'node:test';
import assert from 'node:assert/strict';

const { results } = await import('./results.js');

/** A model whose versions, the oldest first, were measured like this on this data. */
function measured(...versions) {
  const answer = { model: { versions: [] }, events: [] };
  versions.forEach(({ metrics = [], data = 'd', set = 'a' }, i) => {
    const id = `v${i + 1}`;
    answer.model.versions.unshift({ id, number: i + 1, state: 'unused' });
    answer.events.push({ versionId: id, metrics: [], data: [{ assetId: set, versionId: data, name: 'Zgłoszenia' }] }, { versionId: id, metrics, data: [] });
  });
  return answer;
}

test('the versions stand side by side and the best one is named', () => {
  const said = results(measured({ metrics: [['accuracy', 0.95], ['f1_macro', 0.9]] }, {}, { metrics: [['accuracy', 0.942]] }));
  assert.deepEqual(said.measures, ['Trafne odpowiedzi', 'Średnio w każdej grupie']);
  assert.deepEqual(said.rows.map(({ version, cells }) => [version.number, ...cells.map((cell) => cell.replace(/\s/g, ' '))]), [[3, '94,2%', ''], [1, '95%', '90%']]);
  assert.equal(said.best.number, 1);
  assert.equal(said.caution, '');
});

test('a smaller error is the better one', () => {
  const said = results(measured({ metrics: [['eval_loss', 0.4]] }, { metrics: [['eval_loss', 0.2]] }));
  assert.equal(said.best.number, 2);
});

test('versions that did not learn from the same data are compared with a caution', () => {
  const metrics = [['accuracy', 0.9]];
  const caution = (other) => results(measured({ metrics }, { metrics, ...other })).caution;
  assert.equal(caution({ data: 'later' }), 'Wersje uczyły się na różnych wydaniach danych „Zgłoszenia”, więc porównuj je ostrożnie.');
  assert.equal(caution({ data: 'other', set: 'b' }), 'Wersje uczyły się na różnych danych, więc porównuj je ostrożnie.');
});

test('no version is called the best one without a common measure', () => {
  assert.equal(results(measured({ metrics: [['accuracy', 0.9]] })).best, null);
  assert.equal(results(measured({ metrics: [['accuracy', 0.9]] }, { metrics: [['rmse', 2]] })).best, null);
  assert.deepEqual(results(measured({}, {})).rows, []);
});
