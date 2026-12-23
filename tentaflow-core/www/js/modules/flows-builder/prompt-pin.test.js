// ===== File: modules/flows-builder/prompt-pin.test.js - which version of a prompt a block is given =====
//
// A change somebody else saves must not reach a flow that already works, so a prompt
// chosen in a block is fixed at the version it has at that moment.

import '../tentabus/_test-setup.js';
import { test } from 'node:test';
import assert from 'node:assert/strict';

const { ApiBinary } = await import('/js/protocol/api-binary-shim.js');
const { loadOptions, resetReferences } = await import('./references.js');
const { drawPromptPin, promptPatch, promptPinHtml } = await import('./prompt-pin.js');

const version = (id, number) => ({ id, version: number, note: '', createdAtEpoch: 1, author: null, server: null, restoredFrom: null });
const TEXTS = { v1: 'Streść {tekst} dla {odbiorca}', v2: 'Streść {tekst}' };

ApiBinary.list = async () => [{ id: 'p', name: 'Streszczenie', language: '', versionId: 'v2' }];
ApiBinary.one = async (request, { versionId }) => (request === 'promptsVersionRequest'
  ? { content: TEXTS[versionId] }
  : { prompt: { id: 'p', versionId: 'v2' }, content: TEXTS.v2, versions: [version('v2', 2), version('v1', 1)], uses: [] });

async function pin(config) {
  document.body.innerHTML = promptPinHtml('library_prompt_id');
  const host = document.body.firstElementChild;
  const node = { config };
  await drawPromptPin(host, node, { readOnly: false, change: (patch) => Object.assign(node.config, patch) });
  return { host, node, fields: () => [...host.querySelectorAll('[data-pin-value]')].map((field) => field.dataset.pinValue) };
}

test('a chosen prompt is fixed at its current version, under the keys the server reads', async () => {
  resetReferences();
  await loadOptions('prompts');
  assert.deepEqual(promptPatch('library_prompt_id', 'p'), { library_prompt_id: 'p', library_prompt_version: 'v2' });
  assert.deepEqual(promptPatch('first_prompt_id', 'p'), { first_prompt_id: 'p', first_prompt_version: 'v2' });
  assert.deepEqual(promptPatch('new_voice_prompt', 'p'), { new_voice_prompt: 'p', new_voice_prompt_version: 'v2' });
  assert.deepEqual(promptPatch('library_prompt_id', ''), { library_prompt_id: '', library_prompt_version: undefined });
});

test('the fields asked for are those of the chosen version, and following the newest is a choice', async () => {
  const older = await pin({ library_prompt_id: 'p', library_prompt_version: 'v1', prompt_values: { odbiorca: 'zarządu' } });
  assert.deepEqual(older.fields(), ['tekst', 'odbiorca']);
  assert.equal(older.host.querySelector('[data-pin-value="odbiorca"]').value, 'zarządu');
  assert.equal(older.host.querySelector('[data-pin="version"]').value, 'v1');

  // A flow from before versions follows the newest text, and says so.
  const before = await pin({ library_prompt_id: 'p' });
  assert.equal(before.host.querySelector('[data-pin="version"]').value, 'latest');
  assert.deepEqual(before.fields(), ['tekst']);

  // A version that has not reached this server is shown as such, not replaced by another one.
  const missing = await pin({ library_prompt_id: 'p', library_prompt_version: 'elsewhere' });
  assert.equal(missing.host.querySelector('[data-pin="version"]').value, 'elsewhere');
  assert.deepEqual(missing.fields(), []);
});
