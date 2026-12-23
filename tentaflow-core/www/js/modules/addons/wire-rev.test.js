// =============================================================================
// File: modules/addons/wire-rev.test.js
// Description: A refused package upload is worded for the author in every
// console language: what does not match and what to do about it. The server's
// sentence never reaches the screen, and any other error stays as it is.
// =============================================================================

import { I18n } from '../../lib/actions/_test-setup.js';
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';

const { ApiBinary } = await import('/js/protocol/api-binary-shim.js');
const { packageRefusalText } = await import('/js/modules/addons/wire-rev.js');

for (const lang of ['pl', 'en', 'de', 'es', 'fr']) {
  test(`a refused upload says what to do (${lang})`, async (t) => {
    t.mock.method(ApiBinary, 'action', async () => ({ payload: {} }));
    const texts = JSON.parse(readFileSync(new URL(`../../../i18n/${lang}.json`, import.meta.url)));
    t.mock.method(globalThis, 'fetch', async () => new Response(JSON.stringify(texts)));
    await I18n.setLanguage(lang);
    const words = texts.addon_wire_rev;
    assert.equal(
      packageRefusalText('internal: addon_wire_rev_refused:missing:3: addon has no section'),
      words.missing.replace('{expected}', '3'),
    );
    assert.equal(
      packageRefusalText('addon_wire_rev_refused:1:3: addon speaks 1'),
      words.mismatch.replace('{found}', '1').replace('{expected}', '3'),
    );
    assert.equal(packageRefusalText('addon_wire_rev_refused:duplicate:3: addon names it twice'), words.duplicate);
    assert.equal(packageRefusalText('client_code_bundled_only: client.wasm'), words.client_code);
    assert.equal(
      packageRefusalText('internal: addon_port_type_refused:["Ocena [EKG]","in","objekt","any, json"]'),
      words.port_type.replace('{block}', 'Ocena [EKG]').replace('{port}', 'in').replace('{type}', 'objekt').replace('{known}', 'any, json'),
    );
    assert.equal(packageRefusalText('disk full'), null);
  });
}
