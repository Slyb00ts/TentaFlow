// ===== File: modules/s3/text-look.test.js - the content of a text file: only after a click, only as text, only while the right to it holds =====

import { test, after } from 'node:test';
import assert from 'node:assert/strict';
import { button, click, closeScreen, createStore, openScreen, page, refresh, right, role } from './_fake-store.js';

after(closeScreen);

/** A bucket whose storage gives the bytes behind the links; `asked` are the requests that reached it. */
function storage(context) {
  const store = createStore();
  const bucket = store.bucket('b', { versioning: 'enabled' });
  const asked = [];
  const answer = globalThis.fetch;
  context.mock.method(globalThis, 'fetch', async (url, init) => {
    if (!String(url).startsWith('https://s3.example')) return answer(url, init);
    const { pathname, searchParams } = new URL(url);
    asked.push({ version: searchParams.get('versionId'), init });
    if (!bucket.rights.read.allowed) return new Response('<Error/>', { status: 403 });
    const all = store.files('b', pathname.slice(3));
    const { bytes, etag } = all.find((v) => v.versionId === searchParams.get('versionId')) || all[0];
    return new Response(bytes, { headers: { ETag: `"${etag}"` } });
  });
  const put = (key, content) => {
    const bytes = typeof content === 'string' ? new TextEncoder().encode(content) : content;
    return store.put('b', key, String(content), { bytes, size: bytes.length });
  };
  return { store, bucket, asked, put };
}
const shown = () => role('preview').querySelector('pre');
// Told as yes or no: a failed assertion would print the whole document with an element.
const isShown = () => Boolean(shown());
const isOffered = () => Boolean(button('show-text'));

test('a text is read after a click, of the version on the page, and stands there as it was written', async (context) => {
  const { asked, put, store } = storage(context);
  const former = '<img src=x onerror="alert(1)">\r\n\t# https://example.com  **a**\nżółć';
  const old = put('note.txt', former);
  const now = put('note.txt', 'now');

  await openScreen({ bucket: 'b', key: 'note.txt', version: old.versionId });
  assert.deepEqual([asked.length, isShown()], [0, false]);
  await click('show-text');
  assert.equal(shown().textContent, former.replace('\r\n', '\n'));
  assert.equal(shown().childElementCount, 0);
  assert.deepEqual(asked.map((q) => [q.version, q.init.cache, q.init.credentials]), [[old.versionId, 'no-store', 'omit']]);
  assert.equal(store.asked('s3ObjectPresignRequest').at(-1).downloadName, 'note.txt', 'the server writes the reading down only for a link with a name');
  await click('hide-text');
  assert.equal(isShown(), false);

  await openScreen({ bucket: 'b', key: 'note.txt' });
  assert.equal(isShown(), false, 'another version starts closed');
  await click('show-text');
  assert.equal(shown().textContent, 'now');
  assert.equal(asked.at(-1).version, now.versionId);
  put('note.txt', 'newer');
  await refresh();
  assert.equal(isShown(), false, 'the text of a file that was replaced is gone');
  assert.equal(asked.length, 2, 'and the new one is not read by itself');
});

test('a text stays while the right to it holds, and the storage asks for that right once more at the click', async (context) => {
  const { asked, bucket, put } = storage(context);
  put('note.txt', 'secret');
  await openScreen({ bucket: 'b', key: 'note.txt' });
  await click('show-text');
  await refresh();
  assert.equal(shown().textContent, 'secret');
  await click('hide-text');
  bucket.rights.read = right(false);
  await click('show-text');
  assert.equal(asked.length, 2);
  assert.doesNotMatch(page(), /secret/);
  assert.match(page(), /Nie masz do tego prawa/);
  assert.equal(isOffered(), false);
});

test('what is no short UTF-8 text is refused in words, and a large one is not even asked for', async (context) => {
  const { asked, put } = storage(context);
  const says = async (key) => { await openScreen({ bucket: 'b', key }); if (isOffered()) await click('show-text'); return [asked.splice(0).length, page()]; };
  put('latin.txt', new Uint8Array([0x7a, 0xb3, 0x6f]));
  put('zero.txt', new Uint8Array([0x61, 0, 0x62]));
  const limit = 256 * 1024;
  put('over.txt', 'a'.repeat(limit + 1));
  Object.assign(put('large.txt', 'a'), { size: 5 * 1024 ** 3 });
  // Kept packed: as long as its entry says in the storage, and far longer once the browser has unpacked it.
  Object.assign(put('packed.txt', 'b'.repeat(300 * 1024)), { size: 900 });
  put('empty.txt', '');
  for (const [key, requests, words] of [['latin.txt', 1, /nie jest zwykłym tekstem UTF-8/], ['zero.txt', 1, /nie jest zwykłym tekstem UTF-8/],
    ['over.txt', 0, /Plik ma 262 145 bajtów\. Podgląd pokazuje tekst do 262 144 bajtów \(256 KiB\)/], ['large.txt', 0, /Plik ma 5 GiB\. Podgląd pokazuje tekst do 256 KiB/],
    ['packed.txt', 1, /Po rozpakowaniu tekst przekracza 256 KiB/], ['empty.txt', 0, /Ten plik jest pusty/]]) {
    const [n, text] = await says(key);
    assert.equal(n, requests, key);
    assert.match(text, words, key);
    assert.equal(isOffered(), false, key);
    assert.equal(isShown(), false, key);
  }
  put('limit.txt', 'a'.repeat(limit));
  await openScreen({ bucket: 'b', key: 'limit.txt' });
  await click('show-text');
  assert.equal(shown().textContent.length, limit);
});
