// =============================================================================
// File: modules/services-edit.test.js
// Description: The window that changes one service, against the real Polish
// texts: it shows only the model and the limits, sends only what was changed,
// and says that the service starts again before anyone presses "Save".
// =============================================================================

import './tentabus/_test-setup.js';
import { test, afterEach } from 'node:test';
import assert from 'node:assert/strict';

const { ApiBinary } = await import('/js/protocol/api-binary-shim.js');
const ManifestStore = await import('/js/modules/catalog/manifest-store.js');
const { openEditModal } = await import('./services-edit.js');

const settle = () => new Promise((resolve) => setTimeout(resolve, 20));
const presets = [
  { id: 'small', repo: 'org/small', displayName: 'Mały model', recommended: true },
  { id: 'large', repo: 'org/large', displayName: 'Duży model' },
];
const service = (patch) => ({
  id: 7, nodeId: 'n-1', displayName: 'Modele tekstowe', engineId: 'llama-cpp', deployMethod: 'native_embedded', status: 'running',
  models: [{ modelName: 'large', displayName: 'Duży model' }], limitsEditable: true, maxConcurrent: 4, timeoutMs: 60000, cpuCores: null, cpuCoresMax: 10, ...patch,
});

const real = { action: ApiBinary.action, one: ApiBinary.one };
let sent = [];

async function open(svc = service(), answer = { success: true, restarted: false }) {
  ApiBinary.one = async () => ({ manifests: [] });
  ApiBinary.action = async (kind, payload) => {
    if (kind === 'serviceEnginePresetsRequest') return { presets };
    if (kind === 'serviceVramHintRequest') return { gpus: [] };
    sent.push([kind, payload]);
    if (answer instanceof Error) throw answer;
    return answer;
  };
  await openEditModal(svc, { engineId: svc.engineId, nodeId: svc.nodeId });
  const at = (selector) => document.querySelector(`.modal-overlay ${selector}`);
  const type = (limit, text) => {
    const input = at(`[data-limit="${limit}"]`);
    input.value = text;
    input.dispatchEvent(new Event('input', { bubbles: true }));
  };
  const save = async () => { at('[data-save]').click(); await settle(); };
  /** Whether a person sees the element without opening anything. */
  const seen = (el) => Boolean(el) && !el.closest('[hidden]') && !el.closest('tf-disclosure:not([open])');
  return { at, type, save, seen, note: () => at('[data-save-note]').textContent.trim() };
}

afterEach(() => {
  document.querySelector('.modal-overlay [data-close]')?.click();
  Object.assign(ApiBinary, real);
  sent = [];
});

// Regression: the window did not know the model of the service, marked the recommended one and
// sent it with any other change, so the service came back with another model.
test('a change of the cores leaves the model and everything else as it is', async () => {
  const { type, save, note, seen, at } = await open();
  assert.match(at('[data-model-name]').textContent, /Duży model/);
  assert.equal(seen(at('.preset-card')), false);
  assert.equal(note(), '');
  type('cpu_cores', '2');
  assert.match(note(), /uruchomi serwis ponownie/);
  await save();
  const [[kind, payload]] = sent;
  assert.equal(kind, 'serviceConfigUpdateRequest');
  const changed = Object.fromEntries(Object.entries(payload).filter(([, value]) => value != null));
  assert.deepEqual(changed, { serviceId: 7, nodeId: 'n-1', cpuCores: 2, restartAfterSave: true });
});

test('the limits of the queue apply at once, and nothing asks for a restart', async () => {
  const { at, type, save, note } = await open();
  assert.equal(at('[data-limit="timeout_ms"]').value, '60');
  type('max_concurrent', '');
  type('timeout_ms', '2.3');
  assert.equal(note(), '');
  await save();
  const { maxConcurrent, timeoutMs, cpuCores, restartAfterSave } = sent[0][1];
  assert.deepEqual({ maxConcurrent, timeoutMs, cpuCores, restartAfterSave }, { maxConcurrent: 0, timeoutMs: 2300, cpuCores: undefined, restartAfterSave: false });
});

test('a value out of range stays on the screen with the reason and is not sent', async () => {
  const { at, type, save } = await open();
  type('cpu_cores', '11');
  type('max_concurrent', '1.5');
  await save();
  assert.match(at('[data-limit-error="cpu_cores"]').textContent, /od 1 do 10/);
  assert.match(at('[data-limit-error="max_concurrent"]').textContent, /liczbę całkowitą/);
  assert.deepEqual(sent, []);
});

test('a refusal of the server shows at its field', async () => {
  const { at, type, save } = await open(service(), { success: false, error: 'cpu_cores must be from 1 to 4 (0 = no limit), got 8' });
  type('cpu_cores', '8');
  await save();
  assert.equal(at('[data-limit-error="cpu_cores"]').hidden, false);
  assert.equal(at('[data-save]').hasAttribute('disabled'), false);
});

test('another model is sent only when a person picked it, and picking the old one again takes it back', async () => {
  const { at, save, seen, note } = await open();
  at('[data-model-change]').click();
  assert.ok(seen(at('.preset-card')));
  at('[data-preset-id="small"]').click();
  assert.match(at('[data-model-name]').textContent, /Mały model/);
  assert.match(note(), /uruchomi serwis ponownie/);
  at('[data-preset-id="large"]').click();
  assert.equal(note(), '');
  at('[data-preset-id="small"]').click();
  await save();
  assert.equal(sent[0][1].modelPresetId, 'small');
});

test('a service that cannot be held to a number of cores has no such field, and saving nothing sends nothing', async () => {
  const { at, save, seen } = await open(service({ cpuCoresMax: null }));
  assert.equal(at('[data-limit="cpu_cores"]'), null);
  assert.equal(seen(at('.fact-list')), false, 'the technical facts are in the fold');
  await save();
  assert.deepEqual(sent, []);
  assert.equal(document.querySelector('.modal-overlay'), null);
});
