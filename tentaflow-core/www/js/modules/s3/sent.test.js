// ===== File: modules/s3/sent.test.js - the files sent to a bucket and whether they came as they were sent =====

import { test, after } from 'node:test';
import assert from 'node:assert/strict';
import { button, choose, click, closeScreen, createStore, opened, openScreen, page, quiet, right, role, said, toasts, top, type } from './_fake-store.js';

const { reportHead, reportLine } = await import('./sent.js');
const { csvLine } = await import('./report.js');
const { DAMAGED_FILE_KIND, showDamagedFileNotice } = await import('../system-events.js');
after(closeScreen);

const AT = new Date(2026, 11, 20, 14, 31).getTime();
const line = (id, fields) => ({ id, atMs: AT + id, key: `seria-${id}.dcm`, size: 5, outcome: 'match', algorithm: 'SHA-256', claimed: 'aa', computed: null, sourceId: null, by: 'user:u1', byName: 'TK-2', part: null, versionId: 'null', storedAs: null, ...fields });
const strict = (b) => { b.config.transfer = { checksumRequired: true, refuseSameContent: false }; };
const flip = async (name, on) => {
  role(name).toggleAttribute('checked', on);
  role(name).dispatchEvent(new CustomEvent('change', { bubbles: true, detail: { checked: on } }));
  await quiet(2);
};
const rows = () => [...role('files').shadowRoot.querySelectorAll('tbody tr')].map((r) => r.textContent.replace(/\s+/g, ' ').trim());
const chips = () => [...role('files').shadowRoot.querySelectorAll('tbody tf-chip')].map((c) => c.getAttribute('label'));

test('every file sent says how it came, and the list is searched and gone through', async () => {
  const store = createStore();
  const b = store.bucket('obrazy');
  strict(b);
  b.sent = [
    line(1), line(2, { outcome: 'mismatch', computed: 'bb', versionId: null }), line(3, { outcome: 'missing', claimed: null, algorithm: null, versionId: null }),
    line(4, { outcome: 'repeated', storedAs: 'dawna.dcm', sourceId: 'PACS-7' }),
  ];
  b.checking = [{ key: 'duzy.bam', size: 9 }];
  await openScreen({ bucket: 'obrazy', section: 'transfers' });
  assert.deepEqual(chips(), ['sprawdzany', 'już tu był', 'odrzucony', 'odrzucony', 'zgodny']);
  const all = rows();
  assert.match(all[0], /duzy\.bam.*teraz/);
  assert.match(all[1], /ten sam plik jest pod nazwą dawna\.dcm, nadawca: TK-2/);
  assert.match(all[2], /bez sumy kontrolnej/);
  assert.match(all[3], /trzeba wysłać jeszcze raz/);
  assert.equal(button('require'), null, 'nothing is asked for that is on already');
  await choose('which', 'refused');
  await quiet();
  assert.deepEqual(chips(), ['odrzucony', 'odrzucony']);
  await choose('which', '');
  role('name').dispatchEvent(new CustomEvent('search', { bubbles: true, detail: { value: 'pacs' } }));
  await quiet();
  assert.deepEqual(chips(), ['już tu był'], 'the id of the source is looked in too');

  b.sent = Array.from({ length: 60 }, (_, i) => line(i + 1));
  b.checking = [];
  await openScreen({ bucket: 'obrazy', section: 'transfers' });
  assert.equal(rows().length, 50);
  await click('more');
  assert.equal(rows().length, 60);
  assert.equal(button('more'), null);
});

test('a search that has not come to the end of a long list says so and goes on', async () => {
  const store = createStore();
  store.linesAtOnce = 40;
  const b = store.bucket('obrazy');
  strict(b);
  b.sent = Array.from({ length: 60 }, (_, i) => line(i + 1));
  await openScreen({ bucket: 'obrazy', section: 'transfers' });
  role('name').dispatchEvent(new CustomEvent('search', { bubbles: true, detail: { value: 'seria-7.dcm' } }));
  await quiet();
  assert.match(page(), /Na razie nic nie znaleziono/);
  assert.equal(button('more').textContent.trim(), 'Szukaj dalej');
  await click('more');
  assert.match(rows().join(), /seria-7\.dcm/);
  assert.equal(button('more'), null);
});

test('a bucket that takes files without a checksum says what the list leaves out, and leads to the change', async () => {
  const store = createStore();
  const b = store.bucket('obrazy');
  await openScreen({ bucket: 'obrazy', section: 'transfers' });
  assert.match(page(), /Na razie lista pokazuje tylko odrzucone pliki.*Żaden plik nie został odrzucony/);
  await click('require');
  assert.equal(role('checksumRequired').checked, true);
  assert.match(said(), /przestaną tu zapisywać/);
  await click('save');
  assert.deepEqual(b.config.transfer, { checksumRequired: true, refuseSameContent: false });
  assert.match(page(), /Nikt jeszcze nie przysłał tu pliku/);
  assert.equal(button('require'), null);
});

test('two people who change the checking at once lose nothing', async () => {
  const store = createStore();
  const b = store.bucket('obrazy');
  await openScreen({ bucket: 'obrazy', section: 'settings' });
  assert.match(page(), /Sprawdzanie plików gdy program poda sumę kontrolną/);
  await click('checks');
  await flip('refuseSameContent', true);
  strict(b);
  await click('save');
  assert.match(said(), /Ktoś zmienił w tym czasie sprawdzanie plików.*Przyjmuj tylko pliki z sumą kontrolną: włączone/);
  await click('save');
  assert.equal(top(), null);
  assert.deepEqual(b.config.transfer, { checksumRequired: true, refuseSameContent: true });
  assert.match(page(), /każdy plik musi mieć sumę kontrolną, ten sam plik tylko raz/);
});

test('older files get their checksums when somebody asks, who hears first how much there is to read', async () => {
  const store = createStore();
  const b = store.bucket('obrazy');
  await openScreen({ bucket: 'obrazy', section: 'settings' });
  assert.doesNotMatch(page(), /Sumy kontrolne starszych plików/);
  b.sums = { files: 3, bytes: 5 * 1024 ** 3, running: false };
  await openScreen({ bucket: 'obrazy', section: 'settings' });
  await click('sums');
  assert.match(said(), /przeczyta z dysku 3 pliki, razem 5 GiB/);
  assert.equal(b.sums.running, false);
  await click('start');
  assert.equal(b.sums.running, true);
  assert.match(page(), /serwer liczy, zostało 5 GiB/);
  await click('sums-stop');
  assert.equal(b.sums.running, false);
});

test('a bucket that got a damaged file says so on the list', async () => {
  const store = createStore();
  store.bucket('obrazy').sent = [line(1, { outcome: 'mismatch' })];
  store.bucket('inne');
  await openScreen({});
  const state = Object.fromEntries([...role('list').shadowRoot.querySelectorAll('tbody tr')].map((r) => [r.querySelector('a').textContent, r.querySelector('tf-chip').getAttribute('label')]));
  assert.deepEqual(state, { obrazy: 'odrzucone pliki', inne: 'działa' });
});

test('whoever runs the bucket hears of a damaged file at once, and one press leads to it', () => {
  const notice = { kind: DAMAGED_FILE_KIND, notificationId: 'n1', linkJson: JSON.stringify({ instanceId: 'i1', bucket: 'obrazy', key: 'a/b.dcm' }) };
  showDamagedFileNotice(notice);
  showDamagedFileNotice(notice);
  const shown = [...document.querySelectorAll('tf-toast')];
  assert.equal(shown.length, 1, 'a repeated notice is shown once');
  assert.equal(shown[0].getAttribute('title'), 'Odrzucony plik w buckecie obrazy');
  assert.match(shown[0].getAttribute('message') || shown[0].textContent, /a\/b\.dcm zmienił się po drodze/);
});

test('the report has every line, and no name in it runs as a formula', async () => {
  assert.equal(csvLine(['=1+1', 'a;b', 'say "x"', null, 7n]), '\'=1+1;"a;b";"say ""x""";;7');
  assert.match(reportHead(), /^Plik;Wynik;Wyjaśnienie;Czas \(UTC\)/);
  assert.equal(reportLine(line(1)), `seria-1.dcm;zgodny;;${new Date(AT + 1).toISOString()};5;TK-2;;SHA-256;aa;aa;`, 'both sums of a good file');
  assert.equal(reportLine(line(2, { outcome: 'mismatch', computed: 'bb', part: 3 })), `seria-2.dcm;odrzucony;"zmienił się po drodze, trzeba wysłać jeszcze raz";${new Date(AT + 2).toISOString()};5;TK-2;;SHA-256;aa;bb;3`);

  const store = createStore();
  const b = store.bucket('obrazy');
  strict(b);
  b.sent = Array.from({ length: 2500 }, (_, i) => line(i + 1));
  let saved = null;
  URL.createObjectURL = (blob) => { saved = blob; return 'blob:report'; };
  URL.revokeObjectURL = () => {};
  await openScreen({ bucket: 'obrazy', section: 'transfers' });
  await click('report');
  await quiet();
  assert.equal(opened.at(-1), 'blob:report');
  const text = await saved.text();
  assert.equal(text.trimEnd().split('\r\n').length, 2501);
  assert.equal(button('report').hasAttribute('disabled'), false);
});
