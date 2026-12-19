// ===== File: modules/s3/transfers.test.js - the plan of a transfer in parts, and the queue that carries it out =====

import '../tentabus/_test-setup.js';
import { test } from 'node:test';
import assert from 'node:assert/strict';

const P = await import('./transfer-plan.js');
const { createUploads } = await import('./uploads.js');
const { localError } = await import('./errors.js');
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

/** A storage that keeps what it is sent; `fail(op, n, nth)` may throw or answer with another status. */
function storage({ there = [], fail = () => null } = {}) {
  const log = [];
  const seen = new Map();
  const reads = { max: 0 };
  const files = createUploads({
    origin: () => 'https://flow',
    wait: () => Promise.resolve(),
    head: async (item) => there.includes(item.key),
    presign: async (item, f) => {
      log.push(`sign ${f.operation}${f.partNumbers ? ` ${f.partNumbers.join(',')}` : ''}`);
      assert.equal(f.origin, 'https://flow');
      return (f.partNumbers || [0]).map((partNumber) => ({ url: `s3:${f.operation}:${partNumber}`, method: 'PUT', headers: [], partNumber }));
    },
    send: async ({ url, body, onProgress, signal }) => {
      const [, op, n] = url.split(':');
      const id = `${op}:${n}`;
      seen.set(id, (seen.get(id) || 0) + 1);
      log.push(id);
      if (body?.size) reads.max = Math.max(reads.max, body.size);
      onProgress?.(1);
      await new Promise((r) => { setImmediate(r); });
      if (signal?.aborted) throw Object.assign(new Error('cancelled'), { cancelled: true });
      const other = fail(op, Number(n), seen.get(id));
      if (other instanceof Error) throw other;
      return other || { status: 200, text: op === 'upload_start' ? '<UploadId>u1</UploadId>' : '', etag: `"${n}"` };
    },
  });
  return { files, log, seen, reads };
}
const fileOf = (name, size) => {
  const part = (from = 0, to = size) => ({ size: to - from, arrayBuffer: async () => new ArrayBuffer(0), slice: (a, b) => part(from + a, Math.min(from + b, to)) });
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
  const s = storage({ there: ['raporty/a.txt'] });
  s.files.add(place, [fileOf('a.txt', 10)]);
  const [taken] = await settled(s.files);
  assert.equal(taken.state, 'exists');
  assert.equal(s.seen.size, 0);
  assert.equal(s.files.active().length, 1);
  s.files.go(taken);
  assert.equal((await settled(s.files))[0].state, 'done');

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
