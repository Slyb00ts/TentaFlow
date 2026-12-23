// ============ File: lib/hard-reload.test.js - A full reload removes our own offline copy and nothing else ============

import { test } from 'node:test';
import assert from 'node:assert/strict';
import { hardReload } from './hard-reload.js';

function browser({ refuses = false } = {}) {
  const log = [];
  const registration = (scriptURL) => ({ active: { scriptURL }, unregister: async () => { log.push(`gone ${scriptURL}`); } });
  const serviceWorker = {
    getRegistrations: async () => {
      if (refuses) throw new Error('not allowed');
      return [registration('https://node/sw.js'), registration('https://node/other/worker.js')];
    },
  };
  Object.defineProperty(globalThis, 'navigator', { value: { serviceWorker }, configurable: true });
  globalThis.caches = {
    keys: async () => ['tentaflow-1a2b', 'other-application'],
    delete: async (name) => { log.push(`gone ${name}`); },
  };
  return { log, reload: () => log.push('reload') };
}

test('our worker and its cache are gone before the page is asked for again', async () => {
  const { log, reload } = browser();
  await hardReload({ reload });
  assert.deepEqual(log, ['gone https://node/sw.js', 'gone tentaflow-1a2b', 'reload']);
});

test('the page is loaded again also when the browser does not let the copy be removed', async () => {
  const { log, reload } = browser({ refuses: true });
  await hardReload({ reload });
  assert.deepEqual(log, ['reload']);
});
