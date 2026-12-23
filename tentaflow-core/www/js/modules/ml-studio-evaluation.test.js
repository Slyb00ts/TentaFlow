// ===== File: ml-studio-evaluation.test.js - what the "Ewaluacja" tab says about a taught model =====

import './tentabus/_test-setup.js';
import { test } from 'node:test';
import assert from 'node:assert/strict';

const { ApiBinary } = await import('/js/protocol/api-binary-shim.js');
const { measured, renderEvaluationTab } = await import('./ml-studio-evaluation.js');

const model = (name, metrics) => ({ name, metricsJson: JSON.stringify(metrics) });

async function verdicts(models) {
  ApiBinary.one = async () => ({ models });
  const panel = document.createElement('div');
  document.body.replaceChildren(panel);
  await renderEvaluationTab(panel, 'p');
  return panel.querySelector('tf-table')?.rows.map(({ verdict }) => /label="([^"]*)"/.exec(verdict)[1]);
}

test('a model is judged against the one it was taught from', async () => {
  assert.deepEqual(await verdicts([
    model('lepszy', { base_eval_loss: 2, eval_loss: 1.5 }),
    model('gorszy', { base_eval_loss: 1.5, eval_loss: 1.8 }),
    model('taki sam', { base_eval_loss: 2, eval_loss: 1.999 }),
    model('sprzed zmiany', { eval_loss: 1.5 }),
    model('mało danych', { eval_loss: null }),
  ]), ['Lepszy o 25%', 'Gorszy o 20%', 'Bez zmiany', 'Brak porównania', 'Za mało danych do sprawdzenia']);
});

test('nothing is made up when nothing was measured', async () => {
  assert.deepEqual(measured({ metricsJson: '' }), { before: null, after: null, better: null });
  assert.equal(await verdicts([]), undefined);
  assert.ok(document.querySelector('tf-empty-state'));
});
