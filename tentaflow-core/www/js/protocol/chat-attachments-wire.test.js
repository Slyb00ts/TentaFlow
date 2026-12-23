// ===== File: protocol/chat-attachments-wire.test.js - a chat message with its files and executions through the real wasm codec =====
//
// The server tells a file from what was typed by the field it came in and names its version by
// its bytes, so both have to arrive exactly as they were picked.

import { test } from 'node:test';
import assert from 'node:assert/strict';
import { existsSync, readFileSync } from 'node:fs';

const artifact = new URL('./wasm_glue_bg.wasm', import.meta.url);
const skip = existsSync(artifact) ? false : 'wasm_glue_bg.wasm is absent - build tentaflow-core once to generate the glue';
const wasm = skip ? null : await import('./wasm_glue.js');
let codec;
if (!skip) {
  await wasm.default({ module_or_path: readFileSync(artifact) });
  codec = await import('./codec.js');
  await codec.codecReady;
}

function sent(payload, kind = 'chatStreamRequest') {
  const envelope = wasm.decodeEnvelope(codec.encode[kind](7, payload, 1));
  try {
    return wasm.decodeMessageBody(envelope.body);
  } finally {
    envelope.free();
  }
}

test('files travel beside the message, byte for byte', { skip }, () => {
  const question = { modelId: '', userMessage: 'co tu jest?', flowId: 'f', sessionId: 'c1' };
  const files = [
    { name: 'dane ą.csv', bytes: new TextEncoder().encode('\uFEFFimię;PESEL\r\n') },
    { name: 'b.txt', bytes: Uint8Array.of(0xff, 0x00) },
  ];

  const body = sent({ ...question, attachments: files });
  assert.equal(body._variant, 'ChatStreamRequestBody');
  assert.deepEqual(body.messages.map((message) => message.content), ['co tu jest?']);
  assert.deepEqual(body.attachments.map(({ name, content }) => ({ name, bytes: content })), files);
  assert.deepEqual(sent(question).attachments, []);
});

test('an execution of a question is named where it is sent, spoken and asked about', { skip }, () => {
  const question = { modelId: '', userMessage: 'co tu jest?', flowId: 'f', sessionId: 'c1', turnId: 't2' };
  const repeated = sent({ ...question, repeatOf: 't1' });
  assert.deepEqual([repeated.turnId, repeated.repeatOf], ['t2', 't1']);
  assert.equal(sent(question).repeatOf, undefined);
  assert.equal(sent({ flowId: 'f', sessionId: 'c1', turnId: 't2', text: 'co tu jest?' }, 'flowInvokeRequest').turnId, 't2');

  const asked = sent({ sessionId: 'c1', turnIds: ['t1', 't2'], stop: true, texts: true }, 'chatTurnsRequest');
  assert.equal(asked._variant, 'ChatTurnsRequestBody');
  assert.deepEqual([asked.sessionId, asked.turnIds, asked.stop, asked.texts], ['c1', ['t1', 't2'], true, true]);
});

test('an instruction goes before the question it is for', { skip }, () => {
  const { messages } = sent({ modelId: 'm', userMessage: 'Ile to trwa?', systemPrompt: 'Odpowiadaj krótko.' });
  assert.deepEqual(messages.map(({ role, content }) => [role, content]), [['system', 'Odpowiadaj krótko.'], ['user', 'Ile to trwa?']]);
  assert.equal(sent({ modelId: 'm', userMessage: 'Ile to trwa?' }).messages.length, 1);
});
