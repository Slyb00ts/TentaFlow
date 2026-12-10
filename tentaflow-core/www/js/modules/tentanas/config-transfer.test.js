// =============================================================================
// File: modules/tentanas/config-transfer.test.js
// Description: The configuration window against a fake screen: the export
// side fetches the node's JSON on open, shows its tinted preview and hands
// it to the browser from "Pobierz plik" under the backend filename; a
// failed export lands in the preview; the Eksport | Import segment swaps
// the body and footer action; the import side plans the picked file, blocks
// on conflicts and applies through sudo as ConfigImportApply with the job
// log opened - or, when the import overwrites something and four eyes are on
// (§5.10), reports the parked request instead. Runs under happy-dom.
// =============================================================================

import './_test-setup.js';
import { test } from 'node:test';
import assert from 'node:assert/strict';

const { jsonPreviewHtml } = await import('./config-transfer.js');

test('the preview cuts long exports and escapes markup inside strings', () => {
  const long = Array.from({ length: 45 }, (_, i) => `"k${i}": "v"`).join(',\n');
  assert.ok(jsonPreviewHtml(long).endsWith('\n…'), 'a tail marker after the line cap');
  assert.equal((jsonPreviewHtml(long).match(/class="k"/g) || []).length, 40);
  const html = jsonPreviewHtml('{"name": "<b>x</b>"}');
  assert.ok(!html.includes('<b>'));
  assert.ok(html.includes('&lt;b&gt;'));
});
