// =============================================================================
// File: modules/tentabus/journal.test.js
// Description: the Dziennik tab. A preview must not change what is stored (a
// number larger than a browser holds), the filters on screen are the ones that
// were searched, and a refusal or a journal that is gone leaves the choice
// where the reader made it.
// =============================================================================

import { window } from './_test-setup.js';
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';

if (typeof globalThis.Document === 'undefined' && window.Document) globalThis.Document = window.Document;

const { createJournalView, journalRange, numberFilterValid, prettyContent } = await import('./journal.js');
const { paintJournalSection } = await import('./topic-journal.js');

const tick = () => new Promise((r) => setTimeout(r, 0));
const settle = async () => { for (let i = 0; i < 5; i += 1) await tick(); };

test('indenting a message keeps every number and string as it is stored', () => {
  const stored = '{"id":9007199254740993,"ratio":1.10,"big":1e400,"text":"a{b},\\"c\\": 1","empty":{},"list":[]}';
  const shown = prettyContent(stored);
  for (const piece of ['9007199254740993', '1.10', '1e400', '"a{b},\\"c\\": 1"', '"empty": {}', '"list": []']) {
    assert.ok(shown.includes(piece), piece);
  }
  assert.equal(shown.replace(/\s/g, ''), stored.replace(/\s/g, ''));
  assert.equal(prettyContent('MSH|^~\\&|A'), 'MSH|^~\\&|A', 'anything else is shown as stored');
});

test('a number filter is a whole number the query can carry, and a range runs forwards', () => {
  assert.equal(numberFilterValid('partition', ''), true);
  assert.equal(numberFilterValid('partition', '4294967295'), true);
  assert.equal(numberFilterValid('partition', '4294967296'), false);
  assert.equal(numberFilterValid('offset', '9007199254740991'), true);
  assert.equal(numberFilterValid('offset', '9007199254740993'), false);
  assert.equal(numberFilterValid('offset', '-1'), false);
  assert.equal(numberFilterValid('offset', '1.5'), false);
  assert.equal(journalRange({ period: 'custom', from: '2026-01-02T00:00', to: '2026-01-01T00:00' }, 0), null);
});

const STORED = '{"pesel":"***","counter":9007199254740993}';
const row = (o = {}) => ({
  topic: 'wyniki', generation: 1, partition: 0, offset: 7, sourceId: 's', publishedAtMs: 1_700_000_000_000, payloadState: 'masked',
  keyHash: 'abcdef0123456789', correlationId: 'corr-1', producer: 'p1', sizeBytes: 42, loggedBy: 'n1', nodeLabel: 'lab', contentType: 'application/json', ...o,
});
const SOURCES = [
  { bridgeId: 'b1', name: 'dziennik-a', backend: 'postgres', enabled: true },
  { bridgeId: 'b2', name: 'dziennik-b', backend: 'sqlite', enabled: true },
];

/** A view on a fake server; `answer(request)` decides each journal query. */
function mount({ answer = () => ({ rows: [row()], fromMs: 0, toMs: 1, backend: 'postgres' }), sources } = {}) {
  const calls = [];
  const view = createJournalView({
    call: async (kind, request) => {
      calls.push({ kind, request });
      if (kind === 'busLogSourcesRequest') return sources ? sources() : { sources: SOURCES, readableTopics: ['wyniki', 'zlecenia'] };
      return answer(request);
    },
    instanceId: () => 'i1',
    topics: () => ['wyniki', 'zlecenia', 'kadry'],
    describeError: (e) => e.message,
    canManageBridges: () => false,
    openBridges: () => {},
    nodeName: (id, label) => label || id,
    listNodeName: (id, label) => label || 'node bez nazwy',
  });
  const host = document.createElement('div');
  document.body.appendChild(host);
  const q = (role) => host.querySelector(`[data-role="${role}"]`);
  const queries = () => calls.filter((c) => c.kind === 'busLogQueryRequest').map((c) => c.request);
  return { view, host, q, queries, calls };
}

test('only the topics the person may read are offered, and the key search says since when it works', async () => {
  const m = mount();
  m.view.draw(m.host);
  await settle();
  const options = [...m.q('topic').querySelectorAll('option')].map((o) => o.value);
  assert.deepEqual(options, ['', 'wyniki', 'zlecenia'], 'a topic without access is not offered');
  assert.match(m.q('key-state').textContent, /\S/);
});

test('opening the journal of a topic writes its bridge and topic into the filters it searches with', async () => {
  const m = mount();
  m.view.draw(m.host);
  await settle();
  m.q('correlationId').value = 'left-over';
  m.view.show({ topic: 'zlecenia', bridgeId: 'b2' });
  await settle();
  assert.equal(m.q('topic').value, 'zlecenia');
  assert.equal(m.q('bridge').value, 'b2');
  assert.equal(m.q('correlationId').value, '');
  const last = m.queries().at(-1);
  assert.equal(last.bridgeId, 'b2');
  assert.equal(last.topic, 'zlecenia');
  assert.equal(last.correlationId, null);
});

test('a journal that is gone stays chosen, is said so and no other is read in its place', async () => {
  const m = mount();
  m.view.show({ topic: 'wyniki', bridgeId: 'gone' });
  m.view.draw(m.host);
  await settle();
  assert.equal(m.q('bridge').value, 'gone');
  assert.ok(m.q('gone').querySelector('tf-alert'));
  assert.equal(m.queries().length, 0);
});

test('a refused topic keeps the filters and offers all readable topics', async () => {
  const m = mount({
    answer: (request) => {
      if (request.topic === 'zlecenia') throw new Error('bus.log_topic_denied: no access');
      return { rows: [row()], fromMs: 0, toMs: 1, backend: 'postgres' };
    },
  });
  m.view.show({ topic: 'zlecenia', bridgeId: 'b2' });
  m.view.draw(m.host);
  await settle();
  assert.equal(m.q('body').hidden, false, 'the journal stays on screen');
  assert.equal(m.q('topic').value, 'zlecenia');
  const all = m.q('empty').querySelector('[data-role="all-topics"]');
  assert.ok(all);
  all.click();
  await settle();
  assert.equal(m.queries().at(-1).topic, null);
  assert.equal(m.queries().at(-1).bridgeId, 'b2');
});

test('a number that cannot be sent marks its field and searches nothing', async () => {
  const m = mount();
  m.view.draw(m.host);
  await settle();
  const before = m.queries().length;
  m.q('partition').value = '4294967296';
  m.q('search').click();
  await settle();
  assert.equal(m.queries().length, before);
  assert.ok(m.q('partition').getAttribute('error'));
  assert.equal(m.q('partition').value, '4294967296', 'what was typed stays');
});

test('the preview indents without rounding and "Kopiuj" copies the stored text', async () => {
  const copied = [];
  Object.defineProperty(globalThis.navigator, 'clipboard', { configurable: true, value: { writeText: async (t) => { copied.push(t); } } });
  const m = mount({ answer: (request) => ({ rows: [row(request.includeContent ? { content: STORED } : {})], fromMs: 0, toMs: 1, backend: 'postgres' }) });
  m.view.draw(m.host);
  await settle();
  const table = m.q('table');
  const button = table.rowActions(table.rows[0], 0);
  document.body.appendChild(button);
  assert.ok(button.querySelector('button').getAttribute('aria-label'), 'the button names its row');
  button.click();
  await settle();
  const win = [...document.querySelectorAll('tf-window')].at(-1);
  assert.match(win.querySelector('[data-role="text"]').textContent, /"counter": 9007199254740993/);
  win.querySelector('[data-role="copy"]').click();
  await settle();
  assert.deepEqual(copied, [STORED]);
  win.remove();
  button.remove();
});

test('a row and its window say who sent the message in words, and its ids stand whole in the closed fold only', async () => {
  const ids = {
    keyHash: '9f'.repeat(32), correlationId: 'e4f299ab-5b1a-4c3e-9a40-2f6d8e1b8274',
    producer: '0193c7e2-5b1a-7c3e-9a40-2f6d8e1b7a55', loggedBy: 'a1b2c3d4'.repeat(8),
  };
  const headers = JSON.stringify({ 'tf.origin': 'ui', 'tf.actor_kind': 'user', 'tf.actor': ids.producer });
  const m = mount({ answer: () => ({ rows: [row({ ...ids, nodeLabel: '', headers })], fromMs: 0, toMs: 1, backend: 'postgres' }) });
  m.view.draw(m.host);
  await settle();
  const noIds = (text, where) => { for (const id of Object.values(ids)) assert.ok(!text.includes(id.slice(0, 8)), `${where}: ${id}`); };
  const { _key, ...cells } = m.q('table').rows[0];
  noIds(JSON.stringify(cells), 'list');
  assert.match(cells.producer, />Panel<.*>użytkownik</);
  assert.match(cells.node, />node bez nazwy</);

  const button = m.q('table').rowActions(m.q('table').rows[0], 0);
  button.click();
  await settle();
  const win = [...document.querySelectorAll('tf-window')].at(-1);
  noIds(win.querySelector('.tb-stat-rows').outerHTML, 'window');
  const fold = win.querySelector('[data-role="technical"]');
  assert.equal(fold.hasAttribute('open'), false);
  for (const id of Object.values(ids)) assert.ok(fold.textContent.includes(id), id);
  win.querySelector('[data-act="trace"]').click();
  await settle();
  assert.equal(m.queries().at(-1).correlationId, ids.correlationId, 'the trail is still asked for by the whole id');
});

test('leaving the tab drops a load on the way, and coming back reads it', async () => {
  let release = null;
  const m = mount({ sources: () => new Promise((resolve) => { release = () => resolve({ sources: SOURCES }); }) });
  m.view.draw(m.host);
  await settle();
  m.view.deactivate();
  release();
  await settle();
  assert.equal(m.queries().length, 0, 'no audited read for a tab nobody looks at');
  m.view.draw(m.host);
  await settle();
  release();
  await settle();
  assert.equal(m.queries().length, 1);
});

// Every `reason` the server gives a missing node of a journal page (`dispatch/bus_log.rs`, `missing_reason` and `peers`).
const REASONS = ['unsupported', 'unreachable', 'no_answer', 'refused', 'query_failed', 'key_unavailable', 'membership_unknown', 'rights_mismatch'];

test('every reason a node can be missing for is worded in every language', () => {
  for (const lang of ['pl', 'en', 'de', 'fr', 'es']) {
    const texts = JSON.parse(readFileSync(new URL(`../../../i18n/${lang}.json`, import.meta.url), 'utf8')).tentabus.journal.missing;
    assert.deepEqual(REASONS.filter((r) => !texts[r]), [], lang);
  }
});

test('only a node that may come back by itself promises its rows', async () => {
  const promise = /wrócą/;
  for (const [reason, promised] of [['unreachable', true], ['rights_mismatch', false]]) {
    const m = mount({ answer: () => ({ rows: [row()], fromMs: 0, toMs: 1, backend: 'sqlite', nodesAnswered: ['n1'], nodesMissing: [{ nodeId: 'n2', nodeLabel: 'lab-2', reason }] }) });
    m.view.draw(m.host);
    await settle();
    const message = m.q('missing').querySelector('tf-alert').getAttribute('message');
    assert.match(message, /lab-2/);
    assert.equal(promise.test(message), promised, reason);
  }
});

/** The journal card of a topic as the topic page paints it; `open()` is what its button sends to the tab. */
function topicCard(routes = {}) {
  const host = document.createElement('div');
  document.body.appendChild(host);
  const details = new Map(SOURCES.map((s) => [s.bridgeId, { updatedAtMs: 1, config: { routes: routes[s.bridgeId] || [] } }]));
  paintJournalSection(host, {
    topic: { name: 'wyniki', retentionMs: 86_400_000 },
    journalData: { sources: SOURCES.map((s) => ({ ...s, contentRule: 'ok' })), details, rows: [], keySinceMs: null },
    notice: null,
    nowMs: 0,
  }, { save: async () => null });
  const q = (role) => host.querySelector(`[data-role="${role}"]`);
  return {
    open: () => ({ topic: 'wyniki', bridgeId: q('open').dataset.bridge }),
    pickBridge: (bridgeId) => q('bridge').dispatchEvent(new window.CustomEvent('change', { detail: { value: bridgeId }, bubbles: true })),
  };
}

/** What the shell does with the card's button: the tab is drawn, then told what to show. */
async function openFromCard(m, target) {
  m.view.draw(m.host);
  m.view.show(target);
  await settle();
}

test('a topic card without a stored route asks which journal to read instead of reading the first one', async () => {
  const m = mount();
  await openFromCard(m, topicCard().open());
  assert.equal(m.queries().length, 0);
  assert.equal(m.q('bridge').value, '');
  assert.equal(m.q('empty').querySelector('tf-empty-state').getAttribute('title'), 'Wybierz dziennik');
  m.view.refresh();
  await settle();
  assert.equal(m.queries().length, 0, 'a refresh chooses nothing either');
  m.q('bridge').dispatchEvent(new window.CustomEvent('change', { detail: { value: 'b2' }, bubbles: true }));
  await settle();
  assert.deepEqual(m.queries().map((r) => r.bridgeId), ['b2']);
});

test('the journal picked on a topic card without a stored route is the one read', async () => {
  const card = topicCard();
  card.pickBridge('b2');
  const m = mount();
  await openFromCard(m, card.open());
  assert.deepEqual(m.queries().map((r) => [r.bridgeId, r.topic]), [['b2', 'wyniki']]);
});

test('the stored route of a topic names its journal, and a single journal needs no choice', async () => {
  const stored = topicCard({ b2: [{ topic: 'wyniki', routeId: 'r', externalJson: '{}' }] });
  stored.pickBridge('b1');
  assert.equal(stored.open().bridgeId, 'b2');
  const m = mount({ sources: () => ({ sources: [SOURCES[0]] }) });
  await openFromCard(m, { topic: 'wyniki', bridgeId: '' });
  assert.deepEqual(m.queries().map((r) => r.bridgeId), ['b1']);
});

test('opening the journal from a card reads the list of journals once', async () => {
  const m = mount();
  const listed = () => m.calls.filter((c) => c.kind === 'busLogSourcesRequest').length;
  await openFromCard(m, { topic: 'zlecenia', bridgeId: 'b2' });
  assert.equal(listed(), 1);
  assert.deepEqual(m.queries().map((r) => [r.bridgeId, r.topic]), [['b2', 'zlecenia']]);
  await openFromCard(m, { topic: 'wyniki', bridgeId: 'b1' });
  assert.equal(listed(), 2);
  assert.equal(m.queries().at(-1).bridgeId, 'b1');
});

test('a list of journals that cannot be read reads no journal, hides the rows and the form of the last one and keeps the choice', async () => {
  let offline = false;
  const m = mount({
    sources: () => {
      if (offline) throw new Error('offline');
      return { sources: SOURCES, readableTopics: ['wyniki', 'zlecenia'] };
    },
  });
  m.view.show({ topic: 'wyniki', bridgeId: 'b1' });
  m.view.draw(m.host);
  await settle();
  const target = (r) => `${r.bridgeId}/${r.topic}`;
  assert.deepEqual(m.queries().map(target), ['b1/wyniki']);
  assert.equal(m.q('table').hidden, false);

  offline = true;
  m.view.show({ topic: 'zlecenia', bridgeId: 'b2' });
  await settle();
  assert.deepEqual(m.queries().map(target), ['b1/wyniki'], 'nothing is read until the list is');
  assert.equal(m.q('table').hidden, true, 'the rows of b1/wyniki are not shown for b2/zlecenia');
  assert.equal(m.q('body').hidden, true, 'nor its form');
  assert.match(m.q('state').innerHTML, /offline/);
  assert.ok(m.q('state').querySelector('[data-role="retry"]'));
  m.view.refresh();
  await settle();
  assert.deepEqual(m.queries().map(target), ['b1/wyniki'], 'still nothing while the list fails');
  // What the form of b1/wyniki still reacts to reads nothing either.
  m.q('search').click();
  m.q('key').dispatchEvent(new window.KeyboardEvent('keydown', { key: 'Enter', bubbles: true }));
  m.q('payloadState').dispatchEvent(new window.CustomEvent('change', { detail: { value: 'masked' }, bubbles: true }));
  m.q('topic').dispatchEvent(new window.CustomEvent('change', { detail: { value: 'wyniki' }, bubbles: true }));
  await settle();
  assert.deepEqual(m.queries().map(target), ['b1/wyniki'], 'neither Szukaj, Enter nor a filter reads the last journal');
  assert.match(m.q('state').innerHTML, /offline/, 'the error stays until the list is read');

  offline = false;
  m.view.refresh();
  await settle();
  assert.deepEqual(m.queries().map(target), ['b1/wyniki', 'b2/zlecenia']);
  assert.equal(m.q('bridge').value, 'b2');
  assert.equal(m.q('topic').value, 'zlecenia');
});

// The maintenance of a journal (`bus/bridge/journal/{postgres,sqlite}.rs`) runs when the
// bridge starts, which a saved change of its settings does, and then every hour.
const MAINTENANCE_EVERY = /pub const MAINTENANCE_EVERY: Duration = Duration::from_secs\(3600\);/;

test('the retention of a journal promises the run that actually drops the old days', () => {
  for (const backend of ['postgres', 'sqlite']) {
    const source = readFileSync(new URL(`../../../../src/bus/bridge/journal/${backend}.rs`, import.meta.url), 'utf8');
    assert.match(source, MAINTENANCE_EVERY, backend);
  }
  const hour = { pl: /godzin/, en: /hour/, de: /stündlich/, fr: /heures/, es: /hora/ };
  const daily = /dob|daily|once a day|täglich|Tageslauf|al día|diaria|quotidien|par jour/;
  for (const [lang, hourly] of Object.entries(hour)) {
    const texts = JSON.parse(readFileSync(new URL(`../../../i18n/${lang}.json`, import.meta.url), 'utf8')).tentabus_bridges.journal;
    assert.match(texts.retention_hint, hourly, `${lang} retention_hint`);
    for (const key of ['retention_hint', 'impact_shorter']) assert.doesNotMatch(texts[key], daily, `${lang} ${key}`);
  }
});
