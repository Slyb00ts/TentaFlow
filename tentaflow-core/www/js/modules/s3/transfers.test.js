// ===== File: modules/s3/transfers.test.js - the plan of a transfer in parts, and the queue that carries it out =====

import '../tentabus/_test-setup.js';
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { createHash } from 'node:crypto';

const P = await import('./transfer-plan.js');
const { canReplace, createUploads } = await import('./uploads.js');
const { errorText, localError } = await import('./errors.js');
const MIB = 1024 ** 2;

test('a plan covers the file exactly and keeps to what S3 takes', () => {
  assert.deepEqual(P.planTransfer(0), { partSize: 0, parts: 0 });
  assert.equal(P.planTransfer(P.ONE_REQUEST_MAX).parts, 0);
  for (const size of [P.ONE_REQUEST_MAX + 1, 200 * MIB, 5 * 1024 ** 3, 200 * 1024 ** 3, P.MAX_FILE]) {
    const plan = P.planTransfer(size);
    assert.ok(plan.parts >= 2 && plan.parts <= P.MAX_PARTS, `${plan.parts} parts of ${size}`);
    assert.ok(plan.partSize >= 5 * MIB && plan.partSize <= 5 * 1024 ** 3);
    assert.equal(P.partRange(plan, 1, size).from, 0);
    assert.equal(P.partRange(plan, 2, size).from, P.partRange(plan, 1, size).to);
    assert.equal(P.partRange(plan, plan.parts, size).to, size);
    assert.ok(P.partRange(plan, plan.parts, size).from < size);
  }
  assert.equal(P.planTransfer(P.MAX_FILE + 1), null);
});

test('the XML of a transfer is read and written, also a refusal that came with 200', () => {
  assert.equal(P.uploadIdOf('<?xml?><InitiateMultipartUploadResult><UploadId>a&amp;b</UploadId></InitiateMultipartUploadResult>'), 'a&b');
  assert.deepEqual(P.storageError('<Error><Code>InternalError</Code><Message>x</Message></Error>'), { code: 'InternalError', message: 'x' });
  assert.equal(P.storageError('<CompleteMultipartUploadResult/>'), null);
  assert.equal(P.completeXml(new Map([[2, '"b"'], [1, '"a"']])), '<CompleteMultipartUpload><Part><PartNumber>1</PartNumber><ETag>&quot;a&quot;</ETag></Part><Part><PartNumber>2</PartNumber><ETag>&quot;b&quot;</ETag></Part></CompleteMultipartUpload>');
});

const md5 = (bytes) => createHash('md5').update(bytes).digest('hex');
const refusal = (status, code) => ({ status, text: `<Error><Code>${code}</Code></Error>`, etag: null });

/**
 * A storage that keeps what it is sent and checks the conditions of a write
 * the way the real one does. `there` is `Map(key -> { etag, by })`, `uploads`
 * the transfers in parts it knows. `fail(op, n, nth)` may throw or answer
 * with another status; `then(op, n)` runs after a request went through;
 * `look` replaces the look at a name.
 */
function storage({ there = new Map(), fail = () => null, then = () => null, look = null } = {}) {
  const log = [];
  const seen = new Map();
  const reads = { max: 0 };
  const uploads = new Map();
  let nextUpload = 0;
  const unmet = (key, headers) => {
    const is = (name) => headers.find((h) => h.name === name)?.value;
    if (is('If-None-Match') === '*' && there.has(key)) return refusal(412, 'PreconditionFailed');
    if (!is('If-Match')) return null;
    if (!there.has(key)) return refusal(404, 'NoSuchKey');
    return is('If-Match') === there.get(key).etag ? null : refusal(412, 'PreconditionFailed');
  };
  const files = createUploads({
    origin: () => 'https://flow',
    wait: () => Promise.resolve(),
    head: look || (async (item) => (there.has(item.key) ? { versionId: 'null', when: 1_800_000_000_000, size: 5, by: '', ...there.get(item.key) } : null)),
    presign: async (item, f) => {
      log.push(`sign ${f.operation}${f.partNumbers ? ` ${f.partNumbers.join(',')}` : ''}`);
      assert.equal(f.origin, 'https://flow');
      const headers = [...(f.onlyNew ? [{ name: 'If-None-Match', value: '*' }] : []), ...(f.expectedEtag ? [{ name: 'If-Match', value: f.expectedEtag }] : [])];
      return (f.partNumbers || [0]).map((partNumber) => ({ url: JSON.stringify([f.operation, partNumber, item.key, f.uploadId]), method: 'PUT', headers, partNumber }));
    },
    send: async ({ url, headers, body, onProgress, signal }) => {
      const [op, n, key, uploadId] = JSON.parse(url);
      const id = `${op}:${n}`;
      seen.set(id, (seen.get(id) || 0) + 1);
      log.push(id);
      if (body?.size) reads.max = Math.max(reads.max, body.size);
      onProgress?.(1);
      await new Promise((r) => { setImmediate(r); });
      if (signal?.aborted) throw Object.assign(new Error('cancelled'), { cancelled: true });
      const other = fail(op, n, seen.get(id));
      if (other instanceof Error) throw other;
      if (other) return other;
      const bytes = body?.arrayBuffer ? new Uint8Array(await body.arrayBuffer()) : new Uint8Array();
      if (body?.arrayBuffer) assert.equal(headers.find((h) => h.name === 'x-amz-checksum-sha256')?.value, createHash('sha256').update(bytes).digest('base64'));
      const answer = { status: 200, text: '', etag: `"${md5(bytes)}"` };
      if (op === 'upload_start') {
        nextUpload += 1;
        uploads.set(`u${nextUpload}`, new Map());
        answer.text = `<UploadId>u${nextUpload}</UploadId>`;
      } else if (op.startsWith('upload_') && !uploads.has(uploadId)) return refusal(404, 'NoSuchUpload');
      else if (op === 'upload_part') uploads.get(uploadId).set(n, md5(bytes));
      else if (op === 'upload_abort') uploads.delete(uploadId);
      else {
        const no = unmet(key, headers);
        if (no) return no;
        const parts = [...(uploads.get(uploadId) || [])].sort((a, b) => a[0] - b[0]).map(([, etag]) => etag);
        there.set(key, { etag: op === 'upload' ? md5(bytes) : `${md5(Buffer.from(parts.join(''), 'hex'))}-${parts.length}`, by: 'me' });
        uploads.delete(uploadId);
      }
      const lost = then(op, n, seen.get(id));
      if (lost) throw lost;
      return answer;
    },
  });
  return { files, log, seen, reads, there, uploads };
}
const sent = (s, op) => [...s.seen].filter(([k]) => k.startsWith(`${op}:`)).reduce((a, [, n]) => a + n, 0);
/** A file of any size without its bytes in memory; `fill` makes the content of one differ from another's. */
const fileOf = (name, size, fill = 0) => {
  const part = (from = 0, to = size) => ({ size: to - from, arrayBuffer: async () => Uint8Array.of(fill).buffer, slice: (a, b) => part(from + a, Math.min(from + b, to)) });
  return { name, type: 'text/plain', ...part() };
};
const place = { instanceId: 'i1', bucket: 'b', prefix: 'raporty/' };
async function settled(files) {
  for (let i = 0; i < 2000 && files.list().some((x) => ['waiting', 'checking', 'sending', 'finishing'].includes(x.state)); i += 1) await new Promise((r) => { setImmediate(r); });
  return files.list();
}

test('a small file goes in one request, a large one in slices, each sent once', async () => {
  const s = storage();
  s.files.add(place, [fileOf('a.txt', 10), fileOf('b.bin', 200 * MIB)]);
  const items = await settled(s.files);
  assert.deepEqual(items.map((i) => [i.key, i.state, i.sent]), [['raporty/a.txt', 'done', 10], ['raporty/b.bin', 'done', 200 * MIB]]);
  assert.equal(s.seen.get('upload:0'), 1);
  assert.equal([...s.seen].filter(([k]) => k.startsWith('upload_part')).every(([, n]) => n === 1), true);
  assert.equal([...s.seen].filter(([k]) => k.startsWith('upload_part')).length, 13);
  assert.equal(s.seen.get('upload_complete:0'), 1);
  // The whole file is never handed over at once.
  assert.equal(s.reads.max, P.PART_SIZE);
});

test('what changed on the way is sent again, and a file that is there already is named', async () => {
  const s = storage({ fail: (op, n, nth) => (op === 'upload_part' && n === 3 && nth === 1 ? refusal(400, 'BadDigest') : op === 'upload' ? { ...refusal(409, 'ObjectAlreadyStored'), stored: 'raporty/pr%C3%B3bka%201.txt' } : null) });
  s.files.add(place, [fileOf('b.bin', 100 * MIB), fileOf('a.txt', 10)]);
  const [big, small] = await settled(s.files);
  assert.equal(big.state, 'done');
  assert.equal(s.seen.get('upload_part:3'), 2);
  assert.equal(small.state, 'failed');
  assert.equal(s.seen.get('upload:0'), 1, 'it is not sent over and over');
  assert.equal(errorText(small.error), 'Taki sam plik już tu jest pod nazwą raporty/próbka 1.txt.');
});

test('a part that fails for a moment is sent again; one that keeps failing stops the file, which goes on from there', async () => {
  let broken = true;
  const s = storage({ fail: (op, n, nth) => (op === 'upload_part' && n === 2 && nth === 1 ? localError('storage_unreachable') : op === 'upload_part' && n === 5 && broken ? { status: 403, text: '<Error><Code>AccessDenied</Code></Error>' } : null) });
  s.files.add(place, [fileOf('b.bin', 100 * MIB)]);
  let [item] = await settled(s.files);
  assert.equal(item.state, 'failed');
  assert.equal(item.error.reason.code, 'access_denied');
  assert.equal(s.seen.get('upload_part:2'), 2);
  broken = false;
  s.files.go(item);
  [item] = await settled(s.files);
  assert.equal(item.state, 'done');
  assert.equal(item.sent, 100 * MIB);
  assert.equal(s.seen.get('upload_start:0'), 1, 'the transfer is not started anew');
  assert.equal(s.seen.get('upload_part:1'), 1, 'what is there is not sent again');
});

test('a name that is taken waits for an answer, and a cancelled transfer gives its parts back', async () => {
  const s = storage({ there: new Map([['raporty/a.txt', { etag: 'old', by: 'Ewa Lis' }]]) });
  s.files.add(place, [fileOf('a.txt', 10)]);
  const [taken] = await settled(s.files);
  assert.equal(taken.state, 'exists');
  assert.equal(s.seen.size, 0);
  assert.equal(s.files.active().length, 1);
  s.files.go(taken);
  assert.equal((await settled(s.files))[0].state, 'done');
  assert.equal(s.there.get('raporty/a.txt').by, 'me');

  s.files.add(place, [fileOf('b.bin', 400 * MIB)]);
  const item = s.files.list().at(-1);
  while (!item.etags.size) await new Promise((r) => { setImmediate(r); });
  await s.files.cancel(item);
  assert.equal(s.seen.get('upload_abort:0'), 1);
  assert.equal(s.files.list().includes(item), false);
  assert.equal(s.files.active().length, 0);
});

test('a full bucket and a file that changed on the disk are named for what they are', async () => {
  const full = storage({ fail: () => ({ status: 403, text: '<Error><Code>QuotaExceeded</Code></Error>' }) });
  full.files.add(place, [fileOf('a.txt', 10)]);
  assert.equal((await settled(full.files))[0].error.reason.code, 'quota_exceeded');
  const gone = storage({ fail: () => localError('storage_unreachable') });
  const file = fileOf('a.txt', 10);
  file.slice = () => ({ arrayBuffer: async () => { throw new Error('NotReadableError'); } });
  gone.files.add(place, [file]);
  assert.equal((await settled(gone.files))[0].error.reason.code, 'file_gone');
});

const KEY = 'raporty/a.txt';
const theirs = { etag: 'theirs', by: 'Ewa Lis' };

test('B1: a file somebody put under the name while a transfer stood still is asked about, not replaced', async () => {
  let refuses = true;
  const s = storage({ fail: () => (refuses ? { status: 400, text: '<Error><Code>BadDigest</Code></Error>' } : null) });
  s.files.add(place, [fileOf('a.txt', 10)]);
  let [item] = await settled(s.files);
  assert.equal(item.state, 'failed');
  s.there.set(KEY, theirs);
  refuses = false;
  s.files.go(item);
  [item] = await settled(s.files);
  assert.deepEqual([item.state, item.there?.by, item.there?.met], ['exists', 'Ewa Lis', true]);
  assert.equal(s.there.get(KEY), theirs, 'their file is still there');
  s.files.go(item);
  assert.equal((await settled(s.files))[0].state, 'done');
  assert.equal(s.there.get(KEY).by, 'me', 'replaced once the person said so');
});

for (const [kind, size] of [['in one request', 10], ['in parts', 40 * MIB]]) {
  test(`B1: of two people who send the same new name at once (${kind}) one is asked`, async () => {
    const there = new Map();
    const [one, two] = [storage({ there }), storage({ there })];
    one.files.add(place, [fileOf('a.txt', size)]);
    two.files.add(place, [fileOf('a.txt', size, 1)]);
    const states = [(await settled(one.files))[0].state, (await settled(two.files))[0].state].sort();
    assert.deepEqual(states, ['done', 'exists']);
  });
}

test('B1: agreeing to replace one file does not replace the next one', async () => {
  const s = storage({ there: new Map([[KEY, { etag: 'first', by: 'Jan Nowak' }]]) });
  s.files.add(place, [fileOf('a.txt', 40 * MIB)]);
  let [item] = await settled(s.files);
  s.there.set(KEY, theirs);
  s.files.go(item);
  [item] = await settled(s.files);
  assert.equal(s.there.get(KEY).by, 'Ewa Lis', 'their file is still there');
  assert.deepEqual([item.state, item.there.by], ['exists', 'Ewa Lis']);
  const before = sent(s, 'upload_part');
  s.files.go(item);
  assert.equal((await settled(s.files))[0].state, 'done');
  assert.equal(sent(s, 'upload_part'), before, 'the parts that are there are not sent again');
});

test('B1: somebody who may not look at a name still replaces nothing under it', async () => {
  const s = storage({ there: new Map([[KEY, theirs]]), look: async () => ({ hidden: true }) });
  s.files.add(place, [fileOf('a.txt', 10)]);
  const [item] = await settled(s.files);
  assert.deepEqual([item.state, s.there.get(KEY).by], ['exists', 'Ewa Lis']);
  assert.equal(canReplace(item), false, 'nobody agrees to replace what they cannot see');
  s.files.go(item);
  assert.equal((await settled(s.files))[0].state, 'exists');
});

test('a transfer whose answer was lost finds its own file and does not ask about it', async () => {
  for (const size of [10, 40 * MIB]) {
    const op = size === 10 ? 'upload' : 'upload_complete';
    const s = storage({ then: (o, n, nth) => (o === op && nth === 1 ? localError('storage_unreachable') : null) });
    s.files.add(place, [fileOf('a.txt', size)]);
    const [item] = await settled(s.files);
    assert.equal(item.state, 'done', op);
  }
});

test('B15: a transfer whose parts the cleanup has taken starts from the beginning, says so, and still replaces nobody', async () => {
  let stopped = true;
  const s = storage({ fail: (op, n) => (op === 'upload_part' && n === 2 && stopped ? { status: 400, text: '<Error><Code>BadDigest</Code></Error>' } : null) });
  s.files.add(place, [fileOf('a.txt', 17 * MIB)]);
  let [item] = await settled(s.files);
  assert.equal(item.state, 'failed');
  s.uploads.clear();
  stopped = false;
  s.files.go(item);
  [item] = await settled(s.files);
  assert.equal(item.state, 'done');
  assert.equal(item.restarted, true);
  assert.equal(s.seen.get('upload_start:0'), 2);

  const t = storage({ fail: (op, n) => (op === 'upload_part' && n === 2 && !t.there.size ? { status: 400, text: '<Error><Code>BadDigest</Code></Error>' } : null) });
  t.files.add(place, [fileOf('a.txt', 17 * MIB)]);
  [item] = await settled(t.files);
  t.uploads.clear();
  t.there.set(KEY, theirs);
  t.files.go(item);
  [item] = await settled(t.files);
  assert.deepEqual([item.state, item.there?.by, t.there.get(KEY).by], ['exists', 'Ewa Lis', 'Ewa Lis']);
});

test('B15: a storage that keeps losing the parts is said to fail, not tried for ever', async () => {
  const s = storage({ fail: (op) => (op === 'upload_complete' ? { status: 404, text: '<Error><Code>NoSuchUpload</Code></Error>' } : null) });
  s.files.add(place, [fileOf('a.txt', 17 * MIB)]);
  const [item] = await settled(s.files);
  assert.equal(item.state, 'failed');
  assert.ok(s.seen.get('upload_start:0') <= 2);
});
