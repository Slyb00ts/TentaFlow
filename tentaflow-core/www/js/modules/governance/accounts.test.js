// ============ File: accounts.test.js - An account has one name in the filter, the list and the details, in every language. ============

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
const { account, performer } = await import('./widgets.js');

const at = '2026-12-22T12:07:31Z';
// [account in Core, actor kind, whose account, name kept, channel]
const recorded = [
  ['person', 'api_key', 'user', 'Administrator', 'api'],
  ['person', 'user', 'user', 'Administrator', 'chat'],
  ['key', 'api_key', 'api_key', 'Administrator', 'api'],
  ['catalog.project_files', 'system', 'system', 'catalog.project_files', 'project'],
  ['project_studio', 'system', 'system', 'project_studio', 'project'],
  ['catalog.ml_studio', 'system', 'system', 'catalog.ml_studio', 'dashboard'],
  ['catalog.s3_objects', 'system', 'system', 'catalog.s3_objects', 'system'],
  ['job-7', 'system', 'system', 'job-7', 'scheduler'],
];
const rows = recorded.map(([actorId, actorKind, accountKind, actorName, origin], n) => ({
  taskId: `task-${n}`, actorId, actorKind, accountKind, actorName, origin, operation: 'chat', status: 'completed', startedAt: at, finishedAt: at,
  models: [], calls: 1, checks: 0, retries: 0, attempts: 1, matching: 1, privacy: { personal: 'no' },
}));
// As Core answers: one entry an account, and the ones that are no person's whatever was asked for.
const choices = [
  ['person', 'Administrator', 'user', at], ['key', 'Administrator', 'api_key', at], ['catalog.ml_studio', 'dashboard', 'system', at],
  ['catalog.project_files', 'project', 'system', at], ['system/project', 'project', 'system', at], ['system/scheduler', 'scheduler', 'system', at],
  ['catalog.s3_objects', 'system', 'system', at],
];
const names = [
  'Administrator', 'Administrator (API key)', 'System (ML Studio, data classification)', 'System (Project, file classification)', 'System (Project)',
  'System (S3 storage, file classification)', 'System (Scheduler)',
];

test('the filter offers each account once under the name it has in the list, and a typed name finds it', async () => {
  document.body.innerHTML = '<main id="main"><div id="actions"></div><div id="host"></div></main>';
  const host = document.getElementById('host');
  const asked = [];
  const view = {
    host, state: { tab: 'jobs', filter: {}, offset: 0 }, signal: new AbortController().signal, can: () => true, actions: document.getElementById('actions'),
    send: async (action, fields) => {
      if (action === 'ListTasks') asked.push(fields);
      if (action === 'TaskChoices') {
        const found = ([, name, kind]) => kind !== 'user' || name.toLowerCase().includes(fields.query.toLowerCase());
        return { options: fields.field === 'actor' ? choices.filter(found) : [] };
      }
      return { rows, versions: [], subjects: [], total: rows.length, incomplete: false };
    },
  };
  const settle = (ms = 20) => new Promise((done) => { setTimeout(done, ms); });
  await showList(view);
  const cells = [...host.querySelector('tf-table').shadowRoot.querySelectorAll('.dg-cell--actor')];
  const shown = cells.map((cell) => cell.querySelector('.dg-person > span').textContent);
  assert.deepEqual([...new Set(shown)].sort(), [...names].sort());
  assert.deepEqual(cells.map((cell) => cell.querySelector('.dg-secondary')?.textContent), ['with an API key', ...Array(7).fill(undefined)]);

  host.querySelector('[data-action="filters"]').click();
  await settle();
  const box = host.querySelector('tf-combobox[data-field="actorId"]');
  const offered = () => [...box.querySelectorAll('.tf-combobox-option:not([hidden])')].map((option) => option.textContent.trim());
  assert.deepEqual([...offered()].sort(), [...names].sort());
  assert.deepEqual(offered().slice(0, 2), names.slice(0, 2), 'accounts stand in the order of the names shown');

  const input = box.querySelector('input');
  const type = async (text) => {
    input.focus();
    input.value = text;
    input.dispatchEvent(new window.Event('input', { bubbles: true }));
    await settle(250);
  };
  await type('api key');
  assert.deepEqual(offered(), ['Administrator (API key)']);
  await type('classification');
  assert.equal(offered().length, 3);
  for (const [name, id] of [['System (Project)', 'system/project'], ['System (Project, file classification)', 'catalog.project_files'], ['Administrator', 'person']]) {
    await type(name);
    host.querySelector('[data-action="apply"]').click();
    await settle();
    assert.equal(asked.at(-1).actorId, id);
    assert.ok(host.querySelector('[data-active]').textContent.includes(`Initiating account: ${name}`));
  }
});

test('a worker of the system is called the same as an account and as the one who made the call', async (run) => {
  // There is no node here to keep the language of the reader.
  run.mock.method(console, 'warn', () => {});
  const said = new Set();
  for (const language of ['pl', 'en', 'de', 'es', 'fr']) {
    await I18n.setLanguage(language);
    for (const [actorId, actorKind, accountKind, actorName, origin] of recorded.filter(([, kind]) => kind === 'system')) {
      const name = account({ actorId, actorKind, accountKind, actorName, origin });
      assert.equal(performer({ kind: 'system', id: actorId, name: '' }, origin), name);
      assert.doesNotMatch(name, /catalog|classifier|_|job-7/);
      said.add(`${language} ${name}`);
    }
  }
  assert.equal(said.size, 25);
  assert.ok(said.has('pl System (Projekt)'));
});
