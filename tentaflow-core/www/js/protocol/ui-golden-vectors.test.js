// ============ File: ui-golden-vectors.test.js - the shared golden vectors project to the renderers' names ============
// The UI wire carries enum numbers and union discriminants; the Wasm codec turns them back into the
// names the renderers compare (`kind`, enum names). The vectors are the ones Rust produces and C#
// rebuilds (tentaflow-sdk-dotnet/TentaFlow.Sdk.Tests/golden/vectors.txt), so a drift between the
// spec numbers and the codec projection fails here.

import { test } from 'node:test';
import assert from 'node:assert/strict';
import { existsSync, readFileSync } from 'node:fs';

const artifact = new URL('./wasm_glue_bg.wasm', import.meta.url);
const present = existsSync(artifact);
const skip = present ? false : 'wasm_glue_bg.wasm is missing: build tentaflow-core to generate the Wasm codec';
const wasm = skip ? null : await import('./wasm_glue.js');
if (!skip) {
  await wasm.default({ module_or_path: readFileSync(artifact) });
}

const VECTORS = new Map(
  readFileSync(
    new URL('../../../../tentaflow-sdk-dotnet/TentaFlow.Sdk.Tests/golden/vectors.txt', import.meta.url),
    'utf8',
  )
    .split('\n')
    .filter(Boolean)
    .map((line) => line.split(' ')),
);

const bytes = (name) => {
  const hex = VECTORS.get(name);
  assert.ok(hex, `vector ${name} is in vectors.txt`);
  return Uint8Array.from(hex.match(/../g), (pair) => parseInt(pair, 16));
};

const field = (component, key) => component.fields.find(([k]) => k === key)?.[1];

test('the Wasm codec artifact this file decodes with is present', () => {
  assert.ok(present, 'wasm_glue_bg.wasm is missing, so none of the golden vector tests ran');
});

test('component fields: BindRef kind and enum names', { skip }, () => {
  const text = wasm.decodeComponentCbor(bytes('text_component'));
  assert.deepEqual(field(text, 0), { kind: 'literal', value: 'Hello' });
  assert.equal(field(text, 1), 'body');
  assert.equal(field(text, 2), 'primary');
});

test('handler kind, failure policy and lane; bound path with key and index', { skip }, () => {
  const heading = wasm.decodeComponentCbor(bytes('heading_with_handler'));
  assert.deepEqual(field(heading, 0), {
    kind: 'bound',
    path: [{ kind: 'key', value: 'title' }, { kind: 'index', value: 2 }],
  });
  const [[event, handler]] = heading.handlers;
  assert.equal(event, 'click');
  assert.equal(handler.kind, 'backend');
  assert.equal(handler.lane, 'serial');
  assert.deepEqual(handler.on_failure, { kind: 'toast' });
  assert.deepEqual(handler.params, { aa: 'x', zz: 9n });
});

test('inline unions in component fields: IconRef and ValueFormat', { skip }, () => {
  const empty = wasm.decodeComponentCbor(bytes('empty_state_icon'));
  assert.deepEqual(field(empty, 0), { kind: 'named', name: 'add', size: 'lg' });
  const sum = wasm.decodeComponentCbor(bytes('text_value_format'));
  assert.deepEqual(field(sum, 6), { kind: 'number', decimals: 2n, thousands_sep: true });
});

test('Button icon_position projects its enum name', { skip }, () => {
  const button = wasm.decodeComponentCbor(bytes('button_icon_top'));
  assert.equal(field(button, 10), 'top');
  assert.deepEqual(field(button, 3), { kind: 'named', name: 'add' });
});

test('DateTimeStyle compact and ResponsiveRule sheet project their names', { skip }, () => {
  const date = wasm.decodeComponentCbor(bytes('text_datetime_compact'));
  assert.deepEqual(field(date, 6), { kind: 'datetime', style: 'compact' });
  const box = wasm.decodeComponentCbor(bytes('box_responsive_sheet'));
  const [rule] = field(box, 11);
  assert.equal(field({ fields: rule }, 11), 'medium');
});

test('shell slots, local action of a shortcut and patch op kinds', { skip }, () => {
  const shell = wasm.decodeUiPayload(bytes('panel_shell_payload'));
  const [slot] = shell.slots;
  assert.equal(slot.semantics, 'main_content');
  assert.deepEqual(slot.default_state, { kind: 'loading' });
  assert.deepEqual(slot.cache_policy, { kind: 'ttl_seconds', value: 60 });
  assert.deepEqual(slot.visibility, { kind: 'always' });

  const n2 = wasm.decodeUiPayload(bytes('panel_shell_n2_payload'));
  const { handler } = n2.shortcuts[0];
  assert.equal(handler.kind, 'local');
  assert.equal(handler.action.kind, 'toggle');
  assert.deepEqual(handler.action.path, [{ kind: 'key', value: '__ui' }, { kind: 'key', value: 'focus' }]);

  const patch = wasm.decodeUiPayload(bytes('state_patch_payload'));
  assert.deepEqual(patch.ops.map((op) => op.op.kind), ['increment', 'append_array', 'delete']);
  assert.equal(patch.ops[0].op.delta, -2n);
});

test('RichEditor fields project like any catalog component', { skip }, () => {
  const editor = wasm.decodeComponentCbor(bytes('rich_editor_component'));
  assert.equal(editor.tag, 0x0613);
  assert.deepEqual(field(editor, 0), [{ kind: 'key', value: 'editor' }]);
  assert.deepEqual(field(editor, 2), { kind: 'i18n', key: 'notes.editor.placeholder', args: [] });
  assert.equal(field(editor, 3), true);
  assert.equal(field(editor, 8), 'notes');
  assert.deepEqual(field(editor, 10), [{ kind: 'key', value: '__ui' }, { kind: 'key', value: 'link_target' }]);
});

test('collab frames: kind and enum names, Numbers, byte strings', { skip }, () => {
  const join = wasm.decodeCollabFrame(bytes('collab_frame_join'));
  assert.deepEqual(join, {
    kind: 'join',
    handle: Number.MAX_SAFE_INTEGER,
    stateVector: Uint8Array.of(0x01, 0x8f, 0x01, 0x05),
    priorClientId: 4242,
    schema: 1,
    epoch: 2,
  });
  const hello = wasm.decodeCollabFrame(bytes('collab_frame_hello'));
  assert.equal(hello.kind, 'hello');
  assert.equal(hello.access, 'write');
  assert.equal(hello.clientId, 123456789);
  assert.deepEqual(hello.state, Uint8Array.of(0, 0));
  assert.equal(hello.epoch, 2);
  assert.deepEqual(wasm.decodeCollabFrame(bytes('collab_frame_closed')), {
    kind: 'closed',
    handle: 77,
    reason: 'outdated',
  });
});

test('version history: editor fields, DocHistory and nested VersionEntry', { skip }, () => {
  const editor = wasm.decodeComponentCbor(bytes('rich_editor_history_component'));
  assert.equal(field(editor, 12), 'note-meta');
  assert.deepEqual(field(editor, 13), [{ kind: 'key', value: '__ui' }, { kind: 'key', value: 'version' }]);
  const history = wasm.decodeComponentCbor(bytes('doc_history_component'));
  assert.equal(history.tag, 0x0614);
  assert.deepEqual(field(history, 1), field(editor, 13));
  const versions = wasm.decodeCollabFrame(bytes('collab_frame_versions'));
  assert.equal(versions.kind, 'versions');
  assert.equal(versions.head, 8);
  assert.deepEqual(versions.entries[0], {
    id: '9f2c',
    number: 8,
    kind: 'restore',
    name: 'Przed zmianą',
    createdMs: 1767225600000,
    authors: [{ userId: 'u-1', name: 'Ala', tone: 3 }],
    ins: 120,
    del: 4,
    restoredFrom: 5,
  });
  assert.equal(versions.entries[1].kind, 'session');
  assert.equal('name' in versions.entries[1], false);
  assert.deepEqual(wasm.decodeCollabFrame(bytes('collab_frame_preview')), {
    kind: 'preview',
    handle: 77,
    seq: 4,
    blockLines: [],
    error: 'not_ready',
  });
  const [body] = wasm.encodeCollabFrame({ kind: 'get_version', handle: 77, seq: 3, versionId: '9f2c' }, 1);
  const golden = bytes('collab_frame_get_version');
  assert.deepEqual(body.subarray(body.length - golden.length), golden);
  assert.throws(() => wasm.encodeCollabFrame(versions, 1));
});

test('encodeCollabFrame writes the Rust bytes and refuses Core frames', { skip }, () => {
  const [body] = wasm.encodeCollabFrame(wasm.decodeCollabFrame(bytes('collab_frame_join')), 1);
  const golden = bytes('collab_frame_join');
  assert.deepEqual(body.subarray(body.length - golden.length), golden);
  assert.throws(() => wasm.encodeCollabFrame(wasm.decodeCollabFrame(bytes('collab_frame_hello')), 1));
  // A frame over 256 KiB leaves as Part frames.
  const update = { kind: 'update', handle: 1, seq: 2, data: new Uint8Array(600 * 1024), epoch: 0 };
  const parts = wasm.encodeCollabFrame(update, 9);
  assert.equal(parts.length, 3);
});

test('a generation past 2^53 travels as a BigInt both ways', { skip }, () => {
  const frame = (epoch) => ({ kind: 'update', handle: 1, seq: 2, data: new Uint8Array([1]), epoch });
  const epoch = (2n ** 21n << 32n) | 5n;
  const [body] = wasm.encodeCollabFrame(frame(epoch), 1);
  const tail = new Uint8Array(9);
  tail[0] = 0x1b;
  new DataView(tail.buffer).setBigUint64(1, epoch);
  assert.deepEqual(body.subarray(body.length - 9), tail);
  assert.deepEqual(wasm.encodeCollabFrame(frame(7n), 1), wasm.encodeCollabFrame(frame(7), 1));
  assert.throws(() => wasm.encodeCollabFrame(frame(2n ** 64n), 1));
  assert.throws(() => wasm.encodeCollabFrame(frame(-1n), 1));
  const join = wasm.decodeCollabFrame(bytes('collab_frame_join'));
  const [encoded] = wasm.encodeCollabFrame({ ...join, epoch }, 1);
  const golden = bytes('collab_frame_join');
  const decoded = wasm.decodeCollabFrame(encoded.subarray(encoded.length - golden.length - 8));
  assert.equal(decoded.epoch, epoch);
});

test('client module wire: descriptor, client handler, path condition, persist shapes', { skip }, () => {
  const shell = wasm.decodeUiPayload(bytes('panel_shell_client'));
  assert.deepEqual(shell.client, {
    sha256: new Uint8Array(32).fill(0x5a),
    size: 65536,
    wireRev: 3,
    generation: 2,
    localCaps: [],
    maxMemoryMb: 16,
    serverFns: [{ name: 'list_folder', lane: 'latest', mutates: false, maxArgBytes: 1024, maxReplyBytes: 65536 }],
    clientFns: ['toggle_tree'],
  });
  assert.equal('clientUnavailable' in shell, false);
  const { action } = shell.shortcuts[0].handler;
  assert.equal(action.when.kind, 'not_equals_path');
  assert.deepEqual(action.when.other, [{ kind: 'key', value: '__ui' }, { kind: 'key', value: 'list_selected' }]);
  assert.deepEqual(action.then, {
    kind: 'client',
    handler: 'toggle_tree',
    params: { id: 'f1' },
    include_state: [[{ kind: 'key', value: '__ui' }, { kind: 'key', value: 'tree_expanded' }]],
  });

  const refused = wasm.decodeUiPayload(bytes('panel_shell_client_unavailable'));
  assert.equal(refused.client, null);
  assert.equal(refused.clientUnavailable, 'not_admitted');

  const slots = wasm.decodeUiPayload(bytes('panel_shell_client_slot'));
  assert.equal(slots.slots[0].owner, 'client');
  const [tabs, expanded, ph] = slots.ui.persistShapes;
  assert.deepEqual(tabs, {
    kind: 'records',
    maxLen: 12,
    fields: [
      {
        key: 'id',
        shape: { kind: 'one_of', shapes: [{ kind: 'id' }, { kind: 'enum', values: ['search', 'graph'] }] },
        optional: false,
      },
      { key: 'kind', shape: { kind: 'enum', values: ['note', 'search'] }, optional: false },
    ],
  });
  assert.deepEqual(expanded, { kind: 'list', maxLen: 256, element: { kind: 'id' } });
  assert.deepEqual(ph, { kind: 'record', fields: [{ key: 'side', shape: { kind: 'bool' }, optional: true }] });
  const n2 = wasm.decodeUiPayload(bytes('panel_shell_n2_payload'));
  assert.deepEqual(n2.ui.persistShapes[0].fields[1].shape, { kind: 'int', min: 0, max: 10000 });
});

test('server reply and the collab open frames', { skip }, () => {
  const reply = wasm.decodeUiPayload(bytes('server_reply_payload'));
  assert.equal(reply.tag, 0x0133);
  assert.equal(reply.name, 'list_folder');
  assert.equal(reply.status, 'ok');
  assert.deepEqual(reply.result, Uint8Array.of(0xa0));
  const [body] = wasm.encodeCollabFrame(
    { kind: 'open', requestId: 5, addonId: 'notes', panelId: 'main', panelEpoch: 7, docId: 'n1', want: 'write' },
    1,
  );
  const golden = bytes('collab_frame_open');
  assert.deepEqual(body.subarray(body.length - golden.length), golden);
  assert.deepEqual(wasm.decodeCollabFrame(bytes('collab_frame_opened')), {
    kind: 'opened',
    requestId: 5,
    handle: 77,
    access: 'read',
  });
  assert.deepEqual(wasm.decodeCollabFrame(bytes('collab_frame_open_refused')), {
    kind: 'open_refused',
    requestId: 5,
    reason: 'handle_limit',
  });
  assert.throws(() => wasm.encodeCollabFrame(wasm.decodeCollabFrame(bytes('collab_frame_opened')), 1));
});

test('RichEditor and DocHistory document keys', { skip }, () => {
  const editor = wasm.decodeComponentCbor(bytes('rich_editor_doc_component'));
  assert.deepEqual(field(editor, 16), {
    kind: 'bound',
    path: [{ kind: 'key', value: '__ui' }, { kind: 'key', value: 'active_tab' }],
  });
  assert.equal(field(editor, 22), 'reissue_doc');
  assert.equal(field(editor, 24), 'create_note');
  const history = wasm.decodeComponentCbor(bytes('doc_history_doc_component'));
  assert.deepEqual(field(history, 3), [{ kind: 'key', value: '__ui' }, { kind: 'key', value: 'doc_handles' }]);
});

test('server reply refusals keep their code and wait', { skip }, () => {
  const expired = wasm.decodeUiPayload(bytes('server_reply_queue_expired'));
  assert.equal(expired.status, 'rejected');
  assert.equal(expired.errorCode, 0x120a);
  assert.equal('result' in expired, false);
  const limited = wasm.decodeUiPayload(bytes('server_reply_rate_limited'));
  assert.equal(limited.status, 'rate_limited');
  assert.equal(limited.retryAfterMs, 750);
});

test('the codec refuses a shell Core would refuse: unshaped persist path, client declarations', { skip }, () => {
  for (const name of [
    'invalid_shell_unshaped_persist',
    'invalid_shell_client_both',
    'invalid_shell_client_no_module',
    'invalid_shell_client_not_exported',
    'invalid_shell_client_bad_name',
    'invalid_shell_client_include_state',
  ]) {
    assert.throws(() => wasm.decodeUiPayload(bytes(name)), name);
  }
});

test('a state patch cannot collapse integer and text keys into the same JS property', { skip }, () => {
  // Set x to the mixed CBOR map {0: "a", "0": "b"}. Both keys would project to "0".
  const patch = Buffer.from('81a20081617801a2000001a200616161306162', 'hex');
  assert.throws(() => wasm.decodeUiPatchOps(patch), /only text keys or only unsigned keys/);
});

test('panel close and read cancellation carry the original intent', { skip }, () => {
  const vector = bytes('panel_close_open_intent');
  const endsWith = (frame, tail) =>
    frame.length >= tail.length && tail.every((b, i) => frame[frame.length - tail.length + i] === b);
  assert.ok(endsWith(wasm.encodeUiPanelClose('notes', 'main', 7n, 12n), vector));
  const absent = wasm.encodeUiPanelClose('notes', 'main', 7n);
  assert.deepEqual(wasm.encodeUiPanelClose('notes', 'main', 7n, null), absent);
  assert.ok(!endsWith(absent, vector));
  const cancel = bytes('cancel_read_payload');
  assert.ok(endsWith(wasm.encodeUiCancelRead('notes', 'main', 7n, 12n), cancel));
  const read = wasm.decodeUiPayload(cancel);
  assert.equal(read.tag, 0x0134);
  assert.equal(BigInt(read.intent), 12n);
});

test('an explicit null is refused where the field type is not Value', { skip }, () => {
  assert.ok(wasm.decodeComponentCbor(bytes('rich_editor_doc_component')));
  assert.throws(() => wasm.decodeComponentCbor(bytes('invalid_rich_editor_null_path')));
});

test('a client-module frame names a 32-byte SHA-256 and carries at most 512 KiB', { skip }, () => {
  const text = (s) => [...(s.length < 24 ? [0x60 + s.length] : [0x78, s.length]), ...Buffer.from(s)];
  const bstr = (n) => (n < 256 ? [0x58, n] : [0x5a, (n >>> 24) & 255, (n >>> 16) & 255, (n >>> 8) & 255, n & 255]);
  const request = (n) => Uint8Array.from([
    0xa1, ...text('AddonClientModuleRequest'),
    0xa2, ...text('addon_id'), ...text('n'), ...text('sha256'), ...bstr(n), ...new Array(n).fill(7),
  ]);
  const chunk = (n) => Uint8Array.from([
    0xa1, ...text('AddonClientModuleChunk'),
    0xa5, ...text('sha256'), ...bstr(32), ...new Array(32).fill(7),
    ...text('offset'), 0x00, ...text('total'), 0x00,
    ...text('data'), ...bstr(n), ...new Array(n).fill(0), ...text('last'), 0xf5,
  ]);
  assert.ok(wasm.decodeMessageBody(request(32)));
  assert.throws(() => wasm.decodeMessageBody(request(31)));
  assert.ok(wasm.decodeMessageBody(chunk(512 * 1024)));
  assert.throws(() => wasm.decodeMessageBody(chunk(512 * 1024 + 1)));
  // `data` must be a byte string: null and text are refused, not read as empty.
  const chunkData = (data) => Uint8Array.from([
    0xa1, ...text('AddonClientModuleChunk'),
    0xa5, ...text('sha256'), ...bstr(32), ...new Array(32).fill(7),
    ...text('offset'), 0x00, ...text('total'), 0x00,
    ...text('data'), ...data, ...text('last'), 0xf5,
  ]);
  assert.throws(() => wasm.decodeMessageBody(chunkData([0xf6])));
  assert.throws(() => wasm.decodeMessageBody(chunkData(text('abc'))));
});
