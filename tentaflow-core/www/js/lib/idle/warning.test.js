// ============ File: warning.test.js - What the question whether anybody is here says, and what each way out of it means. ============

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
const { showIdleWarning } = await import('./warning.js');

const open = () => {
  const said = [];
  const warning = showIdleWarning({ idleMs: 29 * 60_000, stay: () => said.push('stay'), end: () => said.push('end') });
  return { said, warning, win: [...document.querySelectorAll('tf-window')].at(-1) };
};
const press = (win, action) => win.dispatchEvent(new window.CustomEvent('action', { detail: { action } }));

test('the question counts down, and only "log out now" ends the session', () => {
  const { said, warning, win } = open();
  warning.left(46_200);
  assert.equal(win.querySelector('.idle-warning p').textContent.trim(), 'Od 29 minut nikt nic tu nie robił. Wylogujemy Cię za 47 sekund.');
  press(win, 'end');
  press(win, 'stay');
  assert.deepEqual(said, ['end']);

  const second = open();
  press(second.win, 'stay');
  const third = open();
  third.win.dispatchEvent(new window.CustomEvent('closing'));
  assert.deepEqual([second.said, third.said], [['stay'], ['stay']]);

  // Taken away because somebody is in another tab: nobody has answered it.
  const fourth = open();
  fourth.warning.close();
  assert.deepEqual(fourth.said, []);
});
