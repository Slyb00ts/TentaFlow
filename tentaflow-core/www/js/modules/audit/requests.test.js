// ============ File: requests.test.js - What the tab of API requests says and asks for. ============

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
const { mountRequests } = await import('./requests.js');
const { lostSentence, openKeeping } = await import('./requests/keep.js');
const { lasted, outcome, requestName, routesNamed, sender } = await import('./requests/words.js');

const settle = () => new Promise((done) => { setTimeout(done, 0); });
const request = (more) => ({
  timeMs: Date.UTC(2026, 11, 23, 16, 3, 58), method: 'POST', route: '/v1/chat/completions', path: '/v1/chat/completions',
  status: 200, durationMs: 2400, from: '10.20.4.17', who: 'Ewa Zielińska', keyName: 'Portal', nodeId: 'n1', nodeName: 'serwerownia-1', ...more,
});

test('a request is named by what it does, who sent it and how it ended', () => {
  assert.equal(requestName(request()), 'Rozmowa z modelem');
  const topic = { route: '/v1/bus/instances/:instance/topics/:topic/records', path: '/v1/bus/instances/b1/topics/wyniki/records' };
  assert.equal(requestName(request({ ...topic })), 'Wysłanie wiadomości do TentaBus');
  assert.equal(requestName(request({ ...topic, method: 'GET' })), 'Odczyt wiadomości z TentaBus');
  assert.equal(requestName(request({ route: '/v1', path: '/v1' })), 'POST /v1');
  assert.equal(sender(request()), 'Portal');
  assert.equal(sender(request(), true), 'klucz „Portal”, Ewa Zielińska');
  assert.equal(sender(request({ keyName: null })), 'Ewa Zielińska');
  assert.equal(sender(request({ keyName: null, who: null })), 'bez klucza');
  assert.deepEqual([200, 401, 403, 429, 404, 500].map((status) => outcome(status)[1]), ['udane', 'odmowa', 'odmowa', 'odmowa', 'błąd', 'błąd']);
  assert.deepEqual([3, 840, 2400, 90_000].map(lasted), ['3 ms', '840 ms', '2,4 s', '1,5 min']);
  assert.deepEqual(routesNamed('ROZMOWA').map(({ start }) => start), ['/v1/chat/completions', '/v1/messages']);
  assert.deepEqual(routesNamed('Wysłanie wiadomości'), [
    { method: 'POST', start: '/v1/bus/topics/:topic/records' },
    { method: 'POST', start: '/v1/bus/instances/:instance/topics/:topic/records' },
  ]);
});

test('the list filters on the server, and the address shows at once in a request', async () => {
  const asked = [];
  ApiBinary.action = async (kind, payload) => {
    asked.push([kind, payload]);
    return { requests: [request({ who: '<b>Ewa</b>', keyName: null, status: 403 })], next: null, total: 12408, keepDays: 90, away: [{ nodeId: 'n2', name: 'zapas' }] };
  };
  const host = document.createElement('div');
  document.body.append(host);
  let said = '';
  const tab = mountRequests(host, { says: (text) => { said = text; } });
  await settle();
  assert.equal(said.replace(/\s/g, ' '), '12 408 żądań z ostatnich 90 dni');
  assert.ok(host.textContent.includes('Brakuje żądań z węzłów, które teraz nie odpowiadają: zapas.'));
  assert.equal(host.querySelector('b'), null);

  const result = host.querySelector('[data-f="result"]');
  result.dispatchEvent(new window.CustomEvent('change', { bubbles: true, detail: { value: 'refused' } }));
  await settle();
  assert.equal(asked.at(-1)[1].filters.result, 'refused');

  host.querySelector('[data-request]').click();
  const facts = [...document.querySelector('tf-window').querySelectorAll('.audit-facts')].map((el) => el.textContent);
  assert.ok(facts[0].includes('10.20.4.17'), 'the address is not under the fold');
  assert.ok(facts[1].includes('POST /v1/chat/completions'));
  assert.equal(tab.refresh() instanceof Promise, true);
});

test('a long log is not counted to the end, and an incomplete file says what is missing', async () => {
  const away = [{ nodeId: '', name: 'Kopia' }];
  ApiBinary.action = async (kind) => (kind === 'requestLogListRequest'
    ? { requests: [request()], next: null, total: 100_001, keepDays: 90, away: [] }
    : { csv: 'time\n', rowCount: 100_000, more: true, away });
  globalThis.URL.createObjectURL ??= () => 'blob:x';
  globalThis.URL.revokeObjectURL ??= () => {};
  const host = document.createElement('div');
  let said = '';
  const tab = mountRequests(host, { says: (text) => { said = text; } });
  await settle();
  assert.equal(said.replace(/\s/g, ' '), 'ponad 100 000 żądań z ostatnich 90 dni');
  await tab.exportCsv();
  const told = document.body.textContent;
  assert.ok(told.includes('wybierz krótszy okres') && told.includes('nie odpowiadają: Kopia'), told.slice(-400));
});

test('missing entries are told with what to do, and the choice of a database names its bridge', async () => {
  const store = { keepDays: 90, storage: 'sqlite', pgBridgeId: null, pgBridges: [{ id: 'br1', name: 'Kopia' }], rows: 12408, bytes: 6 * 1024 * 1024, lost: 14, lostSinceMs: Date.UTC(2026, 11, 20, 12) };
  assert.equal(lostSentence({ ...store, lost: 0 }), '');
  assert.equal(lostSentence(store), 'Od 20 grudnia brakuje 14 wpisów, bo serwer nie nadążał z zapisem. Same żądania zostały obsłużone. Jeżeli ta liczba rośnie, przenieś zapis do bazy PostgreSQL w „Więcej ustawień”.');
  assert.ok(lostSentence({ ...store, storage: 'postgres' }).endsWith('sprawdź, czy baza PostgreSQL działa i ma wolne miejsce.'));

  const sent = [];
  ApiBinary.action = async (kind, payload) => { sent.push([kind, payload]); return { store }; };
  let saved = 0;
  const win = await openKeeping({ onSaved: () => { saved += 1; } });
  const [days, place] = win.querySelectorAll('tf-select');
  assert.equal(days.value, '90');
  days.value = '180';
  place.value = 'br1';
  win.querySelector('[data-act="submit"]').click();
  await settle();
  assert.deepEqual(sent.at(-1), ['requestLogStoreSetRequest', { keepDays: 180, storage: 'postgres', pgBridgeId: 'br1' }]);
  assert.equal(saved, 1);
});
