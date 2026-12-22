// ============ File: users-data-access.test.js - A member's own set of rights is told apart from the role's, also when both are the same. ============

import { window } from '../sdk-runtime/_dom-test-harness.js';
import test from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';

globalThis.MutationObserver ??= window.MutationObserver;
globalThis.ResizeObserver ??= window.ResizeObserver;
Object.defineProperty(globalThis, 'localStorage', { value: window.localStorage, configurable: true });
const served = (url) => new URL(String(url).startsWith('/') ? `../..${url}` : url, import.meta.url);
globalThis.fetch = async (url) => new Response(readFileSync(served(url)), {
  headers: { 'Content-Type': String(url).endsWith('.wasm') ? 'application/wasm' : 'application/json' },
});
localStorage.setItem('tentaflow_lang', 'en');
const { I18n } = await import('/js/i18n.js');
await I18n.init();
await import('/js/components/tf-checkbox.js');
const { ApiBinary } = await import('/js/protocol/api-binary-shim.js');
const { showDataAccess } = await import('./users-data-access.js');

const settle = () => new Promise((done) => { setTimeout(done, 0); });

test('an own set equal to the role can be given back, and a box ticked and cleared again is no change', async () => {
  const catalog = ['compliance.catalog.read'];
  let rights = { role: 'dpo', fromRole: catalog, own: catalog };
  const saved = [];
  ApiBinary.action = async (_kind, { orgId, action, fields }) => {
    if (action === 'SetMemberAccess') {
      saved.push(fields);
      rights = { ...rights, own: fields.permissions };
    }
    return { orgId, result: { MemberAccess: { userId: fields.userId, organization: 'Org', rights, grantable: [...catalog, 'compliance.links.read'], editable: true } } };
  };
  document.body.innerHTML = '<div id="host"></div>';
  const host = document.getElementById('host');
  const part = (name) => host.querySelector(`[data-access="${name}"]`);
  const seen = () => [part('source').getAttribute('label'), !part('restore').hasAttribute('disabled'), !part('save').hasAttribute('disabled')];

  await showDataAccess(host, { id: 'u', username: 'anna' }, 'org');
  assert.deepEqual(seen(), ['Set separately', true, false]);
  part('restore').click();
  assert.deepEqual(seen(), ['As the role', false, true]);
  assert.equal(part('state').textContent, 'Unsaved change: the rights will follow the role.');
  part('save').click();
  await settle();
  assert.deepEqual(saved, [{ userId: 'u', previous: { role: 'dpo', fromRole: catalog, own: catalog }, permissions: null }]);
  assert.deepEqual(seen(), ['As the role', false, false]);

  const tick = (checked) => host.querySelector('[data-right="compliance.links.read"]')
    .dispatchEvent(new CustomEvent('change', { detail: { checked } }));
  tick(true);
  assert.deepEqual(seen(), ['Set separately', true, true]);
  tick(false);
  assert.deepEqual(seen(), ['As the role', false, false]);
});
