// ============ File: rights.test.js - What the page of a person says they can do, where from, and what a change sends. ============

import { window } from '../../sdk-runtime/_dom-test-harness.js';
import test from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';

for (const name of ['MutationObserver', 'ResizeObserver', 'Document', 'CSS']) globalThis[name] = window[name];
globalThis.localStorage ??= { getItem: () => null, setItem: () => {}, removeItem: () => {} };
const pl = JSON.parse(readFileSync(new URL('../../../i18n/pl.json', import.meta.url), 'utf8'));
const hostFetch = globalThis.fetch;
globalThis.fetch = (url, init) => {
  if (String(url).startsWith('/css/')) return Promise.resolve(new Response(''));
  if (String(url).startsWith('/i18n/')) return Promise.resolve(new Response(JSON.stringify(pl)));
  return hostFetch(url, init);
};

const { I18n } = await import('../../i18n.js');
await I18n.setLanguage('pl').catch(() => {});
const { ApiBinary } = await import('../../protocol/api-binary-shim.js');
const { answerOf, mountRights, sourceOf } = await import('./rights.js');

const ANALYST = { id: '00000000-0000-4000-8000-000000000011', name: 'Analyst' };
const right = (more) => ({ right: '*', name: '', allowed: false, from: 'none', groups: [], every: false, own: '', needs: null, ...more });
const thing = (kind, id, rights) => ({ kind, id, name: id, instance: '', place: '', rights });
const says = (x, whose = 'user') => [answerOf(x)[1], sourceOf(x, whose)];

test('an answer comes with the role, the group or the exception it comes from', () => {
  const byRole = right({ allowed: true, from: 'group', groups: [ANALYST], every: true });
  assert.deepEqual(says(thing('model', 'bielik', [byRole])), ['Może', 'rola Analityk, wpis dla wszystkich modeli']);
  assert.deepEqual(says(thing('flow', 'f1', [right({ from: 'own', own: 'deny' })])), ['Nie może', 'wyjątek tej osoby']);
  assert.deepEqual(says(thing('flow', 'f1', [right({ from: 'own', own: 'deny' })]), 'group'), ['Nie może', 'wpis tej grupy']);
  assert.deepEqual(says(thing('model', 'bielik', [right()])), ['Nie może', 'nikt nie dał tego prawa']);
  const alias = right({ from: 'target', needs: 'secret' });
  assert.deepEqual(says(thing('alias', 'fast', [alias])), ['Nie może', 'alias prowadzi do secret, a tego ta osoba nie może używać']);

  // Of a module that opens in part, only where the open part comes from.
  const lab = { id: 'g1', name: 'Laboratorium' };
  const module = thing('module', 'm1', [right({ right: 'a', allowed: true, from: 'group', groups: [lab] }), right({ right: 'b' })]);
  assert.deepEqual(says(module), ['Część: 1 z 2', 'grupa Laboratorium']);
});

test('a change is stored as an exception of the person, and names stay text', async () => {
  const evil = '<img src=x>';
  const sent = [];
  ApiBinary.one = async () => ({ entries: [] });
  ApiBinary.action = async (kind, request) => {
    if (kind !== 'iamSubjectRightsRequest') { sent.push([kind, request]); return {}; }
    return { rights: { administrator: false, active: true, things: [{ ...thing('model', 'm1', [right()]), name: evil }] } };
  };
  const host = document.createElement('div');
  document.body.append(host);
  await mountRights(host, { subjectType: 'user', subjectId: 'u1', name: 'anna' });
  const table = host.querySelector('tf-table');
  assert.equal(host.querySelector('img'), null);
  assert.ok(table.rows[0].what.includes('&lt;img src=x&gt;'));

  table.dispatchEvent(new window.CustomEvent('row-click', { detail: { row: table.rows[0] } }));
  const control = document.querySelector('tf-segmented[data-right="*"]');
  control.dispatchEvent(new window.CustomEvent('change', { bubbles: true, detail: { value: 'allow' } }));
  await new Promise((done) => { setTimeout(done, 0); });
  assert.deepEqual(sent, [['iamSetPermissionRequest', { resourceType: 'model', resourceId: 'm1', subjectType: 'user', subjectId: 'u1', accessLevel: 'allow' }]]);
});
