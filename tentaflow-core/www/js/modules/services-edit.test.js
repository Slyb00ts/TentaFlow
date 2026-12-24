// =============================================================================
// File: modules/services-edit.test.js
// Description: The window that changes one service opens on the model the service
// runs, on the tile of its source, and a save does not move it to another one.
// =============================================================================

import './tentabus/_test-setup.js';
import { test, afterEach } from 'node:test';
import assert from 'node:assert/strict';

const { ApiBinary } = await import('/js/protocol/api-binary-shim.js');
const { openEditModal } = await import('./services-edit.js');

const settle = () => new Promise((resolve) => setTimeout(resolve, 20));
const presets = [
  { id: 'small', repo: 'org/small', displayName: 'Mały model', recommended: true },
  { id: 'large', repo: 'org/large', displayName: 'Duży model' },
];
const real = { action: ApiBinary.action, one: ApiBinary.one };
let sent = [];

async function open(models) {
  ApiBinary.one = async () => ({ manifests: [] });
  ApiBinary.action = async (kind, payload) => {
    if (kind === 'serviceEnginePresetsRequest') return { presets };
    if (kind === 'serviceVramHintRequest') return { gpus: [] };
    sent.push(payload);
    return { success: true };
  };
  await openEditModal({ id: 7, nodeId: 'n-1', displayName: 'Modele tekstowe', engineId: 'llama-cpp', deployMethod: 'docker', status: 'running', models, limitsEditable: true, maxConcurrent: 4, timeoutMs: 60000 }, { nodeId: 'n-1' });
  return (selector) => document.querySelector(`.modal-overlay ${selector}`);
}

afterEach(() => {
  document.querySelector('.modal-overlay [data-close]')?.click();
  Object.assign(ApiBinary, real);
  sent = [];
});

test('the window opens on the preset the service runs and a save keeps it', async () => {
  const at = await open([{ modelName: 'large', displayName: 'Duży model' }]);
  assert.ok(at('[data-model-mode="preset"]').classList.contains('active'));
  assert.equal(at('.preset-card.selected').dataset.presetId, 'large');
  at('[data-save]').click();
  await settle();
  assert.equal(sent[0].modelPresetId, 'large');
});

test('a model from HuggingFace opens on its own tile and a save keeps it', async () => {
  const at = await open([{ modelName: 'org/mine', displayName: 'mine' }]);
  assert.ok(at('[data-model-mode="custom"]').classList.contains('active'));
  assert.equal(at('[data-custom-repo-input]').value, 'org/mine');
  at('[data-save]').click();
  await settle();
  assert.equal(sent[0].modelRepo, 'org/mine');
});
