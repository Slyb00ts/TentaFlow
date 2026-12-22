// ============ File: catalog.test.js - A reviewer sees which assessment counts and rules out only what was on the screen. ============

import { window } from '../../sdk-runtime/_dom-test-harness.js';
import test from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';

globalThis.MutationObserver ??= window.MutationObserver;
globalThis.CSS ??= window.CSS;
Object.defineProperty(globalThis, 'localStorage', { value: window.localStorage, configurable: true });
globalThis.fetch = async (url) => new Response(readFileSync(new URL(`../../..${url}`, import.meta.url)), { headers: { 'Content-Type': 'application/json' } });
localStorage.setItem('tentaflow_lang', 'en');
const { I18n } = await import('/js/i18n.js');
await I18n.init();
const { showAsset } = await import('./catalog.js');

const quiet = () => new Promise((done) => { setTimeout(done, 0); });
const assessment = (id, status, categories, createdAt) => ({
  assessmentId: id, versionId: 'v', status, categories, reason: 'full_text', detector: null, taskId: null, actorId: 'anna', createdAt,
});

test('the assessment that counts is marked, and a review names every category that was shown', async () => {
  const asset = {
    assetId: 'a', kind: 'project_file', namespaceId: 'p', nativeId: 'f', name: 'letter.pdf', ownerId: null, versionId: 'v', versionNumber: 1,
    sourceVersion: 's', status: 'detected', categories: ['PHONE_NUMBER'], removedAt: null, updatedAt: '2026-12-22T10:00:00Z',
  };
  // The finding came late from another node; the exclusion made after it did not know of it.
  const assessments = [
    assessment('late', 'detected', ['PHONE_NUMBER'], '2026-12-20T10:00:00Z'), assessment('person', 'excluded', ['EMAIL_ADDRESS'], '2026-12-22T10:00:00Z'),
    assessment('first', 'detected', ['EMAIL_ADDRESS'], '2026-12-21T10:00:00Z'),
  ];
  const version = { versionId: 'v', versionNumber: 1, sourceVersion: 's', digest: '', createdAt: '2026-12-19T10:00:00Z', assessments };
  const sent = [];
  document.body.innerHTML = '<div id="host"></div>';
  const host = document.getElementById('host');
  window.HTMLElement.prototype.scrollIntoView = () => {};
  await showAsset({
    host, state: { id: 'a' }, signal: new AbortController().signal, can: (right) => right === 'catalog.review', entitle() {}, go() {}, async saved() {},
    send: async (action, fields) => {
      if (action === 'ReviewAsset') sent.push(fields);
      return action === 'GetAsset' ? { asset, versions: [version], people: [['anna', 'Anna Nowak']], total: 1 } : { assets: [], rows: [] };
    },
  });
  await quiet();

  const history = [...host.querySelectorAll('.dg-history > li')];
  assert.deepEqual(history.map((item) => /Current/.test(item.textContent)), [true, false, false]);
  assert.deepEqual(history.map((item) => /ruled out after review:/.test(item.textContent)), [false, true, false]);

  host.querySelector('[data-action="review"]').click();
  await quiet();
  const box = host.querySelector('[data-review]');
  box.querySelector('[data-field="personal"]').value = 'no';
  box.querySelector('[data-field="reason"]').value = 'Made-up data';
  box.querySelector('[data-action="save"]').click();
  await quiet();
  assert.deepEqual(sent, [{
    assetId: 'a', versionId: 'v', assessmentId: 'late', shown: ['PHONE_NUMBER', 'EMAIL_ADDRESS'], personal: false, reason: 'Made-up data',
  }]);
});
