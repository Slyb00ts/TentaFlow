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

  const given = entry('iam.user.role', { username: 'jan', role: { from: null, to: 'auditor' }, previous_access_ended: true });
  assert.equal(whatAbout(given), 'jan · brak → Audytor · koniec dotychczasowego dostępu');

  const groups = entry('iam.user.groups', { username: 'jan', added: ['Laboratorium'], removed: [] });
  assert.equal(whatAbout(groups), 'jan · dodano: Laboratorium');

  const right = entry('iam.permission.set', { name: 'Goście', right: '*', level: { from: null, to: 'deny' } });
  assert.equal(whatAbout(right), 'Goście · brak → zakaz');
  const toModel = { name: 'Goście', subject: 'group:g', resource: 'model:bielik', right: '*', level: { from: null, to: 'allow' } };
  assert.equal(whatAbout(entry('iam.permission.set', toModel, { resource: 'model:bielik' })), 'Goście · bielik · brak → zezwolenie');
  assert.equal(whatAbout(entry('iam.permission.set', toModel, { resource: 'model:*' })), 'Goście · wszystkie · brak → zezwolenie');
  const ofModule = { subject_name: 'Anna', resource_name: 'Notatki', permission_id: '*', grant_mode_old: 'mixed', grant_mode_new: 'allow' };
  assert.equal(whatAbout(entry('addon_permission_set', ofModule)), 'Anna · Notatki · wszystkie prawa · różne → zezwolenie');
  assert.equal(whatAbout(entry('apikey.scope.set', { ...toModel, name: 'Klucz A' }, { resource: 'apikey:k1' })), 'Klucz A · bielik · brak → zezwolenie');

  const refused = entry('access.denied', { reason: 'no_right', message: 'admin', count: 1 }, { resource: 'operation:IamListUsersRequest' });
  assert.equal(whatAbout(refused), 'Użytkownicy: podgląd · brak uprawnienia');
  const operation = (name) => whatAbout(entry('access.denied', {}, { resource: `operation:${name}` }));
  assert.equal(operation('ServiceListRequest'), 'Serwisy: podgląd');
  assert.equal(operation('SettingsUpdateRequest'), 'Ustawienia: zmiana');
  assert.equal(operation('SomethingNewRequest'), 'SomethingNew');
  assert.equal(operation('S3ObjectDeleteRequest'), 'Magazyn danych: usunięcie');
  assert.equal(operation('IamDeleteUserRequest'), 'Użytkownicy: usunięcie');
  const file = entry('access.denied', { operation: 'S3ObjectDeleteRequest', reason: 'no_right', count: 1 }, { resource: 's3_object:wyniki/opisy/rtg.csv' });
  assert.equal(whatAbout(file), 'wyniki/opisy/rtg.csv · Magazyn danych: usunięcie · brak uprawnienia');
  const byKey = entry('access.denied', { by: 'Klucz A', reason: 'no_right', count: 1 }, { resource: 'model:bielik' });
  assert.equal(whatAbout(byKey), 'bielik · brak uprawnienia');
  assert.equal(whoDidIt(byKey), 'klucz Klucz A');

  const network = entry('mesh.network_config.update', null, { details: 'relay: a -> none', resource: 'mesh.network_config' });
  assert.equal(whatHappened(network), 'Zmiana ustawień sieci');
  assert.equal(whatAbout(network), 'relay: a -> none');

  const kept = entry('api.requests.keep', { keep_days: 30, storage: 'sqlite' }, { resource: 'api_requests' });
  assert.equal(whatHappened(kept), 'Zmiana przechowywania żądań do API');
  assert.equal(whatAbout(kept), '30 dni');
  assert.equal(whatAbout(entry('audit.export', null, { details: 'rows=5', resource: 'api_requests' })), 'Żądania do API');

  // An action without words of its own is told by its place, what was done and to what.
  const happened = (action) => whatHappened(entry(action, null));
  assert.equal(happened('s3.bucket.create'), 'Magazyn danych: dodanie (bucket)');
  assert.equal(happened('cluster.add_member'), 'Clusters: dodanie (uczestnik)');
  assert.equal(happened('alias.list_owned'), 'Modele: podgląd');
  assert.equal(happened('nas.approval.expired'), 'TentaNas');
  assert.equal(whatAbout(entry('settings.update', null, { details: '1 keys', resource: 'mesh:abc' })), 'abc');

  // One nobody can place still shows its code and its text.
  const other = entry('cosmos.flare', null, { details: 'node=1', resource: 'node:abc' });
  assert.equal(whatHappened(other), 'cosmos.flare');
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

test('a tab shows its own part of the page and leaves the other tabs within reach', async (context) => {
  context.after(() => AuditScreen.unmount());
  ApiBinary.action = async () => ({ requests: [], next: null, total: 0, keepDays: 90, away: [], records: [] });
  document.body.innerHTML = AuditScreen.render();
  await AuditScreen.mount();
  const tabs = document.getElementById('audit-tabs');
  const seen = () => ['audit-body', 'audit-files', 'audit-api'].filter((id) => !document.getElementById(id).closest('[hidden]'));
  for (const [tab, part] of [['api', 'audit-api'], ['files', 'audit-files'], ['events', 'audit-body']]) {
    tabs.querySelector(`#${tab} button`).click();
    assert.deepEqual(seen(), [part]);
    assert.equal(tabs.querySelectorAll('[hidden]').length, 0);
  }
});

test('the operations on files are asked with their filters, and covered names are said to be covered', async () => {
  const { mountFiles } = await import('./audit/files.js');
  const sent = [];
  ApiBinary.action = async (kind, request) => {
    sent.push(request);
    const record = {
      timeMs: 1766491200000 - sent.length, requestId: `r${sent.length}`, who: '<b>anna</b>', accessKey: 'AK', sessionName: null, from: '10.0.0.7',
      operation: 'GetObject', bucket: 'dicom', object: 'a1b2c3.dcm', status: 403, errorCode: 'AccessDenied', bytesIn: 0, bytesOut: 0, node: { nodeId: 'n1', name: 'węzeł' },
    };
    return { records: [record], next: sent.length === 2 ? '1:r2' : null, namesHidden: true, away: [] };
  };
  const host = document.createElement('div');
  document.body.append(host);
  mountFiles(host);
  const settled = () => new Promise((done) => { setTimeout(done, 0); });
  await settled();
  const text = () => host.querySelector('[data-part="rows"]').textContent.replace(/\s+/g, ' ');
  assert.match(text(), /odmowa Pobranie plikudicom \/ a1b2c3\.dcm <b>anna<\/b> 10\.0\.0\.7/);
  assert.match(host.querySelector('[data-part="notes"]').textContent, /Nazwy plików są zakryte/);

  host.querySelector('[data-f="person"]').dispatchEvent(new window.CustomEvent('change', { bubbles: true, detail: { value: ' anna ' } }));
  await settled();
  assert.deepEqual([sent[1].filters.person, sent[1].before], ['anna', null]);
  host.querySelector('[data-part="more"]').dispatchEvent(new window.Event('click'));
  await settled();
  assert.deepEqual([sent[2].filters.person, sent[2].before], ['anna', '1:r2']);
  assert.equal(host.querySelectorAll('[data-record]').length, 2);
});
