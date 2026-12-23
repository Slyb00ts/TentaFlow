// ============ File: list.test.js - The tasks nobody assessed are counted and opened under the filters of the list beside them. ============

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
await import('/js/components/tf-table.js');
const { showList } = await import('./list.js');

const task = (n, status) => ({
  taskId: `task-${n}`, actorKind: 'user', actorId: 'u', actorName: 'Anna Nowak', origin: 'chat', operation: 'chat', status,
  startedAt: '2026-12-22T12:07:31Z', finishedAt: '2026-12-22T12:07:32Z', models: [], calls: 1, checks: 0, retries: 0, attempts: 1, matching: 1, privacy: { personal: 'yes' },
});

test('the tasks without an assessment follow the filters of the list, and a number that cannot be read costs nothing else', async () => {
  const held = { query: 'anna', status: 'failed', assetId: 'asset-1', from: '2026-12-01T00:00:00Z' };
  const names = { assetId: 'scan.png' };
  const show = async (unassessed) => {
    document.body.innerHTML = '<main id="main"><div id="actions"></div><div id="host"></div></main>';
    const seen = { asked: [], went: [], host: document.getElementById('host'), actions: document.getElementById('actions') };
    const answers = {
      ListTasks: (filter) => filter.personal === 'unknown' ? { total: unassessed() }
        : { rows: [task(1, 'completed'), task(2, 'failed')], versions: [], total: 2, incomplete: false, subjects: [] },
      AssetLabels: () => ({ assets: [] }),
    };
    await showList({
      host: seen.host, actions: seen.actions, state: { tab: 'missing', filter: { ...held }, names: { ...names }, offset: 0 },
      signal: new AbortController().signal, can: () => true, go: async (...where) => { seen.went.push(where); },
      send: async (action, fields) => {
        if (action === 'ListTasks') seen.asked.push(fields);
        return answers[action](fields);
      },
    });
    await new Promise((done) => { setTimeout(done, 20); });
    seen.button = seen.host.querySelector('[data-action="unknown"]');
    seen.rows = [...seen.host.querySelector('tf-table').shadowRoot.querySelectorAll('tbody tr')].map((row) => row.textContent);
    seen.exports = !seen.actions.querySelector('[data-action="export"]').hasAttribute('disabled');
    return seen;
  };

  const counted = await show(() => 3);
  assert.deepEqual(counted.asked, [{ ...held, missing: true, limit: 40, offset: 0 }, { ...held, personal: 'unknown', limit: 1 }]);
  assert.match(counted.button.textContent, /\(3\)$/);
  counted.button.querySelector('button').click();
  await new Promise((done) => { setTimeout(done, 0); });
  assert.deepEqual(counted.went, [['jobs', null, { filter: { ...held, personal: 'unknown' }, names }]]);
  // Two tasks of one name differ by how they ended.
  assert.match(counted.rows[0], /Completed/);
  assert.match(counted.rows[1], /Failed/);

  assert.equal((await show(() => 0)).button, null);

  const failed = await show(() => { throw new Error('no answer'); });
  assert.deepEqual([failed.rows.length, failed.exports, failed.host.querySelector('[data-notice]').textContent], [2, true, '']);
  assert.doesNotMatch(failed.button.textContent, /\d/);
});
