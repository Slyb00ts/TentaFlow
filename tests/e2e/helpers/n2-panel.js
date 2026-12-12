// =============================================================================
// File: tests/e2e/helpers/n2-panel.js
// Description: Shared helpers of the N2 browser specs (addon-local-ui,
//              addon-collections, addon-workspace, addon-hard-limit): a tap on
//              every WebSocket frame the page sends and receives, decoded
//              afterwards with the dashboard's own codec; opening the
//              sdk-showcase "n2" demo panel; and small statistics.
// Example:
//   await page.addInitScript(installWireTap);
//   await openN2(page, addonId);
//   const mark = await wireMark(page);
//   ... local interaction ...
//   const sent = await sentSince(page, mark);   // decoded request frames
// =============================================================================

const { expect } = require('@playwright/test');

const SHELL = '.addon-app-shell';

// Permissions the n2 panel needs (the plan's P4a list), plus nothing else.
const N2_PERMISSIONS = ['ui', 'sql.read', 'sql.write', 'storage.read', 'storage.write', 'notifications'];

// Runs in the page BEFORE any script (page.addInitScript): wraps the WebSocket
// constructor and `send`, keeping every binary frame with a page timestamp.
// The dashboard's transport is WebSocket (protocol/transport.js: WebTransport
// is opt-in and not served), so this sees the whole binary protocol.
function installWireTap() {
  if (window.__wire) return;
  const toBytes = (data) => {
    if (data instanceof ArrayBuffer) return new Uint8Array(data);
    if (ArrayBuffer.isView(data)) return new Uint8Array(data.buffer, data.byteOffset, data.byteLength);
    return null;
  };
  const wire = { sent: [], recv: [], sockets: [], seq: 0 };
  window.__wire = wire;
  const Orig = window.WebSocket;
  const origSend = Orig.prototype.send;
  Orig.prototype.send = function send(data) {
    const bytes = toBytes(data);
    wire.sent.push({ n: wire.seq++, t: performance.now(), size: bytes ? bytes.length : String(data).length, bytes: bytes ? bytes.slice() : null });
    return origSend.call(this, data);
  };
  class TappedWebSocket extends Orig {
    constructor(...args) {
      super(...args);
      wire.sockets.push(this);
      this.addEventListener('message', (e) => {
        const bytes = toBytes(e.data);
        wire.recv.push({ n: wire.seq++, t: performance.now(), size: bytes ? bytes.length : 0, bytes: bytes ? bytes.slice() : null });
      });
    }
  }
  window.WebSocket = TappedWebSocket;
}

// Position in the tap: frames after it are "since the mark".
async function wireMark(page) {
  return page.evaluate(() => window.__wire.seq);
}

// Decodes tapped frames with n >= mark. `dir` 'sent' | 'recv'. Every frame is
// returned with its outer MessageBody variant; a UiChannelEnvelope also with
// the decoded UI payload (tag, and for a Batch its members).
async function decodedSince(page, mark, dir) {
  return page.evaluate(async ({ mark, dir }) => {
    const { decodeFrame, codecReady } = await import('/js/protocol/codec.js');
    const wasm = await codecReady;
    const out = [];
    const uiPayload = (p) => {
      if (!p) return null;
      const base = {
        tag: p.tag,
        panelId: p.panelId ?? null,
        collectionId: p.collectionId ?? null,
        reset: p.reset ?? null,
        finalChunk: p.finalChunk ?? null,
        baseSeq: p.baseSeq == null ? null : Number(p.baseSeq),
        seq: p.seq == null ? null : Number(p.seq),
        upserts: Array.isArray(p.upserts) ? p.upserts.length : null,
        removes: Array.isArray(p.removes) ? p.removes.length : null,
        upsertIds: Array.isArray(p.upserts) && p.upserts.length <= 32 ? p.upserts.map((u) => u?.id) : null,
        removeIds: Array.isArray(p.removes) && p.removes.length <= 32 ? p.removes : null,
        status: p.status ?? null,
        errorCode: p.errorCode == null ? null : Number(p.errorCode),
        slotId: p.slotId ?? null,
        actionId: p.actionId ?? null,
      };
      if (Array.isArray(p.members)) base.members = p.members.map(uiPayload);
      return base;
    };
    for (const f of window.__wire[dir]) {
      if (f.n < mark || !f.bytes) continue;
      let variant = 'undecodable';
      let ui = null;
      let isHeartbeat = false;
      try {
        const { envelope, body } = decodeFrame(f.bytes);
        variant = body?._variant ?? 'unknown';
        isHeartbeat = envelope.messageKind != null && !body?._variant;
        if (variant === 'UiChannelEnvelope') {
          const env = wasm.decodeUiEnvelope(body.value);
          ui = uiPayload(env.payload);
        } else if (variant === 'UiChannelCbor') {
          // A sent call is a bare UiPayload (encodeUiAction / PanelOpen /
          // PanelClose), not an Envelope. A decode error keeps the variant.
          try { ui = uiPayload(wasm.decodeUiPayload(body.value)); } catch { ui = null; }
        }
      } catch (e) {
        variant = `undecodable: ${String(e && e.message).slice(0, 60)}`;
      }
      out.push({ n: f.n, t: f.t, size: f.size, variant, ui, isHeartbeat });
    }
    return out;
  }, { mark, dir });
}

const sentSince = (page, mark) => decodedSince(page, mark, 'sent');
const recvSince = (page, mark) => decodedSince(page, mark, 'recv');

// Drops the stored bytes of frames already looked at (a 10 000-row reset
// is several hundred KB per open).
async function wireForget(page) {
  await page.evaluate(() => {
    for (const f of window.__wire.sent) f.bytes = null;
    for (const f of window.__wire.recv) f.bytes = null;
  });
}

// Every UI payload in `frames` (Batch members flattened).
function uiPayloads(frames) {
  const out = [];
  for (const f of frames) {
    if (!f.ui) continue;
    if (Array.isArray(f.ui.members)) for (const m of f.ui.members) out.push({ ...m, frameSize: f.size, n: f.n, t: f.t });
    else out.push({ ...f.ui, frameSize: f.size, n: f.n, t: f.t });
  }
  return out;
}

const TAG = {
  PANEL_SHELL: 0x0102,
  SLOT_CONTENT: 0x0110,
  STATE_PATCH: 0x0121,
  COLLECTION_DELTA: 0x0124,
  ACTION_ACK: 0x0131,
};

async function openShowcase(page, addonId) {
  const navItem = page.locator(`.addon-app-nav-item[data-addon-id="${addonId}"]`);
  await expect(navItem).toBeVisible({ timeout: 15_000 });
  await navItem.click();
  await expect(page.locator(`${SHELL}[data-addon="${addonId}"]`)).toBeVisible({ timeout: 15_000 });
  await expect(page.locator(`${SHELL} [data-testid="open-n2-demo"]`)).toBeVisible({ timeout: 15_000 });
}

const byTid = (page, id) => page.locator(`${SHELL} [data-testid="${id}"]`).first();

// Opens the n2 demo from the catalog's Live tab and waits for its shell.
async function openN2(page, addonId) {
  await openShowcase(page, addonId);
  await byTid(page, 'open-n2-demo').click();
  await waitN2(page);
}

async function waitN2(page) {
  await expect(page.locator(`${SHELL}[data-panel="n2"]`)).toBeVisible({ timeout: 15_000 });
  await expect(byTid(page, 'n2-tabs')).toBeVisible({ timeout: 15_000 });
  await expect(byTid(page, 'n2-split')).toBeVisible({ timeout: 15_000 });
}

function percentile(sorted, p) {
  if (!sorted.length) return null;
  return sorted[Math.max(1, Math.ceil((p / 100) * sorted.length)) - 1];
}

function stats(samples) {
  const s = [...samples].sort((a, b) => a - b);
  const r = (v) => (v == null ? null : Math.round(v * 10) / 10);
  return {
    n: s.length,
    p50: r(percentile(s, 50)),
    p95: r(percentile(s, 95)),
    max: r(s[s.length - 1]),
  };
}

module.exports = {
  SHELL,
  N2_PERMISSIONS,
  TAG,
  installWireTap,
  wireMark,
  sentSince,
  recvSince,
  wireForget,
  uiPayloads,
  openShowcase,
  openN2,
  waitN2,
  byTid,
  percentile,
  stats,
};
