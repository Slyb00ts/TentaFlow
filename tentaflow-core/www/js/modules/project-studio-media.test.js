// ============ File: project-studio-media.test.js - Bounded hashing, durable offsets and explicitly scoped attachment reads ============

import test, { beforeEach, after } from 'node:test';
import assert from 'node:assert/strict';
import { MessageChannel } from 'node:worker_threads';
import { window } from '../sdk-runtime/_dom-test-harness.js';
import { ApiBinary } from '../protocol/api-binary-shim.js';
import { ATTACHMENT_CHUNK_BYTES, downloadSourceOriginal, openAttachmentStream } from './project-studio-media.js';

globalThis.localStorage = window.localStorage;
globalThis.location = window.location;
let onWorkerMessage;
const serviceWorker = { controller: {}, addEventListener: (kind, listener) => { if (kind === 'message') onWorkerMessage = listener; } };
Object.defineProperty(globalThis, 'navigator', { configurable: true, value: { serviceWorker } });
const ports = [];
after(async () => { for (const port of ports) port.close(); await window.happyDOM.close(); });
beforeEach(() => { localStorage.clear(); serviceWorker.controller = {}; });

test('native stream channels use the registered scope and reject unbounded read requests', async () => {
  const owner = { projectId: 'project', ownerKind: 'task', ownerId: 'task', stepIndex: null };
  const requests = [];
  ApiBinary.one = async (kind, payload) => {
    requests.push({ kind, payload });
    return { bytes: new Uint8Array(Math.min(payload.maxBytes, 10 - payload.offset)), totalSize: 10, mime: 'video/mp4', filename: 'movie.mp4', eof: payload.offset + payload.maxBytes >= 10 };
  };
  const stream = await openAttachmentStream(owner, { sha256: 'source-hash' }, { preview: true });
  const progress = [];
  stream.onProgress = (value) => progress.push(value);
  const token = new URL(stream.url).pathname.split('/')[2];
  const channel = new MessageChannel();
  ports.push(channel.port1, channel.port2);
  const message = () => new Promise((resolve) => { channel.port1.once('message', resolve); });
  let next = message();
  onWorkerMessage({ data: { type: 'project-attachment-connect', token }, ports: [channel.port2] });
  assert.equal((await next).filename, 'movie.mp4');
  next = message(); channel.port1.postMessage({ type: 'read', requestId: 1, offset: 3, maxBytes: 3, ownerId: 'foreign' });
  assert.equal((await next).bytes.length, 3);
  assert.deepEqual(progress, [{ offset: 6, total: 10 }], 'progress retains the length after the ArrayBuffer is transferred');
  assert.equal(requests.at(-1).payload.ownerId, 'task');
  assert.equal(requests.at(-1).payload.preview, true);
  next = message(); channel.port1.postMessage({ type: 'read', requestId: 2, offset: 0, maxBytes: ATTACHMENT_CHUNK_BYTES + 1 });
  assert.match((await next).error, /Invalid attachment byte range/);
  assert.equal(requests.length, 2);
  stream.close();
});

test('an original is read as one version of the file, without its type, and never under another account', async () => {
  const requests = [];
  ApiBinary.action = async (kind, payload) => {
    requests.push([kind, payload]);
    return { bytes: new Uint8Array(payload.maxBytes), totalSize: 8, filename: 'scan.html', revision: 'v1', eof: false };
  };
  const stream = await downloadSourceOriginal({ projectId: 'project', fileId: 'file' });
  const token = new URL(stream.url).pathname.split('/')[2];
  const channel = new MessageChannel();
  ports.push(channel.port1, channel.port2);
  const message = () => new Promise((resolve) => { channel.port1.once('message', resolve); });
  let next = message();
  onWorkerMessage({ data: { type: 'project-attachment-connect', token }, ports: [channel.port2] });
  assert.equal((await next).mime, 'application/octet-stream');
  next = message(); channel.port1.postMessage({ type: 'read', requestId: 1, offset: 4, maxBytes: 4 });
  assert.equal((await next).bytes.length, 4);
  assert.deepEqual(requests, [
    ['projectStudioSourceFileOriginalRequest', { projectId: 'project', fileId: 'file', revision: '', offset: 0, maxBytes: 1 }],
    ['projectStudioSourceFileOriginalRequest', { projectId: 'project', fileId: 'file', revision: 'v1', offset: 4, maxBytes: 4 }],
  ]);
  next = message();
  ApiBinary.clearSession();
  assert.equal((await next).type, 'revoked');
  assert.equal(requests.length, 2);
});

test('a page without its worker is loaded again only when the browser has one for it', async (t) => {
  t.mock.method(ApiBinary, 'one', () => assert.fail('nothing is read without a way to hand it to the page'));
  const refused = (code) => assert.rejects(openAttachmentStream({ projectId: 'project' }, { sha256: 'hash' }), { message: code });
  serviceWorker.controller = null;
  serviceWorker.getRegistration = async () => ({});
  await refused('attachment_stream_reload');
  // An untrusted certificate: the registration was rejected, so there is none.
  serviceWorker.getRegistration = async () => undefined;
  await refused('attachment_stream_unavailable');
  Object.defineProperty(globalThis, 'navigator', { configurable: true, value: {} });
  await refused('attachment_stream_unavailable');
});
