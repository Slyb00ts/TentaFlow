// =============================================================================
// File: modules/tentabus/message-preview.test.js
// Description: the message preview names nothing by an id. The list and the
// line above a message are read by people; the ids stand whole in the closed
// fold, the link to Events and the filter still work on the whole id, and the
// message itself is shown as it is stored.
// =============================================================================

import { window } from './_test-setup.js';
import { test } from 'node:test';
import assert from 'node:assert/strict';

if (typeof globalThis.Document === 'undefined' && window.Document) globalThis.Document = window.Document;

const { openMessagePreview } = await import('./message-preview.js');

const settle = async () => { for (let i = 0; i < 8; i += 1) await new Promise((r) => setTimeout(r, 0)); };
const bytes = (text) => new TextEncoder().encode(text);

const CORRELATION = 'e4f299ab-5b1a-4c3e-9a40-2f6d8e1b8274';
const KEY = '0193c7e2-5b1a-7c3e-9a40-2f6d8e1b7a55';
const STORED = `{"dokument":"${KEY}"}`;
const record = (offset, key, origin) => ({
  partition: 0, offset, timestampMs: 1_700_000_000_000, key: bytes(key), payloadPreview: bytes(STORED),
  headers: [{ key: 'tf.origin', value: bytes(origin) }, { key: 'tf.correlation_id', value: bytes(CORRELATION) }],
});

test('the list and the head of a message show no id; the fold, the link and the filter use the whole one', async () => {
  const requests = [];
  const partition = { partition: 0, earliestOffset: 0, highWatermark: 2, hasMore: false, nextOffset: 2 };
  openMessagePreview({
    instanceId: 'i1', topic: 'odpisy-test', partitionCount: 1,
    browse: async (request) => { requests.push(request); return { records: [record(0, 'zamówienie-12', 'v1.bus.rest'), record(1, KEY, 'dashboard')], partitions: [partition] }; },
    loadPartitions: async () => [partition],
  });
  await settle();
  const win = [...document.querySelectorAll('tf-window')].at(-1);
  const rows = win.querySelector('[data-role="table"]').rows;
  assert.deepEqual(rows.map((r) => r.source), ['API zewn.', 'Panel']);
  assert.match(rows[0].key, /zamówienie-12/, 'a key a person can read is shown');
  assert.equal(rows[1].key, 'techniczny');
  const head = win.querySelector('.tb-preview-record-head');
  const link = head.querySelector('[data-role="corr-link"]');
  assert.equal(link.textContent, 'Zobacz w Zdarzeniach');
  assert.ok(link.getAttribute('href').includes(CORRELATION));
  link.removeAttribute('href');
  for (const id of [CORRELATION, KEY]) {
    assert.ok(!`${JSON.stringify(rows)}${head.outerHTML}`.includes(id.slice(0, 8)), id);
    assert.ok(win.querySelector('[data-role="technical"]').textContent.includes(id), id);
  }
  assert.equal(win.querySelector('[data-role="technical"]').hasAttribute('open'), false);
  assert.ok(win.querySelector('.tb-preview-record').textContent.includes(KEY), 'the message is shown as stored');

  const filter = win.querySelector('[data-role="corr"]');
  filter.value = CORRELATION;
  filter.dispatchEvent(new window.CustomEvent('change', { bubbles: true }));
  await settle();
  assert.equal(requests.at(-1).correlationId, CORRELATION);
  win.remove();
});
