// ============ File: audit.test.js - What an audit entry says in words, and what the filters of the log ask for. ============

import { window } from '../sdk-runtime/_dom-test-harness.js';
import test from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';

for (const name of ['MutationObserver', 'ResizeObserver', 'Document', 'CSS']) globalThis[name] = window[name];
globalThis.localStorage ??= { getItem: () => null, setItem: () => {}, removeItem: () => {} };
const pl = JSON.parse(readFileSync(new URL('../../i18n/pl.json', import.meta.url), 'utf8'));
const hostFetch = globalThis.fetch;
globalThis.fetch = (url, init) => {
  if (String(url).startsWith('/css/')) return Promise.resolve(new Response(''));
  if (String(url).startsWith('/i18n/')) return Promise.resolve(new Response(JSON.stringify(pl)));
  return hostFetch(url, init);
};

const { I18n } = await import('../i18n.js');
await I18n.setLanguage('pl').catch(() => {});
const { ApiBinary } = await import('../protocol/api-binary-shim.js');
ApiBinary.client = async () => ({ addUnsolicitedListener: () => () => {} });
const asked = [];
const entry = (action, details, more = {}) => ({
  id: 1, timestamp: '2026-12-23 08:00:00', action, resource: null, ipAddress: '10.0.0.7', details: JSON.stringify(details), ...more,
});
ApiBinary.one = async (kind, request) => {
  if (kind !== 'auditLogListRequest') return {};
  asked.push(request);
  return { entries: [entry('user.login_failed', { name: '<b>an</b>…', reason: 'unknown_login', count: 1 })], totalCount: 1 };
};

const { whatAbout, whatHappened, whoDidIt } = await import('./audit/words.js');
const { default: AuditScreen } = await import('./audit.js');

test('an entry says what happened, to whom, from what to what and why', () => {
  const failed = entry('user.login_failed', { name: 'anna', reason: 'wrong_password', count: 12 }, { resource: 'user:u1' });
  assert.equal(whatHappened(failed), 'Nieudane logowanie');
  assert.equal(whatAbout(failed), 'anna · złe hasło · 12 razy');
  assert.equal(whoDidIt(failed), '-');

  const role = entry('iam.user.role', { username: 'jan', role: { from: 'user', to: 'admin' } }, { userId: 'a', userName: 'szef' });
  assert.equal(whatAbout(role), 'jan · użytkownik → administrator');
  assert.equal(whoDidIt(role), 'szef');

  const groups = entry('iam.user.groups', { username: 'jan', added: ['Laboratorium'], removed: [] });
  assert.equal(whatAbout(groups), 'jan · dodano: Laboratorium');

  const right = entry('iam.permission.set', { name: 'Goście', right: '*', level: { from: null, to: 'deny' } });
  assert.equal(whatAbout(right), 'Goście · brak → zakaz');
  const toModel = { name: 'Goście', subject: 'group:g', resource: 'model:bielik', right: '*', level: { from: null, to: 'allow' } };
  assert.equal(whatAbout(entry('iam.permission.set', toModel, { resource: 'model:bielik' })), 'Goście · bielik · brak → zezwolenie');
  assert.equal(whatAbout(entry('iam.permission.set', toModel, { resource: 'model:*' })), 'Goście · wszystkie · brak → zezwolenie');
  assert.equal(whatAbout(entry('apikey.scope.set', { ...toModel, name: 'Klucz A' }, { resource: 'apikey:k1' })), 'Klucz A · bielik · brak → zezwolenie');

  const refused = entry('access.denied', { reason: 'no_right', message: 'admin', count: 1 }, { resource: 'operation:IamListUsersRequest' });
  assert.equal(whatAbout(refused), 'IamListUsers · brak uprawnienia');
  const byKey = entry('access.denied', { by: 'Klucz A', reason: 'no_right', count: 1 }, { resource: 'model:bielik' });
  assert.equal(whatAbout(byKey), 'bielik · brak uprawnienia');
  assert.equal(whoDidIt(byKey), 'klucz Klucz A');

  const network = entry('mesh.network_config.update', null, { details: 'relay: a -> none', resource: 'mesh.network_config' });
  assert.equal(whatHappened(network), 'Zmiana ustawień sieci');
  assert.equal(whatAbout(network), 'relay: a -> none');

  // An action nobody named here still shows its code and its text.
  const other = entry('mesh.pair', null, { details: 'node=1', resource: 'node:abc' });
  assert.equal(whatHappened(other), 'mesh.pair');
  assert.equal(whatAbout(other), 'abc · node=1');
});

test('the filters are asked of the server, and what was typed is shown as text', async () => {
  document.body.innerHTML = AuditScreen.render();
  await AuditScreen.mount();
  assert.match(document.getElementById('audit-body').textContent, /<b>an<\/b>… · nie ma takiego konta/);

  const change = (id, value) => document.getElementById(id)
    .dispatchEvent(new window.CustomEvent('change', { detail: { value } }));
  change('audit-f-kind', 'refusals');
  change('audit-f-person', ' anna ');
  await new Promise((done) => { setTimeout(done, 0); });
  const last = asked.at(-1);
  assert.deepEqual([last.kind, last.person, last.severity, last.offset], ['refusals', 'anna', null, 0]);
  AuditScreen.unmount();
});
