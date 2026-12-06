// =============================================================================
// File: modules/tentabus/unprocessed.test.js
// Description: Nieprzetworzone wiadomości (U4): a DLQ record read as the
// screen says it (where it sits, its consumer, reason, attempts, a message
// rejected at write); the list of several topics merged newest first without
// placing a record above one not loaded yet; the most common reason; what
// "Ponów wszystkie" would republish; the instance tab (tiles with the count,
// reason and last arrival, "Ponów wszystkie" only for the topic's
// administrator, the merged list and "Wczytaj więcej") and a topic's section
// (row buttons by rights, none of "Ponów" for a message rejected at write,
// who can for a reader, the empty state); the windows say what the server
// does and keep a refusal in the window.
// =============================================================================

import { window } from './_test-setup.js';
import { test } from 'node:test';
import assert from 'node:assert/strict';

if (typeof globalThis.Document === 'undefined' && window.Document) globalThis.Document = window.Document;

const {
  unprocessedRecord, mergeNewest, commonReason, retryAllPlan, attemptsText, sourceText, whoCanRetry, receiversText,
  unprocessedTopics, drawUnprocessed, sectionRow, instanceRow, paintUnprocessedSection, LIST_STEP, retryAllDoneNotice, plainCheckError, shortPath, reasonLabel, REASONS,
} = await import('./unprocessed.js');
const { openUnprocessedView, openRetryOne, openDiscardOne, openRetryAll, retryImpact, retryAllImpact } = await import('./unprocessed-windows.js');

const norm = (s) => String(s).replace(/[  ]/g, ' ').replace(/\s+/g, ' ').trim();
const tick = () => new Promise((r) => setTimeout(r, 20));
const MIN = 60_000;
const NOW = new Date(2026, 8, 23, 15, 0, 0).getTime();
const enc = (s) => Array.from(new TextEncoder().encode(String(s)));
const headers = (o) => Object.entries(o).map(([key, value]) => ({ key, value: enc(value) }));

function consumerFailure({ offset, atMs, group = 'aplikacja-lekarza', reason = 'consumer_error', source = [2, 72373099], payload = 'MSH|x' }) {
  return {
    partition: 0,
    offset,
    timestampMs: atMs - 2 * MIN,
    headers: headers({
      'dlq.source_topic': 'wyniki-badan',
      'dlq.source_partition': source[0],
      'dlq.source_offset': source[1],
      'dlq.group_id': group,
      'dlq.attempts': 5,
      'dlq.first_failed_at_ms': atMs - MIN,
      'dlq.last_failed_at_ms': atMs,
      'dlq.reason': reason,
      'dlq.error_message': 'brak odpowiedzi w ciągu 30 s',
    }),
    payloadPreview: enc(payload),
    isBlobRef: false,
    truncated: false,
  };
}

function writeRejection({ offset, atMs }) {
  return {
    partition: 1,
    offset,
    timestampMs: atMs,
    headers: headers({ 'dlq.source_topic': 'wizyty', 'dlq.reason': 'schema_violation', 'dlq.error_message': '/pacjent: required', 'dlq.rejected_at_ms': atMs }),
    payloadPreview: enc('{"termin":"x"}'),
    isBlobRef: false,
    truncated: false,
  };
}

test('a consumer failure reads as where it sits, who gave up, why and after how many attempts', () => {
  const rec = unprocessedRecord('wyniki-badan', consumerFailure({ offset: 7, atMs: NOW - 5 * MIN }));
  assert.equal(rec.key, 'wyniki-badan\u00000:7');
  assert.equal(rec.group, 'aplikacja-lekarza');
  assert.equal(rec.reason, 'consumer_error');
  assert.equal(rec.atWrite, false);
  assert.equal(rec.arrivalMs, NOW - 5 * MIN, 'arrival is the last failure, as the server orders it');
  assert.equal(norm(sourceText(rec)), 'partycja 2 · numer 72 373 099');
  assert.equal(norm(attemptsText(rec, 5)), '5 z 5');
});

test('a message rejected at write has no consumer and never reached the topic', () => {
  const rec = unprocessedRecord('wizyty', writeRejection({ offset: 3, atMs: NOW - MIN }));
  assert.equal(rec.atWrite, true);
  assert.equal(rec.group, null);
  assert.equal(rec.reason, 'schema_violation');
  assert.equal(rec.arrivalMs, NOW - MIN);
  assert.equal(sourceText(rec), 'odrzucona przy zapisie');
  assert.equal(attemptsText(rec, 5), '-');
});

test('an unknown reason is said as such, never as the raw code', () => {
  const r = consumerFailure({ offset: 1, atMs: NOW, reason: 'something_new' });
  assert.equal(unprocessedRecord('t', r).reason, 'unknown');
});

test('several topics merge newest first; nothing is placed below a record a topic has not loaded yet', () => {
  const a = [NOW - 1 * MIN, NOW - 10 * MIN, NOW - 30 * MIN].map((atMs, i) => unprocessedRecord('a', consumerFailure({ offset: 10 - i, atMs })));
  const b = [NOW - 5 * MIN, NOW - 20 * MIN].map((atMs, i) => unprocessedRecord('b', consumerFailure({ offset: 5 - i, atMs })));
  const all = mergeNewest([{ topic: 'a', records: a, hasMore: false }, { topic: 'b', records: b, hasMore: false }]);
  assert.deepEqual(all.rows.map((r) => `${r.topic}${r.dlqOffset}`), ['a10', 'b5', 'a9', 'b4', 'a8']);
  assert.equal(all.pending, null);
  const held = mergeNewest([{ topic: 'a', records: a, hasMore: false }, { topic: 'b', records: b, hasMore: true }]);
  assert.deepEqual(held.rows.map((r) => `${r.topic}${r.dlqOffset}`), ['a10', 'b5', 'a9', 'b4'], 'a8 is older than b\'s next page could be');
  assert.equal(held.pending, 'b');
});

test('the most common reason, a tie going to the newer', () => {
  const recs = ['consumer_timeout', 'consumer_error', 'consumer_error', 'consumer_timeout'].map((reason, i) => unprocessedRecord('t', consumerFailure({ offset: i, atMs: NOW - i * MIN, reason })));
  assert.equal(commonReason(recs), 'consumer_timeout');
  assert.equal(commonReason([]), null);
});

test('"Ponów wszystkie" leaves messages rejected at write and never counts past what one call does', () => {
  const recs = [
    unprocessedRecord('wizyty', writeRejection({ offset: 5, atMs: NOW })),
    ...[1, 2, 3].map((o) => unprocessedRecord('wizyty', consumerFailure({ offset: o, atMs: NOW - o * MIN }))),
  ];
  assert.deepEqual(retryAllPlan({ total: 4, records: recs, hasMore: false }), { retryable: 3, atWrite: 1, batch: 3, rest: 0, exact: true });
  assert.deepEqual(retryAllPlan({ total: 900, records: recs, hasMore: true }), { retryable: 899, atWrite: 1, batch: 500, rest: 399, exact: false });
});

test('who may retry, and who a republished message reaches', () => {
  assert.equal(whoCanRetry(['Anna Kowalska']), 'Ponawiać i odrzucać wiadomości może administrator topiku (Anna Kowalska).');
  assert.equal(whoCanRetry([]), 'Ponawiać i odrzucać wiadomości może administrator instancji.');
  assert.equal(receiversText(['aplikacja-lekarza']), 'Dostanie ją odbiorca aplikacja-lekarza.');
  assert.match(receiversText(['aplikacja-lekarza', 'raporty-laboratorium']), /wszyscy odbiorcy tego topiku \(aplikacja-lekarza i raporty-laboratorium\) - także ci, którzy już ją przetworzyli/);
  assert.equal(receiversText([]), 'Teraz tego topiku nie czyta żaden odbiorca.');
});

test('only the reader\'s topics with unprocessed messages get a tile, most first', () => {
  const stats = { topics: [
    { topic: 'wizyty', dlqDepth: 6, dlqLastAtMs: NOW },
    { topic: 'wyniki-badan', dlqDepth: 14, dlqLastAtMs: NOW - MIN },
    { topic: 'faktury', dlqDepth: 0 },
    { topic: '__dlq.wizyty', dlqDepth: 0 },
  ] };
  assert.deepEqual(unprocessedTopics(stats).map((t) => t.topic), ['wyniki-badan', 'wizyty']);
});

// ---------------------------------------------------------------------------
// The instance tab
// ---------------------------------------------------------------------------

function mountTab({ byTopic, access, stats, shown = LIST_STEP, notice = null }) {
  const body = document.createElement('div');
  document.body.appendChild(body);
  const moves = [];
  const view = { stats, byTopic, access, shown, notice, error: null, errorKind: null, instanceLabel: 'Produkcja', nowMs: NOW };
  const ctx = { view: () => view, go: (a) => moves.push(a) };
  drawUnprocessed(body, ctx);
  return { body, moves, view, redraw: () => drawUnprocessed(body, ctx) };
}

const tabStats = { topics: [{ topic: 'wyniki-badan', dlqDepth: 3, dlqLastAtMs: NOW - MIN }, { topic: 'wizyty', dlqDepth: 2, dlqLastAtMs: NOW - 2 * MIN }], groups: [] };
function tabData() {
  const results = [1, 3, 5].map((m, i) => unprocessedRecord('wyniki-badan', consumerFailure({ offset: 3 - i, atMs: NOW - m * MIN })));
  const visits = [unprocessedRecord('wizyty', writeRejection({ offset: 9, atMs: NOW - 2 * MIN })), unprocessedRecord('wizyty', consumerFailure({ offset: 1, atMs: NOW - 4 * MIN, group: 'rejestracja-online', reason: 'consumer_timeout' }))];
  return new Map([['wyniki-badan', { records: results, hasMore: false }], ['wizyty', { records: visits, hasMore: false }]]);
}

test('the tab: a tile per topic with its count, reason and last arrival; one list newest first', async () => {
  const access = new Map([['wyniki-badan', { canAdmin: true, adminLabels: [], maxAttempts: 5 }], ['wizyty', { canAdmin: false, adminLabels: ['Anna Kowalska'], maxAttempts: 5 }]]);
  const { body, moves } = mountTab({ byTopic: tabData(), access, stats: tabStats });
  await tick();
  const tiles = [...body.querySelectorAll('.tb-unp-tile')];
  assert.deepEqual(tiles.map((t) => t.dataset.topic), ['wyniki-badan', 'wizyty']);
  assert.equal(tiles[0].querySelector('[data-role="count"]').getAttribute('label'), '3');
  assert.match(norm(tiles[0].querySelector('[data-role="sub"]').textContent), /^najczęściej: program odbiorcy zgłosił błąd · ostatnia dziś \d\d:\d\d$/);
  const retryAll = tiles[0].querySelector('[data-role="retry-all"]');
  assert.equal(retryAll.hidden, false);
  assert.equal(norm(retryAll.textContent), 'Ponów wszystkie (3)');
  assert.equal(tiles[1].querySelector('[data-role="retry-all"]').hidden, true, 'no retry for a topic the reader does not administer');
  assert.match(norm(tiles[1].querySelector('[data-role="who"]').textContent), /administrator topiku \(Anna Kowalska\)/);

  const table = body.querySelector('[data-role="table"]');
  assert.deepEqual(table.rows.map((r) => r._topic), ['wyniki-badan', 'wizyty', 'wyniki-badan', 'wizyty', 'wyniki-badan']);
  assert.match(table.rows[1].source, /odrzucona przy zapisie/);
  assert.doesNotMatch(table.rows[1].reason, /przy zapisie/, 'the Skąd column says it, the reason does not repeat it');
  assert.equal(table.rows[1].consumer, '-');
  assert.match(norm(body.querySelector('[data-role="footer"]').textContent), /Pokazano 5 z 5/);
  assert.equal(body.querySelector('[data-role="list-count"] tf-chip').getAttribute('label'), '5', 'the list says the instance total');
  assert.equal(tiles[0].querySelector('[data-role="count"]').querySelectorAll('tf-chip').length, 0, 'a tile\'s chip carries only its topic\'s count');
  assert.equal(norm(body.querySelector('[data-role="list-hint"]').textContent), 'Kliknij wiersz, aby ponowić albo odrzucić wiadomość w jej topiku.');
  assert.equal(body.querySelector('[data-role="more"]').hidden, true);

  retryAll.click();
  tiles[1].click();
  table.dispatchEvent(new window.CustomEvent('row-click', { detail: { row: table.rows[0], index: 0 } }));
  assert.deepEqual(moves, [{ kind: 'retry-all', topic: 'wyniki-badan' }, { kind: 'topic', topic: 'wizyty' }, { kind: 'topic', topic: 'wyniki-badan' }]);
});

test('a reader who administers no topic is not told to retry', () => {
  const access = new Map([['wyniki-badan', { canAdmin: false, adminLabels: [], maxAttempts: 5 }], ['wizyty', { canAdmin: false, adminLabels: [], maxAttempts: 5 }]]);
  const { body } = mountTab({ byTopic: tabData(), access, stats: tabStats });
  assert.equal(norm(body.querySelector('[data-role="list-hint"]').textContent), 'Kliknij wiersz, aby przejść do nieprzetworzonych wiadomości jego topiku.');
});

test('the tab shows ten rows at a time and offers more while more are known', async () => {
  const many = Array.from({ length: 12 }, (_, i) => unprocessedRecord('wyniki-badan', consumerFailure({ offset: 20 - i, atMs: NOW - i * MIN })));
  const { body } = mountTab({ byTopic: new Map([['wyniki-badan', { records: many, hasMore: false }]]), access: new Map(), stats: { topics: [{ topic: 'wyniki-badan', dlqDepth: 12 }] } });
  await tick();
  assert.equal(body.querySelector('[data-role="table"]').rows.length, 10);
  assert.equal(body.querySelector('[data-role="more"]').hidden, false);
  assert.match(norm(body.querySelector('[data-role="footer"]').textContent), /Pokazano 10 z 12/);
});

test('the tab with nothing unprocessed says so', () => {
  const { body } = mountTab({ byTopic: new Map(), access: new Map(), stats: { topics: [{ topic: 'wizyty', dlqDepth: 0 }] } });
  const empty = body.querySelector('tf-empty-state');
  assert.equal(empty.getAttribute('title'), 'Wszystkie wiadomości są przetworzone');
  assert.match(empty.getAttribute('message'), /Teraz nie ma żadnej\.$/);
  assert.equal(body.querySelector('[data-role="retry-all"]'), null);
});

// ---------------------------------------------------------------------------
// A topic's section
// ---------------------------------------------------------------------------

function mountSection({ canAdmin, records, total = records.length, adminLabels = ['Anna Kowalska'], notice = null }) {
  const host = document.createElement('div');
  document.body.appendChild(host);
  const moves = [];
  const view = {
    topic: { name: 'wizyty', maxDeliveryAttempts: 5 },
    access: { canRead: true, canWrite: canAdmin, canAdmin },
    adminLabels,
    stats: { topics: [{ topic: 'wizyty', dlqDepth: total }], groups: [] },
    notice,
    nowMs: NOW,
    unprocessed: records == null ? null : { records, hasMore: false, error: null },
    shown: LIST_STEP,
  };
  const ctx = { go: (a) => moves.push(a) };
  paintUnprocessedSection(host, view, ctx);
  return { host, moves, view, table: host.querySelector('[data-role="table"]') };
}

const sectionRecords = () => [
  unprocessedRecord('wizyty', writeRejection({ offset: 9, atMs: NOW - 2 * MIN })),
  unprocessedRecord('wizyty', consumerFailure({ offset: 1, atMs: NOW - 4 * MIN, group: 'rejestracja-online' })),
];

test('the section of an administrator: every row can be shown and discarded, only a consumer failure retried', async () => {
  const { host, table, moves } = mountSection({ canAdmin: true, records: sectionRecords() });
  await tick();
  const actsOf = (i) => [...table.rowActions(table.rows[i], i).querySelectorAll('tf-button')].map((b) => b.dataset.act);
  assert.deepEqual(actsOf(0), ['view', 'discard'], 'a message rejected at write is not offered "Ponów"');
  assert.deepEqual(actsOf(1), ['view', 'retry', 'discard']);
  const retryAll = host.querySelector('[data-go="unp-retry-all"]');
  assert.equal(norm(retryAll.textContent), 'Ponów wszystkie (1)');
  assert.equal(host.querySelector('.tb-who-can'), null);
  table.rowActions(table.rows[1], 1).querySelector('[data-act="retry"]').click();
  assert.deepEqual(moves, [{ kind: 'unp-retry', key: 'wizyty\u00000:1' }]);
});

test('the section of a reader: only "Pokaż", no "Ponów wszystkie", and who can', async () => {
  const { host, table } = mountSection({ canAdmin: false, records: sectionRecords() });
  await tick();
  assert.deepEqual([...table.rowActions(table.rows[1], 1).querySelectorAll('tf-button')].map((b) => b.dataset.act), ['view']);
  assert.equal(host.querySelector('[data-go="unp-retry-all"]'), null);
  assert.match(norm(host.querySelector('.tb-who-can').textContent), /Ponawiać i odrzucać wiadomości może administrator topiku \(Anna Kowalska\)\./);
});

test('the section with nothing left says so and offers nothing', () => {
  const { host } = mountSection({ canAdmin: true, records: [], total: 0 });
  assert.equal(host.querySelector('tf-empty-state').getAttribute('message').endsWith('Teraz w tym topiku nie ma żadnej.'), true);
  assert.equal(host.querySelector('[data-go="unp-retry-all"]'), null);
  assert.equal(host.querySelector('[data-role="table"]').hidden, true);
});

// ---------------------------------------------------------------------------
// Windows
// ---------------------------------------------------------------------------

test('"Pokaż": the failure, the times and the body as the reader may see it; the buttons lead on', () => {
  const rec = unprocessedRecord('wyniki-badan', consumerFailure({ offset: 7, atMs: NOW - 5 * MIN, payload: 'MSH|^~\\&|LIS\rPID|1||80010112345||' }));
  const led = [];
  const win = openUnprocessedView({ rec, maxAttempts: 5, nowMs: NOW, onRetry: () => led.push('retry'), onDiscard: () => led.push('discard') });
  assert.equal(norm(win._titleEl.textContent), 'Nieprzetworzona wiadomość - partycja 2, numer 72 373 099');
  const text = norm(win.textContent);
  assert.match(text, /Opis błędubrak odpowiedzi w ciągu 30 s/);
  assert.match(text, /Próby5 z 5/);
  assert.match(text, /Obowiązują tu te same zasady ukrywania danych/);
  assert.match(win.querySelector('[data-role="payload"]').textContent, /PID\|1\|\|80010112345/);
  win.querySelector('[data-act="retry"]').click();
  assert.deepEqual(led, ['retry']);
});

test('"Pokaż" of a binary body says so and shows a hex view, cut at 512 bytes with a note; a text body stays text', () => {
  const rec = unprocessedRecord('wyniki-badan', consumerFailure({ offset: 7, atMs: NOW - 5 * MIN }));
  rec.payload = new Uint8Array([0x0a, 0x00, 0x01, 0x4f, 0x72, 0x64, 0x00, 0xff]);
  const win = openUnprocessedView({ rec, maxAttempts: 5, nowMs: NOW });
  assert.equal(norm(win.querySelector('[data-role="payload-binary"]').textContent), 'Treść binarna, 8 bajtów');
  assert.match(win.querySelector('[data-role="payload-wide"]').textContent, /^0000 {2}0a 00 01 4f 72 64 00 ff {2,}\|\.\.\.Ord\.\.\|$/);
  assert.equal(win.querySelector('[data-role="payload"]').querySelectorAll('pre').length, 2, 'the role sits on the wrapper that holds both widths');
  assert.equal(win.querySelector('[data-role="payload-cut"]'), null);
  win.close(true);
  rec.payload = new Uint8Array(600).fill(0xfe);
  const big = openUnprocessedView({ rec, maxAttempts: 5, nowMs: NOW });
  assert.equal(norm(big.querySelector('[data-role="payload-binary"]').textContent), 'Treść binarna, 600 bajtów');
  assert.equal(norm(big.querySelector('[data-role="payload-cut"]').textContent), 'Pokazano pierwsze 512 z 600 bajtów.');
  assert.equal(big.querySelector('[data-role="payload-wide"]').textContent.split('\n').length, 32);
  big.close(true);
  rec.payload = enc('{"ok":true}');
  const text = openUnprocessedView({ rec, maxAttempts: 5, nowMs: NOW });
  assert.equal(text.querySelector('[data-role="payload-binary"]'), null);
  assert.equal(text.querySelector('[data-role="payload"]').textContent, '{"ok":true}');
  text.close(true);
});

test('"Pokaż" of a text cut inside a character is text; of a cut binary message says "co najmniej", with the note first and a narrow view', () => {
  const rec = unprocessedRecord('wyniki-badan', consumerFailure({ offset: 7, atMs: NOW - 5 * MIN }));
  rec.truncated = true;
  rec.payload = new TextEncoder().encode(`${'a'.repeat(4095)}ąb`).subarray(0, 4096);
  const cutText = openUnprocessedView({ rec, maxAttempts: 5, nowMs: NOW });
  assert.equal(cutText.querySelector('[data-role="payload-binary"]'), null, 'a cut text stays text');
  const shown = cutText.querySelector('[data-role="payload"]').textContent;
  assert.ok(shown === `${'a'.repeat(4095)}…`, `a cut text ends with an ellipsis: ${shown.length} ${shown.slice(-3)}`);
  cutText.close(true);

  rec.payload = new Uint8Array(4096).fill(0x01);
  const bin = openUnprocessedView({ rec, maxAttempts: 5, nowMs: NOW });
  assert.equal(norm(bin.querySelector('[data-role="payload-binary"]').textContent), 'Treść binarna, co najmniej 4 096 bajtów');
  assert.equal(norm(bin.querySelector('[data-role="payload-cut"]').textContent), 'Pokazano pierwsze 512 bajtów; wiadomość jest dłuższa niż podgląd.');
  const head = bin.querySelector('[data-role="payload-binary"]');
  const note = bin.querySelector('[data-role="payload-cut"]');
  const wide = bin.querySelector('[data-role="payload"]').querySelector('[data-role="payload-wide"]');
  const narrow = bin.querySelector('[data-role="payload-narrow"]');
  assert.ok(head.nextElementSibling === note, 'the note comes right under the title, not below the frame');
  assert.ok(note.nextElementSibling === bin.querySelector('[data-role="payload"]'), 'and the frame follows it');
  assert.equal(wide.textContent.split('\n').length, 32, '16 bytes a row');
  assert.equal(narrow.textContent.split('\n').length, 64, '8 bytes a row');
  assert.ok(norm(narrow.textContent.split('\n')[0]).length < 40, 'a narrow row fits a phone');
  bin.close(true);

  rec.truncated = false;
  rec.payload = new Uint8Array(100).fill(0x01);
  const whole = openUnprocessedView({ rec, maxAttempts: 5, nowMs: NOW });
  assert.equal(norm(whole.querySelector('[data-role="payload-binary"]').textContent), 'Treść binarna, 100 bajtów');
  assert.equal(whole.querySelector('[data-role="payload-cut"]'), null);
  whole.close(true);
});

test('the list says "odrzucona przy zapisie" and no attempts for a message refused on write, in both lists', () => {
  const rec = unprocessedRecord('wizyty', writeRejection({ offset: 3, atMs: NOW - MIN }));
  assert.equal(sectionRow(rec, 5, NOW).source, 'odrzucona przy zapisie');
  assert.equal(sectionRow(rec, 5, NOW).attempts, '-');
  assert.match(instanceRow(rec, 5, NOW).source, /odrzucona przy zapisie/);
  assert.equal(instanceRow(rec, 5, NOW).attempts, '-');
  const consumer = unprocessedRecord('wyniki-badan', consumerFailure({ offset: 7, atMs: NOW - 5 * MIN }));
  assert.equal(sectionRow(consumer, 5, NOW).attempts, '5 z 5');
});

test('a refusal with a compile error behind it gets a technical fold, only when there is one', async () => {
  const rec = unprocessedRecord('wyniki-badan', consumerFailure({ offset: 7, atMs: NOW - 5 * MIN }));
  const win = openRetryOne({
    rec, topic: 'wyniki-badan', consumers: [], maxAttempts: 5, nowMs: NOW,
    retry: async () => { throw new Error('boom'); },
    describeError: () => 'Wzór nie jest czytelny.',
    describeDetail: () => "invalid schema: field 'a' of struct 'X' has no explicit id (line 1)",
    onDone: () => {},
  });
  win.querySelector('[data-act="go"]').click();
  await tick();
  const fold = win.querySelector('[data-role="error"] tf-disclosure');
  assert.equal(fold.getAttribute('label'), 'Szczegóły techniczne');
  assert.match(fold.querySelector('pre').textContent, /has no explicit id/);
  assert.doesNotMatch(norm(win.querySelector('[data-role="error"] span').textContent), /explicit id/);
  win.close(true);
  const plain = openRetryOne({
    rec, topic: 'wyniki-badan', consumers: [], maxAttempts: 5, nowMs: NOW,
    retry: async () => { throw new Error('boom'); }, describeError: () => 'Błąd.', onDone: () => {},
  });
  plain.querySelector('[data-act="go"]').click();
  await tick();
  assert.equal(plain.querySelector('[data-role="error"] tf-disclosure'), null);
  plain.close(true);
});

test('a JSON Schema violation is told in Polish, with a readable path', () => {
  for (const [server, expected] of [
    ["<root>: missing required property 'pacjent'", 'Brakuje wymaganego pola „pacjent”.'],
    ["/pacjent/pesel: expected string", 'pacjent › pesel: wartość ma zły typ - powinna być: tekst.'],
    ['/wiek: expected integer or null', 'wiek: wartość ma zły typ - powinna być: liczba całkowita / null.'],
    ['/wiek: below minimum 0', 'wiek: liczba jest mniejsza niż dozwolone minimum (0).'],
    ["/badania/[]: additional property is not allowed", 'badania › każdy element: pole spoza wzoru nie jest dozwolone.'],
    ["/a: property 'x' requires property 'y' to also be present", 'a: pole „x” wymaga też pola „y”.'],
    ["/a: value does not match any branch of 'oneOf'", 'a: wartość nie pasuje do żadnego z wariantów.'],
    ['/a: shorter than minLength 3', 'a: tekst jest krótszy niż wymagane minimum (3).'],
    ['<root>: payload is not valid JSON', 'Treść nie jest poprawnym JSON.'],
    ['/a: validation step budget exhausted (limit 100000 steps)', 'a: dokument jest zbyt duży, żeby sprawdzić go wzorem w rozsądnym czasie.'],
  ]) assert.equal(plainCheckError(server), expected, server);
});

test('"Pokaż" of a message refused on write has one state row, no partition, number or attempts', () => {
  const rec = unprocessedRecord('wizyty', writeRejection({ offset: 3, atMs: NOW - MIN }));
  const win = openUnprocessedView({ rec, maxAttempts: 5, nowMs: NOW });
  const text = norm(win.textContent);
  assert.match(text, /StanWiadomość odrzucona przy zapisie - nie trafiła do topiku/);
  assert.doesNotMatch(text, /Partycja i numer/);
  assert.doesNotMatch(text, /Próby/);
  assert.doesNotMatch(text, /nie trafiła do topiku.*nie trafiła do topiku/);
  win.close(true);
});

test('"Pokaż" says the error text is hidden when the topic\'s data-hiding rules blank it for the reader', () => {
  const r = consumerFailure({ offset: 7, atMs: NOW - 5 * MIN });
  r.headers = r.headers
    .map((h) => (h.key === 'dlq.error_message' ? { key: h.key, value: [] } : h))
    .concat(headers({ 'dlq.error_message_hidden': '1' }));
  const rec = unprocessedRecord('wyniki-badan', r);
  assert.equal(rec.errorHidden, true);
  const win = openUnprocessedView({ rec, maxAttempts: 5, nowMs: NOW });
  assert.match(norm(win.textContent), /Opis błęduukryty przez zasady ukrywania danych tego topiku/);
  win.close(true);
});

test('"Pokaż" of a reader has no buttons that change anything', () => {
  const rec = unprocessedRecord('wizyty', writeRejection({ offset: 3, atMs: NOW - MIN }));
  const win = openUnprocessedView({ rec, maxAttempts: 5, nowMs: NOW });
  assert.equal(win.querySelector('[data-act="retry"]'), null);
  assert.equal(win.querySelector('[data-act="discard"]'), null);
  assert.match(norm(win.textContent), /Odbiorcażaden - wiadomość sprawdzono przy zapisie/);
  assert.match(norm(win.textContent), /Szczegół techniczny\/pacjent: required/, 'the validator\'s text is labelled as technical');
  win.close(true);
});

test('what "Ponów" says will happen: the end of the topic, every consumer, off the list, back after the attempts', () => {
  const lines = retryImpact({ topic: 'wyniki-badan', consumers: ['aplikacja-lekarza', 'raporty-laboratorium'], maxAttempts: 5 });
  assert.equal(lines.length, 4);
  assert.match(lines[0], /wróci do topiku wyniki-badan jako nowa, na jego koniec/);
  assert.match(lines[1], /także ci, którzy już ją przetworzyli/);
  assert.match(lines[2], /nie da się jej ponowić drugi raz/);
  assert.match(norm(lines[3]), /po 5 próbach/);
});

test('"Ponów" sends once, closes and reports; a refusal stays in the window', async () => {
  const rec = unprocessedRecord('wyniki-badan', consumerFailure({ offset: 7, atMs: NOW - 5 * MIN }));
  let calls = 0;
  const done = [];
  const win = openRetryOne({
    rec, topic: 'wyniki-badan', consumers: ['aplikacja-lekarza'], maxAttempts: 5, nowMs: NOW,
    retry: async () => { calls += 1; if (calls === 1) throw new Error('bus.dlq_record_handled'); return 1; },
    describeError: () => 'Tę wiadomość już ponowiono albo odrzucono - odśwież listę.',
    onDone: (accepted) => done.push(accepted),
  });
  assert.match(norm(win.querySelector('[data-role="impact"]').textContent), /Co się stanie po ponowieniu:/);
  win.querySelector('[data-act="go"]').click();
  await tick();
  assert.equal(win.querySelector('[data-role="error"]').hidden, false);
  assert.match(win.querySelector('[data-role="error"]').textContent, /już ponowiono/);
  assert.deepEqual(done, []);
  win.querySelector('[data-act="go"]').click();
  await tick();
  assert.deepEqual(done, [1]);
  assert.equal(calls, 2);
});

test('"Odrzuć" says it cannot be undone and that its consumer will not get it', () => {
  const rec = unprocessedRecord('wyniki-badan', consumerFailure({ offset: 7, atMs: NOW }));
  const win = openDiscardOne({ rec, topic: 'wyniki-badan', discard: async () => {}, describeError: String });
  const text = norm(win.textContent);
  assert.match(text, /nie da się przywrócić ani ponowić - odbiorca aplikacja-lekarza jej już nie dostanie/);
  assert.match(text, /liczba zmaleje o 1/);
  assert.equal(win.querySelector('[data-act="go"]').getAttribute('variant'), 'danger');
  win.close(true);
});

test('"Ponów wszystkie" counts what goes back, what stays and the limit of one call', () => {
  const plan = { retryable: 5, atWrite: 1, batch: 5, rest: 0, exact: true };
  const win = openRetryAll({ topic: 'wizyty', plan, consumers: ['rejestracja-online'], maxAttempts: 5, retryAll: async () => ({ retried: 5, failed: 0 }), describeError: String });
  const text = norm(win.textContent);
  assert.match(text, /Nieprzetworzone wiadomości z topiku wizyty, których odbiorca nie przetworzył \(5\)/);
  assert.match(text, /Zostanie 1 wiadomość, która nie pasowała do wzoru przy zapisie - ponowienie znów by ją odrzuciło\./);
  assert.match(text, /Na liście zostanie 1 wiadomość\./);
  assert.match(text, /najwyżej 500 wiadomości/);
  assert.equal(norm(win.querySelector('[data-act="go"]').textContent), 'Ponów 5 wiadomości');
  win.close(true);
  const big = retryAllImpact({ topic: 'wyniki-badan', consumers: [], plan: { retryable: 900, atWrite: 0, batch: 500, rest: 400, exact: false }, maxAttempts: 5 });
  assert.match(norm(big.join(' ')), /Na liście zostanie 400 wiadomości\./);
});

test('"Ponów wszystkie" names the messages rejected at write it left, so they get discarded', () => {
  const notice = retryAllDoneNotice({ topic: 'wizyty', resp: { retried: 0, failed: 0, skippedRejected: 3 }, consumers: [] });
  assert.equal(notice.tone, 'warning');
  assert.equal(notice.title, 'Nic nie ponowiono');
  assert.match(norm(notice.text), /3 wiadomości odrzucone przy zapisie zostały na liście/);
  assert.match(norm(notice.text), /Odrzuć je/);
  const clean = retryAllDoneNotice({ topic: 'wizyty', resp: { retried: 2, failed: 0 }, consumers: [] });
  assert.equal(clean.tone, 'success');
  assert.doesNotMatch(norm(clean.text), /odrzucon/);
});

test('the HL7 profile check is told in plain words, anything else as the server wrote it', () => {
  assert.equal(plainCheckError('PID-3 is required but empty or missing (segment occurrence 1)'), 'Pole PID-3 jest wymagane, a w 1. segmencie PID jest puste lub go nie ma.');
  assert.equal(plainCheckError('OBX-5 is required but empty or missing (segment occurrence 12)'), 'Pole OBX-5 jest wymagane, a w 12. segmencie OBX jest puste lub go nie ma.');
  assert.equal(plainCheckError("required segment 'PV1' is missing"), 'Brakuje wymaganego segmentu PV1.');
  assert.equal(plainCheckError('/pacjent: required'), '');
  assert.equal(plainCheckError('hl7: message does not start with an MSH segment'), 'Wiadomość nie zaczyna się od segmentu MSH, więc to nie jest wiadomość HL7 v2.');
  assert.equal(plainCheckError('something else entirely'), '');
  const rec = unprocessedRecord('wyniki-badan', {
    ...writeRejection({ offset: 4, atMs: NOW - MIN }),
    headers: headers({ 'dlq.source_topic': 'wyniki-badan', 'dlq.reason': 'schema_violation', 'dlq.error_message': 'PID-3 is required but empty or missing (segment occurrence 1)', 'dlq.rejected_at_ms': NOW - MIN }),
  });
  const win = openUnprocessedView({ rec, maxAttempts: 5, nowMs: NOW });
  assert.match(norm(win.textContent), /Szczegół techniczny\s*Pole PID-3 jest wymagane, a w 1\. segmencie PID jest puste lub go nie ma\./);
  win.close(true);
});

test('a message the check gave up on has its own reason, not "does not match the pattern"', () => {
  assert.ok(REASONS.includes('schema_check_too_complex'));
  const rec = unprocessedRecord('faktury', {
    ...writeRejection({ offset: 5, atMs: NOW - MIN }),
    headers: headers({ 'dlq.source_topic': 'faktury', 'dlq.reason': 'schema_check_too_complex', 'dlq.error_message': '/faktura: document exceeds the validation work budget', 'dlq.rejected_at_ms': NOW - MIN }),
  });
  assert.equal(rec.reason, 'schema_check_too_complex');
  assert.equal(reasonLabel(rec.reason), 'Wiadomości nie udało się sprawdzić wzorem - jest zbyt złożona');
  assert.notEqual(reasonLabel(rec.reason), reasonLabel('schema_violation'));
});

// The exact messages of the Rust checkers (payload_format/hl7v2.rs, hl7v2_profile.rs, xsd.rs);
// `schema_error_phrases_are_stable` pins the same strings there.
test('every HL7 and XSD sentence a message can be refused with is told in Polish', () => {
  const hl7 = [
    ['hl7: message does not start with an MSH segment', 'Wiadomość nie zaczyna się od segmentu MSH, więc to nie jest wiadomość HL7 v2.'],
    ['hl7: MSH segment has no field separator', 'Segment MSH nie zawiera znaku podziału pól.'],
    ['hl7: segment id is not valid', 'Nazwa jednego z segmentów jest niepoprawna - powinna mieć trzy znaki: litery lub cyfry.'],
    ['hl7: a segment is missing the field separator after its id', 'W jednym z segmentów po nazwie brakuje znaku podziału pól.'],
    ['hl7: empty message', 'Wiadomość jest pusta.'],
    ['hl7: not valid utf-8: invalid utf-8 sequence of 1 bytes from index 3', 'Wiadomość nie jest poprawnym tekstem UTF-8.'],
  ];
  for (const [server, expected] of hl7) assert.equal(plainCheckError(server), expected, server);
  const xsd = [
    ['/drzewo/dziecko: element is not allowed here', 'drzewo › dziecko: ten element nie może tu wystąpić.'],
    ['/faktura/numer: element occurs more than once', 'faktura › numer: ten element występuje częściej, niż wolno.'],
    ['/faktura: required child elements are missing', 'faktura: brakuje wymaganych elementów w środku.'],
    ["/faktura: required child element 'termin' is missing", 'faktura: brakuje wymaganego elementu „termin”.'],
    ['/faktura: character data is not allowed in element-only content', 'faktura: ten element zawiera tylko inne elementy, więc nie może mieć tekstu.'],
    ['<root>: root element \'x\' is not declared', 'Element główny „x” nie jest opisany we wzorze.'],
    ['<root>: more than one root element', 'Dokument ma więcej niż jeden element główny.'],
    ['<root>: DOCTYPE declarations are not allowed', 'Deklaracje DOCTYPE są niedozwolone.'],
    ['<root>: document has no root element', 'Dokument nie ma elementu głównego.'],
    ['<root>: unmatched end tag', 'Znacznik zamykający nie ma pary.'],
    ['/faktura: document ends inside an open element', 'faktura: dokument kończy się wewnątrz otwartego elementu.'],
    ['/faktura: not well-formed XML', 'faktura: dokument nie jest poprawnym XML-em.'],
    ['/faktura: entity references other than the five predefined ones are not supported', 'faktura: odwołania do encji innych niż pięć wbudowanych nie są obsługiwane.'],
    ['/faktura/kwota: value is not a valid xs:decimal', 'faktura › kwota: wartość nie jest poprawną wartością typu xs:decimal.'],
    ['/faktura/numer: value is shorter than minLength', 'faktura › numer: wartość jest krótsza niż minLength.'],
    ['/faktura/numer: value is longer than maxLength', 'faktura › numer: wartość jest dłuższa niż maxLength.'],
    ['/faktura/numer: value does not match the pattern', 'faktura › numer: wartość nie pasuje do wzorca pattern.'],
    ['/faktura/typ: value is not one of the enumerated values', 'faktura › typ: wartość nie jest jedną z dozwolonych wartości.'],
    ["/faktura: attribute 'id' is not declared", 'faktura: atrybut „id” nie jest opisany we wzorze.'],
    ["/faktura: required attribute 'id' is missing", 'faktura: brakuje wymaganego atrybutu „id”.'],
    ["/faktura: attribute 'xsi:type' is not supported (xsi:type and xsi:nil are not honoured)", 'faktura: atrybut „xsi:type” nie jest obsługiwany (xsi:type i xsi:nil nie są uwzględniane).'],
    ["/faktura: attribute 'id' is longer than maxLength", 'faktura: wartość atrybutu „id” jest dłuższa niż maxLength.'],
    ['/faktura: document is nested too deeply (more than 128 levels)', 'Dokument jest zagnieżdżony za głęboko (limit: 128 poziomów).'],
    ['/faktura: document exceeds the validation work budget', 'faktura: dokument jest zbyt duży, żeby sprawdzić go wzorem w rozsądnym czasie.'],
  ];
  for (const [server, expected] of xsd) assert.equal(plainCheckError(server), expected, server);
  // The exact messages of the Avro checker (avro.rs `Walker`).
  const avro = [
    ['/customer: payload ends before the value is complete', 'customer: wiadomość kończy się przed końcem wartości.'],
    ['<root>: bytes remain after the value', 'Po wartości zostały dodatkowe bajty (to nie jest pojedyncza wiadomość Avro bez nagłówka).'],
    ['/id: integer encoding is longer than 10 bytes or overflows 64 bits', 'id: liczba jest zapisana niepoprawnie (za długo).'],
    ['/id: int encoding is longer than 5 bytes', 'id: liczba jest zapisana niepoprawnie (za długo).'],
    ['/lines/[]/qty: value does not fit the int type', 'lines › każdy element › qty: liczba nie mieści się w typie int.'],
    ['/paid: boolean is neither 0 nor 1', 'paid: wartość logiczna musi być równa 0 albo 1.'],
    ['/customer: length is negative', 'customer: długość jest ujemna.'],
    ['/customer: declared length exceeds the remaining payload', 'customer: zapisana długość jest większa niż reszta wiadomości.'],
    ['/customer: string is not valid UTF-8', 'customer: tekst nie jest poprawnym UTF-8.'],
    ['/status: enum index is out of range', 'status: numer wartości wyliczenia jest poza listą.'],
    ['/note: union branch index is out of range', 'note: numer wariantu unii jest poza listą.'],
    ['/lines/[]: block declares more items than the remaining payload can hold', 'lines › każdy element: tablica lub mapa deklaruje więcej elementów, niż mieści reszta wiadomości.'],
    ['/lines/[]: block byte size does not match its items', 'lines › każdy element: rozmiar bloku tablicy lub mapy nie zgadza się z jego elementami.'],
    ['/next/next: value is nested too deeply to check', 'next › next: wiadomość jest zagnieżdżona za głęboko, żeby ją sprawdzić.'],
    ['/a/[]: document exceeds the validation work budget', 'a › każdy element: dokument jest zbyt duży, żeby sprawdzić go wzorem w rozsądnym czasie.'],
  ];
  for (const [server, expected] of avro) assert.equal(plainCheckError(server), expected, server);
  // The Protobuf checker's own sentences (protobuf.rs `Walker`); framing errors share the Avro ones.
  const protobuf = [
    ['<root>: field number is out of range', 'Numer pola jest poza dozwolonym zakresem.'],
    ['<root>: field number is in the range reserved for the protobuf implementation', 'Numer pola leży w zakresie 19000–19999, zarezerwowanym dla biblioteki Protobuf.'],
    ['/id: wire type does not match the type declared for the field', 'id: sposób zapisu pola nie zgadza się z typem pola we wzorze.'],
    ['<root>: group wire types are not supported', 'Wiadomość używa starych grup Protobuf, których rejestr nie obsługuje.'],
    ['<root>: wire type is not valid', 'Pole ma niepoprawny sposób zapisu.'],
    ['/hashes: packed field does not hold a whole number of elements', 'hashes: lista zapisana w jednym kawałku nie składa się z całej liczby elementów.'],
    ['/lines/qty: value does not fit the declared type', 'lines › qty: liczba nie mieści się w typie pola.'],
    ['/kind: enum value is not declared in the closed enum', 'kind: ta wartość nie należy do typu wyliczeniowego (proto2 przyjmuje tylko zadeklarowane wartości).'],
    ['/id: required field is missing', 'id: brakuje pola wymaganego (required).'],
    ['/customer: declared length exceeds the remaining payload', 'customer: zapisana długość jest większa niż reszta wiadomości.'],
    ['/customer: string is not valid UTF-8', 'customer: tekst nie jest poprawnym UTF-8.'],
    ['/xs: document exceeds the validation work budget', 'xs: dokument jest zbyt duży, żeby sprawdzić go wzorem w rozsądnym czasie.'],
  ];
  for (const [server, expected] of protobuf) assert.equal(plainCheckError(server), expected, server);
  // The Thrift checker's own sentences (thrift/walker.rs); the framing ones share the Avro and Protobuf ones.
  const thrift = [
    ['/b: boolean is not a valid value', 'b: wartość logiczna ma niepoprawną wartość.'],
    ['/xs: length or size is negative', 'xs: długość jest ujemna.'],
    ['/xs: declared size exceeds the remaining payload', 'xs: tablica, zbiór lub mapa deklaruje więcej elementów, niż mieści reszta wiadomości.'],
    ['<root>: field id is out of range', 'Numer pola jest poza dozwolonym zakresem.'],
    ['/lines: element wire type does not match the type declared for the field', 'lines: sposób zapisu elementów listy, zbioru lub mapy nie zgadza się z ich typem we wzorze.'],
    ['/status: enum value is not declared in the enum', 'status: ta wartość nie należy do typu wyliczeniowego.'],
    ['/payment/voucher: more than one member of the union is set', 'payment › voucher: ustawiono więcej niż jednego członka unii.'],
    ['/n: integer encoding is longer than allowed or overflows its type', 'n: liczba jest zapisana niepoprawnie (za długo).'],
    ['/id: required field is missing', 'id: brakuje pola wymaganego (required).'],
      ['<root>: type code is not a Thrift type', 'Wiadomość nie jest zapisem Thrift.'],
    ['/xs: type code is not a Thrift type', 'xs: pole ma kod typu, którego Thrift nie zna.'],
    ['/a/b: type code is not a Thrift type', 'a › b: pole ma kod typu, którego Thrift nie zna.'],
  ];
  for (const [server, expected] of thrift) assert.equal(plainCheckError(server), expected, server);
  assert.equal(plainCheckError('/pacjent: a sentence nobody mapped'), '');
});

test('a very deep path is shown as its first and last elements, the full text stays in the title', () => {
  assert.equal(shortPath('/a/b/c/d/e'), '/a/b/c/d/e');
  assert.equal(shortPath(`/drzewo${'/dziecko'.repeat(128)}`), '/drzewo/dziecko/…/dziecko/dziecko');
  assert.equal(shortPath('/drzewo/dziecko/…/dziecko/dziecko'), '/drzewo/dziecko/…/dziecko/dziecko', 'a path the server already shortened is kept');
  assert.ok(shortPath(`/${'n'.repeat(500)}`).length <= 121);
  const emoji = shortPath(`/${'😀'.repeat(200)}`);
  assert.equal(emoji, `/${'😀'.repeat(119)}…`, 'the cut counts code points, not UTF-16 units');
  assert.ok(!/[\ud800-\udbff](?![\udc00-\udfff])|(?<![\ud800-\udbff])[\udc00-\udfff]/.test(emoji), 'no surrogate pair is split');
  const deep = `/drzewo${'/dziecko'.repeat(128)}: element is not allowed here`;
  assert.equal(plainCheckError(deep), 'drzewo › dziecko › … › dziecko › dziecko: ten element nie może tu wystąpić.');
  const rec = unprocessedRecord('drzewa', {
    ...writeRejection({ offset: 4, atMs: NOW - MIN }),
    headers: headers({ 'dlq.source_topic': 'drzewa', 'dlq.reason': 'schema_violation', 'dlq.error_message': deep, 'dlq.rejected_at_ms': NOW - MIN }),
  });
  const win = openUnprocessedView({ rec, maxAttempts: 5, nowMs: NOW });
  const span = win.querySelector('span[title]');
  assert.equal(span.getAttribute('title'), deep);
  assert.ok(norm(span.textContent).length < 100, norm(span.textContent));
  const tooDeep = `/drzewo/dziecko/…/dziecko/dziecko: document is nested too deeply (more than 128 levels)`;
  assert.equal(plainCheckError(tooDeep), 'Dokument jest zagnieżdżony za głęboko (limit: 128 poziomów).', 'no wall of path for a document that is too deep');
});

test('on a narrow window the 8-byte view replaces the 16-byte one: both are in the markup, the stylesheet picks one', async () => {
  const { readFile } = await import('node:fs/promises');
  const css = await readFile(new URL('../../../css/tentabus.css', import.meta.url), 'utf8');
  assert.match(css, /\.tb-window \.tb-hex--narrow \{ display: none; \}/);
  assert.match(css, /@media \(max-width: 720px\) \{\s*\.tb-window \.tb-hex--wide \{ display: none; \}\s*\.tb-window \.tb-hex--narrow \{ display: block; \}/);
  const rec = unprocessedRecord('wyniki-badan', consumerFailure({ offset: 7, atMs: NOW - 5 * MIN }));
  rec.payload = new Uint8Array(40).fill(0x01);
  const win = openUnprocessedView({ rec, maxAttempts: 5, nowMs: NOW });
  assert.equal(win.querySelector('[data-role="payload-narrow"]').hasAttribute('hidden'), false);
  win.close(true);
});

test('a bridge route\'s consumer reads as the bridge and the route in both lists and in "Pokaż", the raw group stays in the title', () => {
  const group = 'k:K1.br-r1';
  const rec = unprocessedRecord('wizyty', consumerFailure({ offset: 3, atMs: NOW - MIN, group }));
  const bridges = [{ bridgeId: 'b1', name: 'Szpital <A>', keyUid: 'K1', routesKnown: true, routes: [{ routeId: 'r1', direction: 'out', topic: 'wizyty', external: { exchange: 'x' } }] }];
  for (const row of [sectionRow(rec, 5, NOW, bridges), instanceRow(rec, 5, NOW, bridges)]) {
    assert.match(row.consumer, /Mostek Szpital &lt;A&gt; · trasa wizyty →/);
    assert.match(row.consumer, /title="k:K1\.br-r1"/);
    assert.doesNotMatch(row.consumer, /<A>/);
  }
  const win = openUnprocessedView({ rec, maxAttempts: 5, nowMs: NOW, bridges });
  const cell = win.querySelector('.tb-kv-grid .v .mono[title="k:K1.br-r1"]');
  assert.match(cell.textContent, /^Mostek Szpital <A> · trasa wizyty/);
  win.close(true);
});

test('without the bridge list, or for a group that is not a bridge\'s, the consumer cell keeps the plain group', () => {
  const bridgeRec = unprocessedRecord('wizyty', consumerFailure({ offset: 3, atMs: NOW - MIN, group: 'k:K1.br-0123456789ab' }));
  const unknown = sectionRow(bridgeRec, 5, NOW, null).consumer;
  assert.match(unknown, /Odbiorca mostka \(trasa 01234567\)/, 'the list is unknown (no right): the short route id, never the raw group as the text');
  const plain = unprocessedRecord('wizyty', consumerFailure({ offset: 4, atMs: NOW - MIN }));
  assert.match(sectionRow(plain, 5, NOW, [{ bridgeId: 'b1', name: 'x', keyUid: 'K1', routes: [] }]).consumer, />aplikacja-lekarza</);
  assert.match(instanceRow(plain, 5, NOW).consumer, /title="aplikacja-lekarza"/);
});
