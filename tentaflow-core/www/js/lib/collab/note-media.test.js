// ===== File: lib/collab/note-media.test.js - note images and markdown tasks go through Core, never to a foreign host =====
// A web image in a note must never be requested by the page (the host would
// learn who reads the note): the editor draws a placeholder, "Load" and "Save
// in note" become `FetchImage` frames to Core, an attachment is read through
// the grant of `ReadAttachment`, and bytes that could run as a page (SVG)
// never become a `blob:` URL. Every browser frame here passes the real wasm
// encoder (its typed decoder is the wire contract), so a misnamed field fails.

import '/js/sdk-runtime/_dom-test-harness.js';
import test from 'node:test';
import assert from 'node:assert/strict';
import { existsSync, readFileSync } from 'node:fs';

import { CollabClient } from './collab-client.js';
import { DocStore } from './doc-store.js';
import { attachmentImage, downloadAttachment, externalImage, saveExternalImage } from './note-media.js';
import { readSource, applySource, insertMarkdown } from './doc-tasks.js';
import { buildSchema } from '/js/lib/editor/schema.js';
import { nodeViews } from '/js/lib/editor/node-views.js';
import { ApiBinary } from '/js/protocol/api-binary-shim.js';

const vendor = await import('/js/vendor/editor/editor-vendor.js');
const { Y, awareness: awarenessLib } = vendor;

const artifact = new URL('../../protocol/wasm_glue_bg.wasm', import.meta.url);
const skip = existsSync(artifact) ? false : 'wasm_glue_bg.wasm is missing: build tentaflow-core to generate the Wasm codec';
const wasm = skip ? null : await import('/js/protocol/wasm_glue.js');
if (!skip) await wasm.default({ module_or_path: readFileSync(artifact) });

const json = {
  bytes: (frame) => new TextEncoder().encode(JSON.stringify(frame, (_k, v) => (v instanceof Uint8Array ? { $u8: Array.from(v) } : v))),
  decode: (bytes) => JSON.parse(new TextDecoder().decode(bytes), (_k, v) => (v && v.$u8 ? Uint8Array.from(v.$u8) : v)),
};

/// A DocStore entry joined to a room whose document `seed` wrote.
function setup(seed = () => {}) {
  const t = {
    sent: [],
    frameCb: null,
    isOpen: () => true,
    send: (body) => t.sent.push(json.decode(body)),
    onFrame: (cb) => { t.frameCb = cb; return () => {}; },
    onLifecycle: () => () => {},
    deliver: (frame) => t.frameCb(json.bytes(frame)),
    // Presence and the version query ride beside the sync; these tests check the sync.
    take: () => t.sent.splice(0).filter((f) => f.kind !== 'presence' && f.kind !== 'list_versions'),
  };
  // The wasm encoder validates every browser frame; the test reads the JSON twin.
  const codec = {
    decode: json.decode,
    encode: (frame, msg) => {
      wasm.encodeCollabFrame(frame, msg);
      return [json.bytes(frame)];
    },
  };
  const client = new CollabClient({ codec, transport: t });
  const store = new DocStore({ client, Y, awarenessLib });
  const entry = store.acquire('notes', 'n1', 7);
  const core = new Y.Doc();
  seed(core);
  t.deliver({
    kind: 'hello', handle: 7, docId: 'n1', access: 'write', clientId: 101, epoch: 0,
    stateVector: Y.encodeStateVector(core), state: Y.encodeStateAsUpdate(core),
  });
  t.take();
  return { t, store, entry };
}

const settle = () => new Promise((resolve) => { setTimeout(resolve, 0); });
const PNG = Uint8Array.from([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a]);
const SVG = new TextEncoder().encode('<svg xmlns="http://www.w3.org/2000/svg"><script>alert(1)</script></svg>');

test('a web image is never requested by the page; load, save and attachment reads go through Core', { skip }, async () => {
  const requested = [];
  const hostFetch = globalThis.fetch;
  globalThis.fetch = (url, init) => {
    if (!String(url).startsWith('file:')) requested.push(String(url));
    return hostFetch(url, init);
  };
  const reads = [];
  const one = ApiBinary.one;
  ApiBinary.one = async (kind, payload) => {
    reads.push([kind, payload]);
    return { availability: 'Local', size: SVG.length, mime: 'image/svg+xml', bytes: SVG };
  };
  const url = 'https://tracker.example/pixel.png';
  const { t, store, entry } = setup((core) => {
    const image = new Y.XmlElement('image');
    image.setAttribute('src', url);
    image.setAttribute('alt', 'Chart');
    core.getXmlFragment('body').insert(0, [image, new Y.XmlElement('paragraph')]);
  });
  const schema = buildSchema(vendor.model);
  const host = document.createElement('div');
  document.body.append(host);
  const view = new vendor.view.EditorView(host, {
    state: vendor.state.EditorState.create({
      schema,
      plugins: [vendor.yPm.ySyncPlugin(entry.ydoc.getXmlFragment('body'))],
    }),
    nodeViews: nodeViews({
      t: (key, vars) => (vars ? `${key} ${JSON.stringify(vars)}` : key),
      editable: () => true,
      media: {
        attachment: (fileId) => attachmentImage(entry, fileId),
        external: (src) => externalImage(entry, src),
        save: (src) => saveExternalImage(entry, src),
      },
      ySync: vendor.yPm.ySyncPluginKey,
    }),
  });
  try {
    await new Promise((resolve) => { setTimeout(resolve, 20); });
    const figure = host.querySelector('figure');
    assert.equal(figure.querySelectorAll('img').length, 0, 'a placeholder, not an <img>');
    assert.match(figure.textContent, /tracker\.example/);

    const [load] = figure.querySelectorAll('tf-button');
    load.dispatchEvent(new Event('click', { bubbles: true }));
    assert.deepEqual(t.take(), [{ kind: 'fetch_image', handle: 7, seq: 1, url, save: false }]);
    t.deliver({ kind: 'fetched_image', handle: 7, seq: 1, mime: 'image/png', data: PNG });
    await settle();
    const img = figure.querySelector('img');
    assert.ok(img && img.getAttribute('src').startsWith('blob:'), 'loaded bytes are shown from a blob: URL');

    // Save in note: Core stores the image, the node points at the attachment,
    // which is read with its grant - and an SVG never becomes a blob: URL.
    figure.querySelector('.tf-rich-editor__image-save').dispatchEvent(new Event('click', { bubbles: true }));
    assert.deepEqual(t.take(), [{ kind: 'fetch_image', handle: 7, seq: 2, url, save: true }]);
    t.deliver({ kind: 'fetched_image', handle: 7, seq: 2, mime: 'image/png', fileId: 'f1' });
    await settle();
    assert.equal(view.state.doc.firstChild.attrs.src, 'att:f1');
    assert.equal(entry.ydoc.getXmlFragment('body').get(0).getAttribute('src'), 'att:f1');
    assert.deepEqual(t.take().filter((f) => f.kind !== 'update'), [{ kind: 'read_attachment', handle: 7, fileId: 'f1' }]);
    t.deliver({ kind: 'attachment', handle: 7, fileId: 'f1', grant: 'g1', expiresMs: 600000 });
    await settle();
    await settle();
    assert.deepEqual(reads, [['addonDocumentFileReadRequest', { grant: 'g1', offset: 0, len: 512 * 1024 }]]);
    const shown = host.querySelector('figure');
    assert.equal(shown.querySelectorAll('img').length, 0, 'SVG bytes are not displayed');
    assert.match(shown.textContent, /rich_editor_image_error_not_displayable/);
    assert.deepEqual(requested, [], 'the page requested nothing itself');
  } finally {
    view.destroy();
    host.remove();
    store.drop(entry);
    globalThis.fetch = hostFetch;
    ApiBinary.one = one;
  }
});

test('a download needs a fresh grant from the active document even if the transfer has already begun', { skip }, async () => {
  const { t, store, entry } = setup();
  const one = ApiBinary.one;
  let canceled = false;
  const calls = [];
  ApiBinary.one = async (kind, payload) => {
    calls.push([kind, payload.grant]);
    canceled = true;
    return { availability: 'Local', bytes: PNG, size: PNG.length * 2, mime: 'application/octet-stream' };
  };
  try {
    const other = downloadAttachment(entry, 'other', () => canceled);
    assert.deepEqual(t.take(), [{ kind: 'read_attachment', handle: 7, fileId: 'other' }]);
    t.deliver({ kind: 'attachment', handle: 7, fileId: 'other' });
    await assert.rejects(other, { code: 'not_found' });
    assert.deepEqual(calls, []);

    const mine = downloadAttachment(entry, 'mine', () => canceled);
    assert.deepEqual(t.take(), [{ kind: 'read_attachment', handle: 7, fileId: 'mine' }]);
    t.deliver({ kind: 'attachment', handle: 7, fileId: 'mine', grant: 'g2', name: 'Report.pdf' });
    await assert.rejects(mine, { code: 'offline' });
    assert.deepEqual(calls, [['addonDocumentFileReadRequest', 'g2']]);
  } finally {
    store.drop(entry);
    ApiBinary.one = one;
  }
});

test('source, write-back and pasted markdown are valid browser frames; Written answers each write by seq', { skip }, async () => {
  const { t, store, entry } = setup();
  try {
    const reading = readSource(entry);
    assert.deepEqual(t.take(), [{ kind: 'get_source', handle: 7 }]);
    const sha256 = new Uint8Array(32).fill(7);
    t.deliver({ kind: 'source', epoch: 0, handle: 7, text: '# Note\n', sha256 });
    const source = await reading;
    assert.equal(source.text, '# Note\n');

    const stale = applySource(entry, '# Note\n\nmore\n', source.sha256);
    const [apply] = t.take();
    assert.equal(apply.kind, 'apply_markdown');
    assert.deepEqual(apply.baseSha256, sha256);
    const written = applySource(entry, 'x\n', source.sha256);
    const [second] = t.take();
    assert.notEqual(second.seq, apply.seq);
    t.deliver({ kind: 'written', handle: 7, seq: second.seq });
    t.deliver({ kind: 'written', handle: 7, seq: apply.seq, error: 'stale' });
    assert.equal(await stale, 'stale');
    assert.equal(await written, 'written');

    const at = Y.encodeRelativePosition(Y.createRelativePositionFromTypeIndex(entry.ydoc.getXmlFragment('body'), 0));
    const inserting = insertMarkdown(entry, '- a\n- b\n', at);
    const [insert] = t.take();
    assert.equal(insert.kind, 'insert_markdown');
    assert.equal(insert.dictated, false);
    assert.deepEqual(insert.at, at);
    t.deliver({ kind: 'written', handle: 7, seq: insert.seq, error: 'rate_limited' });
    assert.equal(await inserting, 'rate_limited');

    const selection = { anchor: at, head: at, seen: Y.encodeStateVector(entry.ydoc) };
    insertMarkdown(entry, '- c\n', at, false, selection);
    const [replacing] = t.take();
    assert.deepEqual([replacing.anchor, replacing.head, replacing.seen], [at, at, selection.seen]);
  } finally {
    store.drop(entry);
  }
});

test('source-mode text Core refused survives closing the note; only an explicit restore moves it to a new base', { skip }, async (ctx) => {
  const { t, store, entry } = setup();
  ctx.mock.timers.enable({ apis: ['setTimeout'] });
  const sha256 = new Uint8Array(32).fill(3);
  entry.editSourceDraft('# Edited\n', sha256, '# Note\n');
  assert.equal(store.hasUnsaved(), true);
  entry.saveSourceDraft();
  const [apply] = t.take();
  assert.equal(apply.kind, 'apply_markdown');
  store.release(entry);
  t.deliver({ kind: 'written', handle: 7, seq: apply.seq, error: 'stale' });
  for (let i = 0; i < 5; i += 1) await Promise.resolve();
  ctx.mock.timers.tick(2000);
  assert.equal(entry.sourceDraft.state, 'refused');
  assert.equal(entry.sourceDraft.text, '# Edited\n');
  assert.equal(store.entries.size, 1, 'a refused draft keeps the note open');
  assert.equal(store.hasUnsaved(), true);
  assert.equal(entry.status, 'unsaved');
  // Opening and leaving source mode again neither rebases nor resends it.
  entry.editSourceDraft('# Edited again\n', new Uint8Array(32).fill(9), '# Note\n');
  entry.saveSourceDraft();
  assert.deepEqual(t.take(), []);
  assert.deepEqual(entry.sourceDraft.base, sha256);
  // Only the explicit restore moves it onto the note as it is now.
  const fresh = new Uint8Array(32).fill(4);
  entry.restoreSourceDraft(fresh, '# Changed by someone\n');
  entry.saveSourceDraft();
  const [again] = t.take();
  assert.equal(again.text, '# Edited\n');
  assert.deepEqual(again.baseSha256, fresh);
  t.deliver({ kind: 'written', handle: 7, seq: again.seq });
  for (let i = 0; i < 5; i += 1) await Promise.resolve();
  assert.equal(store.entries.size, 0);
  assert.equal(store.hasUnsaved(), false);
});

test('typing while the node is down stays possible and reaches Core on the rejoin', { skip }, () => {
  const { t, store, entry } = setup();
  try {
    // A stopping node releases its rooms (`closed: expired`) before the socket drops.
    t.deliver({ kind: 'closed', handle: 7, reason: 'expired' });
    entry.connectionLost();
    assert.equal(entry.status, 'offline');
    assert.equal(entry.editable, true);
    entry.ydoc.getText('title').insert(0, 'offline');
    assert.deepEqual(t.take(), [], 'nothing goes out while offline');
    assert.equal(entry.pending.length, 1);
    store.acquire('notes', 'n1', 8);
    const core = new Y.Doc();
    t.deliver({
      kind: 'hello', handle: 8, docId: 'n1', access: 'write', clientId: 101, epoch: 0,
      stateVector: Y.encodeStateVector(core), state: Y.encodeStateAsUpdate(core),
    });
    const [join, update] = t.take();
    assert.equal(join.kind, 'join');
    assert.equal(update.kind, 'update');
    Y.applyUpdate(core, update.data);
    assert.equal(core.getText('title').toString(), 'offline');
  } finally {
    store.drop(entry);
  }
});
