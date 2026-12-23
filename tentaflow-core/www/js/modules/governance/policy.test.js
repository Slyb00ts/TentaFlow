// ============ File: policy.test.js - A consent names an external service as it is now, and one whose service moved says so. ============

import { window } from '../../sdk-runtime/_dom-test-harness.js';
import test from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';

globalThis.MutationObserver ??= window.MutationObserver;
globalThis.ResizeObserver ??= window.ResizeObserver;
Object.defineProperty(globalThis, 'localStorage', { value: window.localStorage, configurable: true });
globalThis.fetch = async (url) => new Response(readFileSync(new URL(`../../..${url}`, import.meta.url)), { headers: { 'Content-Type': 'application/json' } });
localStorage.setItem('tentaflow_lang', 'en');
const { I18n } = await import('/js/i18n.js');
await I18n.init();
for (const part of ['tf-select', 'tf-input', 'tf-textarea', 'tf-toggle']) await import(`/js/components/${part}.js`);
const { showPolicy } = await import('./policy.js');

const quiet = () => new Promise((done) => { setTimeout(done, 5); });
const rule = (scope, target, enabled = true) => ({
  destination: 'external_service', scope, target, format: 'text', privateFields: [], publicFields: [], purpose: 'tests', recipient: 'laboratory',
  riskAssessment: 'low', enabled,
});

async function show(releases) {
  document.body.innerHTML = '<div id="host"></div>';
  window.HTMLElement.prototype.scrollIntoView = () => {};
  const host = document.getElementById('host');
  const sent = [];
  await showPolicy({
    host, state: {}, can: () => true, go: async () => {},
    send: async (action, fields) => {
      if (action === 'SetPolicy') sent.push(fields);
      return {
        revision: 3, enforcement: 'local', models: [], purposes: [], detector: 'd', releases, activities: [], datasets: [],
        services: [['lab', 'Laboratory', 'https://lab.example.test'], ['reg', 'Register', 'https://new.example.test']],
      };
    },
  });
  await quiet();
  return { host, sent, rules: () => [...host.querySelectorAll('[data-items="releases"] .dg-rule')] };
}

test('a consent whose service moved or is gone is not shown as working', async () => {
  const { rules } = await show([rule('lab', 'https://lab.example.test'), rule('reg', 'https://old.example.test'), rule('x', 'https://x.example.test')]);
  const said = rules().map((item) => [item.querySelector('strong').textContent, item.querySelector('[data-state]').textContent]);
  assert.match(said[0].join(' '), /^Laboratory · https:\/\/lab\.example\.test .*On$/);
  assert.match(said[1].join(' '), /^Register · https:\/\/old\.example\.test .*Address changed$/);
  assert.match(said[2].join(' '), /Service removed$/);
  rules()[1].querySelector('[data-action="edit"]').click();
  assert.match(rules()[1].textContent + rules()[1].innerHTML, /It is now https:\/\/new\.example\.test/);
});

test('a new consent takes the address of the chosen service, which nobody types', async () => {
  const { host, sent, rules } = await show([]);
  host.querySelector('[data-action="add-external_service"]').click();
  await quiet();
  const [added] = rules();
  const field = (key) => added.querySelector(`[data-field="${key}"]`);
  field('scope').value = 'reg';
  field('scope').dispatchEvent(new window.Event('change', { bubbles: true }));
  assert.match(added.querySelector('[data-address]').textContent, /https:\/\/new\.example\.test/);
  for (const [key, text] of [['recipient', 'laboratory'], ['purpose', 'tests'], ['riskAssessment', 'low']]) field(key).value = text;
  added.querySelector('[data-enable]').checked = true;
  host.querySelector('[data-action="save"]').click();
  await quiet();
  assert.deepEqual(sent.map((policy) => policy.releases), [[rule('reg', 'https://new.example.test')]]);
});
