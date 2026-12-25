// =============================================================================
// File: tests/e2e/addon-action-budget.spec.js
// Description: Switching, typing and saving budgets of the Notes workspace
//              on the N4 editor (plan docs/robocze/notatki-n4/plan-n4.md C.8,
//              N3 plan A.11) and the log privacy check of N0 (C.9). 2 000 synthetic notes of the admin and
//              10 000 of a second user are written into the addon database of
//              the stopped node, then the workspace is driven as a user and
//              timed from OUTSIDE the app: opening the app, a note from the
//              list, a tab, a character in the editor (key to screen), saving
//              the body, the local filter, the word search, and the purely
//              local interactions (Event Timing against a no-op
//              click, with zero addon frames and zero HTTP requests). A unique
//              marker typed into a note must reach neither the browser console
//              nor the server output. Results go to a JSON file
//              (ADDON_BUDGET_OUT, label ADDON_BUDGET_LABEL) BEFORE any
//              assertion, so a failing run still leaves its numbers. The
//              second test holds the one-frame rule of the addon client code
//              (SPEC docs/robocze/addon-client-server §1.4, §2.9) in Chromium
//              and WebKit: the main-thread work of every local step and of
//              applying what the server sent, at the frame level that the new
//              chrome is painted in the first frame and that no `Action` or
//              `ServerCall` leaves before it, and, as a separate number, the full open of a 10 KB
//              and a 200 KB note (ADDON_FRAME_OUT).
// Example: ADDON_BUDGET_LABEL=run1 \
//          ADDON_BUDGET_OUT=docs/robocze/notatki-n4/budzety-p9-run1.json \
//          npx playwright test --project=addon-action-budget
// =============================================================================

const fs = require('fs');
const path = require('path');
const { test, expect } = require('@playwright/test');
const { BINARY, startBinary, homeForPort, waitForServer, binaryExists } = require('./helpers/spawn');
const { loginAsAdmin } = require('./helpers/auth');
const { installAddonInstance } = require('./helpers/addon-setup');
const { installWireTap, wireMark, sentSince, wireForget } = require('./helpers/n2-panel');
const {
  SHELL, EDITOR, WWW_DIR, NOTES_PERMISSIONS, saveBody, setTitle, waitSaved, noteView, TOKENS, tid, contentBox, stopNode, addonDb,
  userId, seedNotes, waitIndexed, syntheticNotes, syntheticNoteId, percentile,
  DOC_END,
} = require('./helpers/notes-workspace');
const { addonRoute, menuEntry } = require('./helpers/menu');

// -----------------------------------------------------------------------------
// Budgets - N3 plan A.11 tightened by N3a, and N4 plan C.8: a note switch
// p95 <= 20 ms for a typical note (click -> its title and text shown),
// "Zapisano" p95 < 600 ms after the last key, a character in the editor
// on screen under 16 ms (key -> DOM, `char_on_screen`), the word search without a
// regression against N3a. `ENFORCED` are the kinds C.8 enforces; the others
// are recorded. A single round over SANITY_MAX_MS is a broken run.
// -----------------------------------------------------------------------------
const BUDGETS = {
  switch_tab_warm: 20,
  switch_tab_cold: 150,
  open_from_list: 20,
  save_content: 600,
  // The last room update leaving the page -> the editor says "saved" (the
  // room's acknowledgement; recorded).
  save_roundtrip: 50,
  quick_filter: 30,
  fts_search: 20,
  // C.8: a key -> its character in the editor DOM.
  char_on_screen: 16,
  fts_search_10k: 200,
  open_app_warm: 300,
  open_app_cold: 800,
  open_app_10k_warm: 300,
  open_app_10k_cold: 800,
};
const ENFORCED = ['switch_tab_warm', 'switch_tab_cold', 'open_from_list', 'save_content', 'quick_filter', 'fts_search', 'fts_search_10k', 'char_on_screen'];
// The Event Timing of a key is recorded, not enforced: it includes the
// browser's own input-to-next-frame time, and in this launcher (GPU, Metal
// ANGLE) an empty textarea already reports 24-40 ms per key - as does the N3a
// textarea editor (2026-12-15). The C.8 goal is the app's own work,
// `char_on_screen`.
const CHAR_ROUNDS = 60;
const SANITY_MAX_MS = 2000;
const HISTOGRAM_EDGES_MS = [16, 30, 50, 100, 150, 200, 400, 800];
// `local_ui`: no frame over a no-op click. Event Timing rounds durations to
// 8 ms, so the margin absorbs that rounding but not a whole 16.7 ms frame.
const EVENT_TIMING_MARGIN_MS = 8;
const PACE_MS = 300;

const NOTES_ADMIN = 2000;
const NOTES_10K = 10000;
const ITER = {
  open_app_cold: 3, open_app_warm: 5, open_from_list: 40, switch_tab_warm: 40, save_content: 40, fts_search: 20,
  local_cycles: 10, baseline_clicks: 20,
};

const BASE_PORT = 18531;
const USER_10K = { username: 'budzet10k', password: 'Budzet-10k-pass-w0rd' };
const OUT_PATH = path.resolve(path.join(__dirname, '../..'), process.env.ADDON_BUDGET_OUT ?? 'test-results/addon-action-budget.json');
const LABEL = process.env.ADDON_BUDGET_LABEL ?? 'unlabelled';
// The info level is what a node runs with when RUST_LOG is unset, so the
// privacy check sees exactly what a production log would hold.
const SERVER_LOG_LEVEL = 'info';
const FOLDERS = [1, 2, 3].map((k) => ({ id: `folder_${String(k).padStart(32, '0')}`, name: `Folder ${k}`, position: `a${k}` }));

// -----------------------------------------------------------------------------
// One-frame rule (SPEC §2.9): 3 runs of 30 samples after 5 warm-up rounds.
// -----------------------------------------------------------------------------
const FRAME_BUDGET_MS = 16;
const FRAME_RUNS = 3;
const FRAME_SAMPLES = 30;
const FRAME_WARMUP = 5;
const USER_FRAME = { username: 'klatka', password: 'Klatka-pass-w0rd-1' };
const NOTES_FRAME = 2000;
const LONG_NOTES = { '10kb': 10 * 1024, '200kb': 200 * 1024 };
const FRAME_OUT_PATH = path.resolve(path.join(__dirname, '../..'), process.env.ADDON_FRAME_OUT ?? 'test-results/addon-frame-budget.json');

let PORT;
let DB;
let proc;
let addonId;
let seedInfo;
// note id -> { title, content } of every seeded note.
const seeded = new Map();
// kind of LONG_NOTES -> the two notes of that size, opened in turns.
const longNotes = {};
// Every byte the server wrote: a marker logged early must not slip out of a ring buffer.
const serverOutput = [];

function attach(child) {
  child.stdout.on('data', (d) => serverOutput.push(d.toString()));
  child.stderr.on('data', (d) => serverOutput.push(d.toString()));
}

test.beforeAll(async ({ browser }, testInfo) => {
  test.skip(!binaryExists(), 'tentaflow binary not built (target_shared/{release-fast,release,debug})');
  test.setTimeout(600_000);
  PORT = BASE_PORT + testInfo.workerIndex * 2;
  DB = `/tmp/e2e-addon-budget-${PORT}.db`;
  proc = startBinary({ port: PORT, home: homeForPort(PORT), db: DB, rustLog: SERVER_LOG_LEVEL, env: { TENTAFLOW_WWW_DIR: WWW_DIR } });
  attach(proc);
  await waitForServer(PORT);
  const page = await browser.newPage({ ignoreHTTPSErrors: true });
  await loginAsAdmin(page, { port: PORT });
  for (const user of [USER_10K, USER_FRAME]) {
    const created = await page.evaluate(async (u) => {
      const { ApiBinary } = await import('/js/protocol/api-binary-shim.js');
      return ApiBinary.action('iamCreateUserRequest', {
        username: u.username, password: u.password, displayName: `Budzet ${u.username}`, email: '', role: 'administrator', groupIds: [],
      });
    }, user);
    expect(created?.userId, `user not created: ${JSON.stringify(created)}`).toBeTruthy();
  }
  addonId = await installAddonInstance(page, { packageId: 'notes', displayName: 'Notatki Budget E2E', permissions: NOTES_PERMISSIONS });
  await page.close();
  await stopNode(proc);

  const admin = userId(DB, 'admin');
  const big = userId(DB, USER_10K.username);
  const db = addonDb(PORT, addonId);
  const folders = FOLDERS.map((f) => ({ ...f, owner: admin, created: 1795000000 }));
  const notesA = syntheticNotes({ owner: admin, count: NOTES_ADMIN, prefix: 'a', folders });
  const notesB = syntheticNotes({ owner: big, count: NOTES_10K, prefix: 'b' });
  const frameUser = userId(DB, USER_FRAME.username);
  const frameFolders = FOLDERS.map((f, i) => ({ ...f, id: `folder_f${String(i).padStart(31, '0')}`, owner: frameUser, created: 1795000000 }));
  const notesC = syntheticNotes({ owner: frameUser, count: NOTES_FRAME, prefix: 'c', folders: frameFolders });
  Object.entries(LONG_NOTES).forEach(([kind, bytes], k) => {
    longNotes[kind] = [0, 1].map((i) => longNote({
      id: syntheticNoteId('d', k * 2 + i), owner: frameUser, title: `Długa ${kind} ${i}`, bytes, updated: 1797000000 + k * 2 + i,
    }));
  });
  for (const n of [...notesA, ...notesB, ...notesC]) seeded.set(n.id, { title: n.title, content: n.content });
  const t0 = Date.now();
  seedNotes(db, notesA, folders);
  seedNotes(db, notesB);
  seedNotes(db, [...notesC, ...Object.values(longNotes).flat()], frameFolders);
  const seedMs = Date.now() - t0;

  proc = startBinary({ port: PORT, home: homeForPort(PORT), db: DB, keepDb: true, rustLog: SERVER_LOG_LEVEL, env: { TENTAFLOW_WWW_DIR: WWW_DIR } });
  attach(proc);
  await waitForServer(PORT);
  const indexed = await waitIndexed(db, { timeoutMs: 480_000 });
  seedInfo = { notes_admin: NOTES_ADMIN, notes_10k: NOTES_10K, seed_ms: seedMs, tick_catch_up_ms: indexed.waited_ms };
});

test.afterAll(() => stopNode(proc));

// A note of about `bytes` of markdown as people write them: headings, plain
// paragraphs and lists, ending with a line of its own that says the whole
// text is on screen.
function longNote({ id, owner, title, bytes, updated }) {
  const end = `Koniec notatki ${title}`;
  const parts = [];
  let size = 0;
  for (let i = 0; size < bytes; i += 1) {
    const block = [
      `## Rozdział ${i + 1}`,
      `Akapit ${i + 1} opisuje ustalenia projektu, terminy oraz osoby odpowiedzialne za kolejne kroki. `.repeat(4).trim(),
      `- punkt pierwszy rozdziału ${i + 1}\n- punkt drugi z **wyróżnieniem**\n- punkt trzeci`,
    ].join('\n\n');
    parts.push(block);
    size += Buffer.byteLength(block) + 2;
  }
  return { id, owner, title, content: `${parts.join('\n\n')}\n\n${end}`, end, created: updated, updated };
}

// -----------------------------------------------------------------------------
// Statistics
// -----------------------------------------------------------------------------

function summarize(samples) {
  const sorted = [...samples].sort((a, b) => a - b);
  const histogram = {};
  let lower = 0;
  for (const edge of HISTOGRAM_EDGES_MS) {
    histogram[`<${edge}`] = sorted.filter((v) => v >= lower && v < edge).length;
    lower = edge;
  }
  histogram[`>=${lower}`] = sorted.filter((v) => v >= lower).length;
  const round = (v) => (v == null ? null : Math.round(v * 10) / 10);
  return {
    n: sorted.length,
    min: round(sorted[0]),
    p50: round(percentile(sorted, 50)),
    p95: round(percentile(sorted, 95)),
    max: round(sorted[sorted.length - 1]),
    mean: round(sorted.reduce((a, b) => a + b, 0) / (sorted.length || 1)),
    histogram,
  };
}

// -----------------------------------------------------------------------------
// In-page probe. The dashboard's CSP forbids eval, so predicates are named
// here instead of passed as source. Installed again after every reload.
// -----------------------------------------------------------------------------

async function installProbe(page) {
  await page.evaluate(({ shellSel, editorSel }) => {
    const shell = () => document.querySelector(shellSel);
    const byTid = (id) => shell()?.querySelector(`[data-testid="${id}"]`) ?? null;
    const visible = (el) => !!el && el.isConnected && el.getClientRects().length > 0;
    const editor = () => document.querySelector(editorSel);
    const shown = () => {
      const el = editor();
      const title = el?.querySelector('.tf-rich-editor__title-content');
      const body = el?.querySelector('.tf-rich-editor__content');
      if (!visible(title) || !body) return null;
      return { title: title.textContent, content: [...body.children].map((b) => b.textContent).join('\n').trim() };
    };
    const listItems = (id) => {
      const list = byTid(id);
      return list ? [...list.querySelectorAll('.tf-list-item[data-key]')].sort((a, b) => Number(a.dataset.index) - Number(b.dataset.index)) : [];
    };
    const rowcount = () => Number(byTid('ws-note-list')?.getAttribute('aria-rowcount') ?? -1);
    const predicates = {
      // The list counts `n` rows and shows the first of them.
      rowcount: (n) => rowcount() === n && listItems('ws-note-list').length > 0,
      // The editor shows this note: its title and its text.
      editorShows: ({ title, content }) => {
        const s = shown();
        return !!s && s.title === title && s.content === content.trim();
      },
      // The body holds `n` characters (a typed one is on screen).
      bodyLength: (n) => (shown()?.content.length ?? -1) >= n,
      // Filter result: `count` rows, every rendered one carrying token `k`
      // (note i of the seed carries TOKENS[i % 12]).
      filterShows: ({ count, k }) => {
        if (rowcount() !== count) return false;
        const keys = listItems('ws-note-list').map((el) => el.dataset.key);
        return keys.length > 0 && keys.every((key) => Number(key.slice(-5)) % 12 === k);
      },
      // First word-search hit is the note titled `title`.
      ftsFirst: (title) => {
        const first = listItems('ws-fts-list')[0];
        return !!first && visible(first) && first.querySelector('[data-component-id="ws-fts-title"]')?.textContent.trim() === title;
      },
      // The room acknowledged every local update made after `seq`.
      savedAfter: (seq) => {
        const el = editor();
        return !!el?.entry && el.entry.seq > seq && el.entry.pending.length === 0
          && el.querySelector('.tf-rich-editor__save-state')?.dataset.state === 'saved';
      },
    };
    window.__ab = {
      predicates,
      entrySeq: () => editor()?.entry?.seq ?? null,
      // What the predicates read, for a measurement that never ended.
      state: () => ({
        shown: shown(),
        seq: editor()?.entry?.seq ?? null,
        pending: editor()?.entry?.pending?.length ?? null,
        save: editor()?.querySelector('.tf-rich-editor__save-state')?.dataset.state ?? null,
        rowcount: rowcount(),
        editors: document.querySelectorAll('tf-rich-editor').length,
        editorDoc: editor()?.entry?.docId ?? null,
        entry: (({ ready, joined, handle, claimedHandle, awaitingHello, closedReason, status } = editor()?.entry ?? {}) => ({ ready, joined, handle, claimedHandle, awaitingHello, closedReason, status }))(),
        activeTab: byTid('ws-tab-strip')?.querySelector('.tf-list-item[aria-selected="true"]')?.dataset.key ?? null,
        stage: [...(shell()?.querySelectorAll('[data-testid^="ws-"]') ?? [])].filter(visible).map((el) => el.dataset.testid).filter((t) => /stage|empty|pane|editor|note/.test(t)),
      }),
      rowcount,
      // Rows of the note list fully inside the viewport, in list order.
      visibleRows: () => listItems('ws-note-list').filter((el) => {
        const r = el.getBoundingClientRect();
        return r.top >= 0 && r.bottom <= innerHeight && r.height > 0;
      }).map((el) => el.dataset.key),
      // Where the list and its first rows are, for a failed pick.
      listGeometry: () => {
        const list = byTid('ws-note-list');
        const box = (el) => { const r = el.getBoundingClientRect(); return [Math.round(r.top), Math.round(r.bottom)]; };
        return { list: list ? box(list) : null, shown: visible(list), rows: listItems('ws-note-list').slice(0, 3).map(box), innerHeight };
      },
      visibleTabs: () => listItems('ws-tab-strip').filter((el) => {
        const r = el.getBoundingClientRect();
        return r.left >= 0 && r.right <= innerWidth && r.width > 0;
      }).map((el) => el.dataset.key),
      activeTab: () => byTid('ws-tab-strip')?.querySelector('.tf-list-item[aria-selected="true"]')?.dataset.key ?? null,
      // Arms one measurement: t0 is the `eventType` event (capture phase on
      // window, before any app handler; with `last` the LAST such event), t1
      // the first moment after t0 the predicate holds, checked on every DOM
      // mutation plus a 4 ms poll for state in properties.
      arm(kind, arg, eventType, last) {
        const pred = () => predicates[kind](arg);
        if (pred()) throw new Error(`predicate ${kind}(${JSON.stringify(arg)}) already true before the action`);
        const probe = { t0: null, t1: null, early: false };
        const check = () => {
          if (probe.t0 == null || probe.t1 != null) return;
          if (pred()) {
            probe.t1 = performance.now();
            stop();
          }
        };
        const onEvent = () => {
          if (probe.t1 != null) probe.early = true;
          if (probe.t0 == null || last) probe.t0 = performance.now();
          check();
        };
        window.addEventListener(eventType, onEvent, true);
        const observer = new MutationObserver(check);
        observer.observe(document.body, { subtree: true, childList: true, attributes: true, characterData: true });
        const timer = setInterval(check, 4);
        function stop() {
          if (!last) window.removeEventListener(eventType, onEvent, true);
          observer.disconnect();
          clearInterval(timer);
        }
        probe.stop = () => {
          window.removeEventListener(eventType, onEvent, true);
          stop();
        };
        this.current = probe;
      },
      result() {
        const p = this.current;
        return p && p.t0 != null && p.t1 != null ? p.t1 - p.t0 : null;
      },
    };
  }, { shellSel: SHELL, editorSel: EDITOR });
}

// The measurement loop running now, named in a failure.
let phase = 'setup';

async function measure(page, { kind, arg, eventType = 'click', last = false, action }) {
  await page.evaluate(({ kind, arg, eventType, last }) => window.__ab.arm(kind, arg, eventType, last), { kind, arg, eventType, last });
  await action();
  try {
    await page.waitForFunction(() => window.__ab.result() != null, null, { timeout: SANITY_MAX_MS * 5 });
  } catch (e) {
    const state = await page.evaluate(() => window.__ab.state()).catch(() => null);
    const collabLog = serverOutput.join('').split('\n').filter((l) => /collab/i.test(l)).slice(-15).join('\n');
    throw new Error(`[${phase}] ${kind}(${JSON.stringify(arg)}) never held: ${JSON.stringify(state)} (${e.message.split('\n')[0]})\n${collabLog}`);
  } finally {
    await page.evaluate(() => window.__ab.current?.stop());
  }
  const { ms, early } = await page.evaluate(() => ({ ms: window.__ab.result(), early: window.__ab.current.early }));
  if (early) throw new Error(`${kind}: the result showed before the last ${eventType}`);
  return ms;
}

// Waits for the editor to show `note` (its title and text); a failure names
// what the editor holds and the last collab lines of the server.
async function waitShows(page, note) {
  try {
    await page.waitForFunction((arg) => window.__ab.predicates.editorShows(arg), note, { timeout: 20_000 });
  } catch (e) {
    const state = await page.evaluate(() => window.__ab.state()).catch(() => null);
    const collabLog = serverOutput.join('').split('\n').filter((l) => /collab/i.test(l)).slice(-15).join('\n');
    throw new Error(`[${phase}] the editor never showed "${note.title}": ${JSON.stringify(state)}\n${collabLog}`);
  }
}

const navItem = (page) => menuEntry(page, addonRoute(addonId));
const listRowLoc = (page, id) => page.locator(`${SHELL} [data-testid="ws-note-list"] .tf-list-item[data-key="${id}"]`);
const tabLabel = (page, id) => page.locator(`${SHELL} [data-testid="ws-tab-strip"] .tf-list-item[data-key="${id}"] [data-testid="ws-tab-label"]`);
const otherScreen = (page) => menuEntry(page, 'chat');

// open_app: from the click on the app in the sidebar to the list counting
// every note (the first interaction the user came for). The probe lives on
// window, the app's shell is created by the click.
async function measureOpenApp(page, count) {
  await page.evaluate((n) => {
    const p = { t0: null, t1: null };
    window.__openApp = p;
    const done = () => {
      const list = document.querySelector('.addon-app-shell [data-testid="ws-note-list"]');
      return !!list && Number(list.getAttribute('aria-rowcount')) === n && list.querySelector('.tf-list-item[data-key]') != null;
    };
    const check = () => {
      if (p.t0 != null && p.t1 == null && done()) {
        p.t1 = performance.now();
        obs.disconnect();
        clearInterval(timer);
      }
    };
    window.addEventListener('click', () => { if (p.t0 == null) p.t0 = performance.now(); }, { capture: true, once: true });
    const obs = new MutationObserver(check);
    obs.observe(document.body, { subtree: true, childList: true, attributes: true });
    const timer = setInterval(check, 4);
  }, count);
  await navItem(page).click();
  await page.waitForFunction(() => window.__openApp.t1 != null, null, { timeout: 30_000 });
  return page.evaluate(() => window.__openApp.t1 - window.__openApp.t0);
}

async function leaveApp(page) {
  await otherScreen(page).click();
  await expect(page.locator(`${SHELL} [data-testid="ws-note-list"]`)).toBeHidden();
}

async function openAppSamples(page, count) {
  const cold = [];
  const warm = [];
  for (let k = 0; k < ITER.open_app_cold; k += 1) {
    // A reload (from another screen, so the app does not open by itself)
    // drops every collection the page kept: the next open is cold.
    if (k > 0) {
      await leaveApp(page);
      await page.reload();
    } else {
      await otherScreen(page).click();
    }
    await expect(navItem(page)).toBeVisible({ timeout: 15_000 });
    cold.push(await measureOpenApp(page, count));
    for (let w = 0; w < (k === 0 ? ITER.open_app_warm : 0); w += 1) {
      await leaveApp(page);
      warm.push(await measureOpenApp(page, count));
    }
  }
  await installProbe(page);
  return { cold, warm };
}

// Word search: Enter in the box -> the expected note first among the hits.
async function ftsSamples(page, prefix, range) {
  phase = `fts_${prefix}`;
  await tid(page, 'ws-tab-search').click();
  await expect(tid(page, 'ws-search-pane')).toBeVisible();
  await tid(page, 'ws-search-words').click();
  const box = page.locator(`${SHELL} [data-testid="ws-fts-box"] input`);
  await expect(box).toBeVisible();
  const out = [];
  for (let k = 0; k < ITER.fts_search; k += 1) {
    // Four-digit numbers: each is a token of exactly one note's title.
    const i = range[0] + ((k * 389) % (range[1] - range[0]));
    const title = seeded.get(syntheticNoteId(prefix, i)).title;
    await box.fill(String(i));
    out.push(await measure(page, { kind: 'ftsFirst', arg: title, eventType: 'keydown', action: () => box.press('Enter') }));
  }
  return out;
}

// Event Timing (see addon-local-ui.spec.js): max duration per interaction,
// entries under 16 ms are not reported.
async function startEventTiming(page) {
  await page.evaluate(() => {
    window.__et = new Map();
    window.__etObserver = new PerformanceObserver((list) => {
      for (const e of list.getEntries()) {
        if (!e.interactionId) continue;
        const prev = window.__et.get(e.interactionId);
        if (!prev || e.duration > prev.duration) {
          const t = e.target && e.target.closest ? e.target.closest('[data-testid],[data-component-id],.tf-tree__row') : null;
          window.__et.set(e.interactionId, {
            name: e.name, duration: e.duration,
            target: String(t ? (t.dataset?.testid || t.dataset?.componentId || t.className) : e.target?.tagName).slice(0, 40),
          });
        }
      }
    });
    window.__etObserver.observe({ type: 'event', durationThreshold: 16, buffered: false });
    window.__etCount = 0;
    if (!window.__etCounting) {
      window.__etCounting = true;
      const count = () => { window.__etCount += 1; };
      window.addEventListener('pointerup', count, true);
      window.addEventListener('keyup', count, true);
    }
  });
}

async function readEventTiming(page) {
  return page.evaluate(() => {
    window.__etObserver.takeRecords().forEach(() => {});
    window.__etObserver.disconnect();
    return { interactions: window.__etCount, slow: [...window.__et.values()] };
  });
}

function eventTimingP95(interactions, durations) {
  const under = Math.max(0, interactions - durations.length);
  const all = [...Array(under).fill(0), ...durations].sort((a, b) => a - b);
  return all.length ? all[Math.max(1, Math.ceil(0.95 * all.length)) - 1] : null;
}

// Runs in the page before any script, after installWireTap: marks the frames
// that the y-protocols Awareness check timer sends. Every 15 s it renews the
// local presence (the room drops a participant after 30 s), so a keepalive
// can land in any window of the local_ui round without an interaction causing
// it. A timer whose callback renews the local state is tagged, the tag follows
// the timeouts scheduled from inside it (PresenceBridge coalesces through
// setTimeout), and a frame sent while it holds gets its wire number recorded.
// Presence an interaction triggers carries no tag and still counts.
function tagAwarenessKeepalive() {
  if (window.__awarenessKeepalive) return;
  const tagged = new Set();
  window.__awarenessKeepalive = tagged;
  let driven = false;
  const carry = (fn) => function carried(...args) {
    const prev = driven;
    driven = true;
    try { return fn.apply(this, args); } finally { driven = prev; }
  };
  const origInterval = window.setInterval;
  window.setInterval = function setInterval(fn, ...rest) {
    const renews = typeof fn === 'function' && /getLocalState\(\)/.test(String(fn)) && /setLocalState\(/.test(String(fn));
    return origInterval.call(this, renews ? carry(fn) : fn, ...rest);
  };
  const origTimeout = window.setTimeout;
  window.setTimeout = function setTimeout(fn, ...rest) {
    return origTimeout.call(this, driven && typeof fn === 'function' ? carry(fn) : fn, ...rest);
  };
  const tappedSend = window.WebSocket.prototype.send;
  window.WebSocket.prototype.send = function send(data) {
    if (driven && window.__wire) tagged.add(window.__wire.seq);
    return tappedSend.call(this, data);
  };
}

const NAV_COUNT_VARIANTS = new Set([
  'ServiceBody.ReqList', 'MeshNodeListRequest', 'ClusterListRequest', 'AddonsListRequest', 'IamBody.ReqListUsers',
]);

// -----------------------------------------------------------------------------
// Privacy scanning
// -----------------------------------------------------------------------------

async function consoleArgHasMarker(handle, marker) {
  return handle.evaluate((value, needle) => {
    const seen = new WeakSet();
    const decoder = new TextDecoder('utf-8', { fatal: false });
    const visit = (v, depth) => {
      if (v == null || depth > 12) return false;
      if (typeof v === 'string') return v.includes(needle);
      if (typeof v !== 'object' && typeof v !== 'function') return String(v).includes(needle);
      if (seen.has(v)) return false;
      seen.add(v);
      if (ArrayBuffer.isView(v)) return decoder.decode(v).includes(needle);
      if (v instanceof ArrayBuffer) return decoder.decode(new Uint8Array(v)).includes(needle);
      if (v instanceof Map) {
        for (const [k, val] of v) if (visit(k, depth + 1) || visit(val, depth + 1)) return true;
        return false;
      }
      if (v instanceof Node) return (v.outerHTML ?? v.textContent ?? '').includes(needle);
      for (const key of Object.keys(v)) {
        if (key.includes(needle) || visit(v[key], depth + 1)) return true;
      }
      return false;
    };
    try { return visit(value, 0); } catch { return false; }
  }, marker).catch(() => false);
}

function excerpt(raw, marker) {
  const text = raw.replace(/\x1b\[[0-9;]*m/g, '');
  const at = text.indexOf(marker);
  return text.slice(Math.max(0, at - 160), at + marker.length + 80).replace(/\s+/g, ' ').trim();
}

// -----------------------------------------------------------------------------
// The run
// -----------------------------------------------------------------------------

test.describe('Notes workspace on the N4 editor - budgets (C.8) and log privacy (C.9)', () => {
  test.use({ viewport: { width: 1440, height: 1000 } });

  test('2 000 / 10 000 notes: switching, saving, filtering and searching within budget; no note text in logs', async ({ page, browser }) => {
    test.setTimeout(1_200_000);
    const marker = `PRIVMARK${Date.now().toString(36)}${Math.random().toString(36).slice(2, 8)}`;
    const consoleHits = [];
    const consoleScans = [];
    page.on('console', (msg) => {
      const text = msg.text();
      if (text.includes(marker)) consoleHits.push(`[${msg.type()}] ${excerpt(text, marker)}`);
      consoleScans.push((async () => {
        for (const arg of msg.args()) {
          if (await consoleArgHasMarker(arg, marker)) {
            if (!text.includes(marker)) consoleHits.push(`[${msg.type()}] (in argument object) ${text.slice(0, 200)}`);
            return;
          }
        }
      })());
    });
    await page.addInitScript(installWireTap);
    await page.addInitScript(tagAwarenessKeepalive);
    // A control that is missing fails in seconds, not at the test timeout.
    page.setDefaultTimeout(15_000);
    const db = addonDb(PORT, addonId);
    const samples = {};
    const notes = {};

    // ----- open_app (2 000) -----
    await loginAsAdmin(page, { port: PORT });
    const app = await openAppSamples(page, NOTES_ADMIN);
    samples.open_app_cold = app.cold;
    samples.open_app_warm = app.warm;

    // ----- open_from_list: a row in view -> its note in the editor -----
    samples.open_from_list = [];
    phase = 'open_from_list';
    for (let k = 0; k < ITER.open_from_list; k += 1) {
      const rows = await page.evaluate(() => window.__ab.visibleRows());
      const active = await page.evaluate(() => window.__ab.activeTab());
      const pick = rows.filter((id) => id !== active)[k % (rows.length - 1)];
      samples.open_from_list.push(await measure(page, {
        kind: 'editorShows', arg: seeded.get(pick), action: () => listRowLoc(page, pick).click(),
      }));
    }

    // A row click replaces the active note tab; a middle click opens the
    // note in a tab of its own, which the tab switches below need.
    phase = 'open_tabs';
    {
      const active = await page.evaluate(() => window.__ab.activeTab());
      const rows = (await page.evaluate(() => window.__ab.visibleRows())).filter((id) => id !== active);
      for (const id of rows.slice(0, 4)) {
        await listRowLoc(page, id).click({ button: 'middle' });
        await waitShows(page, seeded.get(id));
      }
    }

    // ----- switch_tab, warm: tabs opened in this page -----
    samples.switch_tab_warm = [];
    phase = 'switch_tab_warm';
    const tabs = await page.evaluate(() => window.__ab.visibleTabs());
    expect(tabs.length, 'too few tabs in view').toBeGreaterThan(2);
    for (let k = 0; k < ITER.switch_tab_warm; k += 1) {
      const active = await page.evaluate(() => window.__ab.activeTab());
      const pick = tabs.filter((id) => id !== active)[k % (tabs.length - 1)];
      samples.switch_tab_warm.push(await measure(page, {
        kind: 'editorShows', arg: seeded.get(pick), action: () => tabLabel(page, pick).click(),
      }));
    }

    // ----- switch_tab, cold: the first activation of each tab after a reload -----
    await page.waitForTimeout(600);
    await page.reload();
    await expect(tid(page, 'ws-new-note')).toBeVisible({ timeout: 20_000 });
    await installProbe(page);
    phase = 'reload';
    const restored = await page.evaluate(() => window.__ab.activeTab());
    await waitShows(page, seeded.get(restored));
    samples.switch_tab_cold = [];
    phase = 'switch_tab_cold';
    for (const pick of (await page.evaluate(() => window.__ab.visibleTabs())).filter((id) => id !== restored)) {
      samples.switch_tab_cold.push(await measure(page, {
        kind: 'editorShows', arg: seeded.get(pick), action: () => tabLabel(page, pick).click(),
      }));
    }

    // ----- quick_filter: one keystroke in the list filter -> the list -----
    samples.quick_filter = [];
    phase = 'quick_filter';
    const filter = page.locator(`${SHELL} [data-testid="ws-filter"] input`);
    await filter.fill('kwa');
    await page.waitForFunction((n) => window.__ab.predicates.rowcount(n), NOTES_ADMIN);
    for (let k = 0; k < TOKENS.length; k += 1) {
      const count = Array.from({ length: NOTES_ADMIN }, (_, i) => i).filter((i) => i % 12 === k).length;
      samples.quick_filter.push(await measure(page, {
        kind: 'filterShows', arg: { count, k }, eventType: 'input', action: () => filter.press(TOKENS[k][3]),
      }));
      samples.quick_filter.push(await measure(page, {
        kind: 'rowcount', arg: NOTES_ADMIN, eventType: 'input', action: () => filter.press('Backspace'),
      }));
    }
    await filter.fill('');
    await page.waitForFunction((n) => window.__ab.predicates.rowcount(n), NOTES_ADMIN);

    // ----- fts_search (2 000) -----
    samples.fts_search = await ftsSamples(page, 'a', [1000, 2000]);

    // Every room update the page sends, with its page time (save_roundtrip).
    await page.evaluate(async () => {
      const store = await (await import('/js/lib/collab/doc-store.js')).docStore();
      const send = store.client.send.bind(store.client);
      window.__updates = [];
      store.client.send = (f) => {
        if (f.kind === 'update') window.__updates.push(performance.now());
        return send(f);
      };
    });

    // ----- save_content: last keystroke -> "saved", then the materialized row -----
    phase = 'save_content';
    samples.save_content = [];
    samples.save_roundtrip = [];
    const saveChecks = [];
    // A saved note moves to the top of the list (sorted by last change), so
    // the rows in view are reused; only the open note is never picked.
    for (let k = 0; k < ITER.save_content; k += 1) {
      const active = await page.evaluate(() => window.__ab.activeTab());
      const pick = (await page.evaluate(() => window.__ab.visibleRows())).find((id) => id !== active);
      expect(pick, `no list row in view: ${JSON.stringify(await page.evaluate(() => window.__ab.listGeometry()))}`).toBeDefined();
      await listRowLoc(page, pick).click();
      await waitShows(page, seeded.get(pick));
      await waitSaved(page);
      await contentBox(page).click();
      await page.keyboard.press(DOC_END);
      const added = `z${k}`;
      const seq = await page.evaluate(() => window.__ab.entrySeq());
      samples.save_content.push(await measure(page, {
        kind: 'savedAfter', arg: seq, eventType: 'input', last: true,
        action: () => page.keyboard.type(added, { delay: 25 }),
      }));
      // Round trip without the typing: the last room update the page sent
      // before "saved", to "saved" (both page clocks).
      const { shownAt, updates } = await page.evaluate(() => ({ shownAt: window.__ab.current.t1, updates: window.__updates.splice(0) }));
      const sentBefore = updates.filter((t) => t <= shownAt);
      expect(sentBefore.length, 'typing sent no room update before "saved"').toBeGreaterThan(0);
      samples.save_roundtrip.push(shownAt - sentBefore[sentBefore.length - 1]);
      saveChecks.push({ pick });
      seeded.set(pick, { ...seeded.get(pick), content: `${seeded.get(pick).content.trim()}${added}` });
    }
    // The materialization follows the room after 2 s of quiet; checked
    // without throwing, the report is written first. Picks alternate between
    // the notes at the top of the list, so a note saved again holds its
    // later body: each save is checked against its note's final body.
    const stored = () => saveChecks.map((c) => noteView(db, c.pick)?.content.trim() === seeded.get(c.pick).content);
    for (let waited = 0; waited < 30_000 && !stored().every(Boolean); waited += 500) await page.waitForTimeout(500);
    const saveStored = stored();

    // ----- char_input: one character in the editor, Event Timing -----
    phase = 'char_input';
    await contentBox(page).click();
    await page.keyboard.press(DOC_END);
    await startEventTiming(page);
    const charFrames = [];
    for (let k = 0; k < CHAR_ROUNDS; k += 1) {
      const before = await page.evaluate((sel) => [...document.querySelector(`${sel} .tf-rich-editor__content`).children].map((b) => b.textContent).join('\n').trim().length, EDITOR);
      charFrames.push(await measure(page, { kind: 'bodyLength', arg: before + 1, eventType: 'keydown', action: () => page.keyboard.press('abcde'[k % 5]) }));
      await page.waitForTimeout(60);
    }
    const charEt = await readEventTiming(page);
    const charP95 = eventTimingP95(charEt.interactions, charEt.slow.map((e) => e.duration));
    samples.char_on_screen = charFrames;
    await waitSaved(page);
    // The typed letters are part of that note now.
    const typedIn = await page.evaluate(() => window.__ab.activeTab());
    seeded.set(typedIn, { ...seeded.get(typedIn), content: (await page.evaluate(() => window.__ab.state().shown.content)) });

    // ----- local_ui: Event Timing, 0 addon frames, 0 HTTP requests -----
    await wireForget(page);
    const noOp = page.locator(`${SHELL} [data-component-id="ws-views-title"]`);
    const hoverFrom = tid(page, 'ws-toggle-ctx');
    await startEventTiming(page);
    for (let k = 0; k < ITER.baseline_clicks; k += 1) {
      await hoverFrom.hover();
      await page.waitForTimeout(PACE_MS);
      await noOp.click();
      await page.waitForTimeout(PACE_MS);
    }
    const baseline = await readEventTiming(page);
    const requests = [];
    page.on('request', (r) => requests.push(`${r.method()} ${r.url()}`));
    // Going from the note to the search tab gives the note's document back to
    // Core: one frame nobody waits for, counted on its own.
    await page.evaluate(async () => {
      const { CollabClient } = await import('/js/lib/collab/collab-client.js');
      window.__leaveFrames = [];
      const { leave } = CollabClient.prototype;
      CollabClient.prototype.leave = function counted(handle) {
        window.__leaveFrames.push(window.__wire.seq);
        leave.call(this, handle);
      };
    });
    const mark = await wireMark(page);
    await startEventTiming(page);
    const folderRow = (name) => tid(page, 'ws-folder-tree').locator('.tf-tree__row').filter({ hasText: name });
    const steps = [
      () => tid(page, 'ws-toggle-ctx').click(), () => tid(page, 'ws-toggle-ctx').click(),
      () => tid(page, 'ws-toggle-side').click(), () => tid(page, 'ws-toggle-side').click(),
      () => folderRow(FOLDERS[0].name).click(), () => folderRow(FOLDERS[1].name).click(),
      () => tid(page, 'ws-views-nav').locator('[data-item-id="pinned"]').click(),
      () => tid(page, 'ws-views-nav').locator('[data-item-id="all"]').click(),
      () => tid(page, 'ws-tab-search').click(),
    ];
    // A step that cannot run (a control the layout no longer shows) ends the
    // local round; the error goes into the report instead of losing it.
    let localError = null;
    try {
      for (let c = 0; c < ITER.local_cycles; c += 1) {
        for (const step of steps) {
          await step();
          await page.waitForTimeout(PACE_MS);
        }
      }
    } catch (e) {
      localError = e.message.split('\n').slice(0, 3).join(' ');
    }
    const et = await readEventTiming(page);
    await page.waitForTimeout(500);
    const sent = await sentSince(page, mark);
    const addonFrames = sent.filter((f) => f.variant === 'UiChannelCbor');
    const keepalive = new Set(await page.evaluate(() => [...window.__awarenessKeepalive]));
    const keepaliveFrames = sent.filter((f) => f.variant === 'CollabCbor' && keepalive.has(f.n));
    const leaves = new Set(await page.evaluate(() => window.__leaveFrames));
    const leaveFrames = sent.filter((f) => f.variant === 'CollabCbor' && leaves.has(f.n));
    const otherFrames = sent.filter((f) => !/heartbeat/i.test(f.variant) && !NAV_COUNT_VARIANTS.has(f.variant)
      && f.variant !== 'UiChannelCbor' && !keepaliveFrames.includes(f) && !leaveFrames.includes(f));
    const ownRequests = requests.filter((r) => r.includes(`127.0.0.1:${PORT}`));
    const localP95 = eventTimingP95(et.interactions, et.slow.map((e) => e.duration));
    const baseP95 = eventTimingP95(baseline.interactions, baseline.slow.map((e) => e.duration));
    const renderer = await page.evaluate(() => {
      const gl = document.createElement('canvas').getContext('webgl');
      const ext = gl && gl.getExtension('WEBGL_debug_renderer_info');
      return ext ? gl.getParameter(ext.UNMASKED_RENDERER_WEBGL) : null;
    });

    // ----- privacy: the marker in a title and a body, saved as a user saves -----
    const privacyNote = (await page.evaluate(() => window.__ab.visibleRows()))[0];
    await listRowLoc(page, privacyNote).click();
    await waitShows(page, seeded.get(privacyNote));
    await setTitle(page, `${marker} tytul`);
    await saveBody(page, `${marker} tresc notatki, ktora nie moze trafic do logow.`);
    await expect.poll(() => { const v = noteView(db, privacyNote); return v && { title: v.title, content: v.content.trim() }; }, { timeout: 30_000 })
      .toEqual({ title: `${marker} tytul`, content: `${marker} tresc notatki, ktora nie moze trafic do logow.` });

    // ----- 10 000 notes of the second user -----
    const ctx10k = await browser.newContext({ ignoreHTTPSErrors: true, viewport: { width: 1440, height: 1000 } });
    const page10k = await ctx10k.newPage();
    await loginAsAdmin(page10k, { port: PORT, username: USER_10K.username, password: USER_10K.password });
    const app10k = await openAppSamples(page10k, NOTES_10K);
    samples.open_app_10k_cold = app10k.cold;
    samples.open_app_10k_warm = app10k.warm;
    samples.fts_search_10k = await ftsSamples(page10k, 'b', [1000, 10000]);
    await ctx10k.close();

    // The server log is a pipe: drain, then read.
    await page.waitForTimeout(1500);
    await Promise.all(consoleScans);
    const serverHits = serverOutput.join('').split('\n').filter((l) => l.includes(marker)).map((l) => excerpt(l, marker));
    const uniqueConsoleHits = [...new Set(consoleHits)];

    const summary = Object.fromEntries(Object.entries(samples).map(([k, v]) => [k, {
      ...summarize(v), target_p95_ms: BUDGETS[k] ?? null, enforced: ENFORCED.includes(k),
    }]));
    let binaryMtime = null;
    try { binaryMtime = fs.statSync(BINARY).mtime.toISOString(); } catch { /* recorded as null */ }
    const report = {
      label: LABEL,
      generated_at: new Date().toISOString(),
      binary: { path: path.relative(path.join(__dirname, '../..'), BINARY), mtime: binaryMtime },
      seed: seedInfo,
      method: 'Playwright, Chromium (channel chromium, GPU). t0 = user event in capture phase on window '
        + '(click; keydown Enter for fts; input for the filter; the LAST input for save_content; the last room update sent for '
        + 'save_roundtrip; keydown for char_on_screen); t1 = first moment the '
        + 'DOM shows the result (MutationObserver + 4 ms poll): open/switch = title and text of the note in the editor, '
        + 'save = the room acknowledged every update ("saved"). save_content additionally reads note_view. '
        + 'char_input = Event Timing p95 of single keys typed into the body (recorded, not enforced). '
        + 'Server RUST_LOG=' + SERVER_LOG_LEVEL + '.',
      budgets_ref: 'docs/robocze/notatki-n3/plan-n3.md A.11',
      actions: summary,
      samples_ms: Object.fromEntries(Object.entries(samples).map(([k, v]) => [k, v.map((x) => Math.round(x * 10) / 10)])),
      save_content_rows_stored: saveStored,
      char_input: { event_timing_p95_ms: charP95, interactions: charEt.interactions, over_16ms: charEt.slow.map((e) => Math.round(e.duration)), enforced: false },
      local_ui: {
        renderer,
        interactions: et.interactions,
        event_timing_p95_ms: localP95,
        baseline_p95_ms: baseP95,
        margin_ms: EVENT_TIMING_MARGIN_MS,
        over_16ms: et.slow.map((e) => ({ ...e, duration: Math.round(e.duration) })),
        baseline_over_16ms: baseline.slow.map((e) => Math.round(e.duration)),
        addon_frames: addonFrames.length,
        other_frames: otherFrames.map((f) => f.variant),
        awareness_keepalive_frames: keepaliveFrames.length,
        document_leave_frames: leaveFrames.length,
        http_requests: ownRequests,
        error: localError,
      },
      privacy: {
        console: { pass: uniqueConsoleHits.length === 0, hits: uniqueConsoleHits.length, evidence: uniqueConsoleHits.slice(0, 5) },
        server_log: { pass: serverHits.length === 0, hits: serverHits.length, evidence: serverHits.slice(0, 5) },
      },
    };
    fs.mkdirSync(path.dirname(OUT_PATH), { recursive: true });
    fs.writeFileSync(OUT_PATH, JSON.stringify(report, null, 2) + '\n');
    console.log(`[addon-action-budget] ${LABEL}: wrote ${OUT_PATH}\n${JSON.stringify(report.actions, null, 2)}\n${JSON.stringify(report.local_ui)}\n${JSON.stringify({ char_input: report.char_input, privacy: report.privacy, save_not_materialized: saveChecks.filter((c, i) => !saveStored[i]).slice(0, 3).map((c) => ({ pick: c.pick, expected_tail: seeded.get(c.pick).content.slice(-30), stored_tail: (noteView(db, c.pick)?.content ?? '').trim().slice(-30) })) })}`);

    // Assertions come only after the report is on disk.
    expect.soft(uniqueConsoleHits, 'note text reached the browser console').toEqual([]);
    expect.soft(serverHits, 'note text reached the server output').toEqual([]);
    expect.soft(saveStored.every(Boolean), `a saved body is not what the materialization holds: ${JSON.stringify(saveStored)}`).toBe(true);
    expect.soft(localError, 'the local interactions could not run').toBeNull();
    expect.soft(addonFrames.length, 'local interactions sent addon frames').toBe(0);
    expect.soft(otherFrames.map((f) => f.variant), 'local interactions sent other frames').toEqual([]);
    expect.soft(leaveFrames.length, 'leaving the note gives its document back once').toBe(1);
    expect.soft(ownRequests, 'local interactions made HTTP requests').toEqual([]);
    expect.soft(localP95 ?? 0, `local_ui Event Timing p95 over baseline ${baseP95} + ${EVENT_TIMING_MARGIN_MS}`)
      .toBeLessThanOrEqual((baseP95 ?? 0) + EVENT_TIMING_MARGIN_MS);
    for (const [kind, values] of Object.entries(samples)) {
      expect.soft(values.length, `${kind}: no measurement`).toBeGreaterThan(0);
      expect.soft(Math.max(...values), `${kind}: a round over the sanity cap`).toBeLessThan(SANITY_MAX_MS);
      if (ENFORCED.includes(kind)) expect.soft(summary[kind].p95, `${kind}: p95 over budget`).toBeLessThan(BUDGETS[kind]);
    }
  });
});

// -----------------------------------------------------------------------------
// One-frame rule
// -----------------------------------------------------------------------------

// The work of one step on the main thread: the task of the event that started
// it (microtasks included) plus the frame that shows its result (frame
// callbacks, style, layout, paint). The wait for that frame is not work, so it
// is not in the number. The page sees both ends through posted messages: one
// posted from a task runs after the task, one posted from a frame callback runs
// after the frame was rendered; what socket messages took in between is not the
// step's and is subtracted. That is the number WebKit gives. Chromium holds
// posted messages back after an input event until the next frame, so there the
// page would count the wait as work; the number comes from a trace instead
// (`busyTrace`), between the marks the probe leaves.
async function installFrameProbe(page) {
  await page.evaluate(async ({ shellSel, editorSel }) => {
    const { DocEntry } = await import('/js/lib/collab/doc-store.js');
    const { CollabClient } = await import('/js/lib/collab/collab-client.js');
    const { BinaryWsClient } = await import('/js/protocol/binary-ws-client.js');
    const now = () => performance.now();
    const afterThis = (fn) => {
      const ch = new MessageChannel();
      ch.port1.onmessage = () => { ch.port1.close(); fn(now()); };
      ch.port2.postMessage(0);
    };
    const tidEl = (id) => document.querySelector(`${shellSel} [data-testid="${id}"], [data-testid="${id}"]`);
    const editor = () => document.querySelector(editorSel);
    const titleShown = () => editor()?.querySelector('.tf-rich-editor__title-content')?.textContent ?? null;
    const body = () => editor()?.querySelector('.tf-rich-editor__content') ?? null;
    const shows = {
      // The new note's title stands in the editor, its tab is the active one
      // and the previous note's text is gone.
      noteChrome: ({ id, title, gone }) => titleShown() === title && !(body()?.textContent ?? '').includes(gone)
        && tidEl('ws-tab-strip')?.querySelector('.tf-list-item[aria-selected="true"]')?.dataset.key === id,
      dialog: () => tidEl('ws-dialog-modal')?.hasAttribute('open') && !!tidEl('ws-dlg-submit')?.getClientRects().length,
    };
    const mark = (seq, end) => performance.mark(`tf-frame:${seq}:${end}`);
    const frame = {
      step: null,
      open: null,
      seq: 0,
      // Time all socket messages of the page took so far.
      socket: 0,
      // Armed before the click of one local step.
      arm(kind, arg) {
        if (shows[kind](arg)) throw new Error(`${kind} already shown before the step`);
        const step = { seq: (this.seq += 1), t0: null, work: 0, frames: 0, painted: false, chrome: () => shows[kind](arg), sends: [] };
        this.step = step;
        window.addEventListener('click', () => {
          step.wireStart = window.__wire.seq;
          step.t0 = now();
          mark(step.seq, 'start');
          let end = step.t0;
          let socket = frame.socket;
          const add = (start, t) => {
            step.work += t - Math.max(start, end) - (frame.socket - socket);
            end = t;
            socket = frame.socket;
          };
          afterThis((t) => add(step.t0, t));
          const onFrame = () => {
            const start = now();
            // Messages before this frame are outside the span it opens.
            if (start > end) socket = frame.socket;
            step.frames += 1;
            const shown = step.chrome();
            afterThis((t) => {
              add(start, t);
              if (shown) {
                mark(step.seq, 'end');
                step.painted = true;
              } else requestAnimationFrame(onFrame);
            });
          };
          requestAnimationFrame(onFrame);
        }, { capture: true, once: true });
      },
      // Armed before the click that opens a note from the list: what applying
      // its document costs, and the time until the text `end` is painted. The
      // cost is the decoding and applying of the frames that carry the document
      // (the views mount inside it) and the rendering right after each of them;
      // everything else the page does meanwhile is outside.
      armOpen(docId, end) {
        const open = { seq: (this.seq += 1), docId, t0: null, apply: 0, paint: 0, applied: 0, unpainted: false, full: null };
        this.open = open;
        window.addEventListener('click', () => {
          open.t0 = now();
          const onFrame = () => {
            const shown = editor()?.entry?.docId === docId && (body()?.textContent ?? '').includes(end);
            const fresh = open.unpainted;
            open.unpainted = false;
            const { socket } = frame;
            const start = now();
            if (fresh) mark(open.seq, 'paint');
            afterThis((t) => {
              if (fresh) open.paint += t - start - (frame.socket - socket);
              if (shown) open.full = t - open.t0;
              else requestAnimationFrame(onFrame);
            });
          };
          requestAnimationFrame(onFrame);
        }, { capture: true, once: true });
      },
    };
    window.__frame = frame;
    // `receive` decodes a collab frame and hands it to its document; a frame
    // that waited for its document reaches `onFrame` alone.
    let receiving = null;
    const timed = (run, hit) => {
      const start = now();
      run();
      const open = hit();
      if (!open) return;
      open.apply += now() - start;
      open.applied += 1;
      open.unpainted = true;
    };
    const receive = CollabClient.prototype.receive;
    CollabClient.prototype.receive = function timedReceive(bytes) {
      const call = { open: null };
      receiving = call;
      try {
        timed(() => receive.call(this, bytes), () => call.open);
      } finally {
        receiving = null;
      }
    };
    const onFrame = DocEntry.prototype.onFrame;
    DocEntry.prototype.onFrame = function timedFrame(msg) {
      const { open } = frame;
      const content = open && open.full === null && this.docId === open.docId
        && (msg.kind === 'hello' || msg.kind === 'remote_update');
      if (!content) {
        onFrame.call(this, msg);
      } else if (receiving) {
        receiving.open = open;
        onFrame.call(this, msg);
      } else {
        timed(() => onFrame.call(this, msg), () => open);
      }
    };
    const handleBytes = BinaryWsClient.prototype._handleBytes;
    BinaryWsClient.prototype._handleBytes = function timed(...args) {
      const start = now();
      const out = handleBytes.apply(this, args);
      frame.socket += now() - start;
      return out;
    };
    // Whether the new chrome was painted, and whether it already stood in the
    // page, when a frame left.
    const tapped = window.WebSocket.prototype.send;
    window.WebSocket.prototype.send = function send(data) {
      const step = frame.step;
      if (step && step.t0 !== null) step.sends.push({ n: window.__wire.seq, painted: step.painted, built: !!step.chrome() });
      return tapped.call(this, data);
    };
  }, { shellSel: SHELL, editorSel: EDITOR });
}

// Main-thread time of every measurement from a Chromium trace, idle time
// excluded: the tasks between a step's `start` and `end` marks, or, for an
// open, the rest of the rendering task after every `paint` mark. Returns a
// function that ends the trace and gives the milliseconds by measurement.
async function busyTrace(page) {
  const cdp = await page.context().newCDPSession(page);
  const events = [];
  cdp.on('Tracing.dataCollected', ({ value }) => {
    for (const e of value) if (e.name.startsWith('tf-frame:') || e.name.endsWith('::RunTask')) events.push(e);
  });
  await cdp.send('Tracing.start', {
    transferMode: 'ReportEvents', traceConfig: { includedCategories: ['toplevel', 'blink.user_timing'] },
  });
  return async () => {
    const complete = new Promise((resolve) => cdp.once('Tracing.tracingComplete', resolve));
    await cdp.send('Tracing.end');
    await complete;
    await cdp.detach();
    const marks = new Map();
    for (const e of events.filter((e) => e.name.startsWith('tf-frame:'))) {
      const [, seq, kind] = e.name.split(':');
      if (!marks.has(Number(seq))) marks.set(Number(seq), { paint: [] });
      const of = marks.get(Number(seq));
      if (kind === 'paint') of.paint.push(e);
      else of[kind] = e;
    }
    const busy = new Map();
    for (const [seq, { start, end, paint }] of marks) {
      const at = start ?? paint[0];
      const tasks = events.filter((e) => e.ph === 'X' && e.pid === at.pid && e.tid === at.tid);
      const holds = (task, mark) => task.ts <= mark.ts && mark.ts <= task.ts + task.dur;
      const ranges = start && end
        ? tasks.map((t) => [Math.max(t.ts, start.ts), Math.min(t.ts + t.dur, end.ts)])
        : paint.flatMap((m) => tasks.filter((t) => holds(t, m)).map((t) => [m.ts, t.ts + t.dur]));
      busy.set(seq, ranges.reduce((sum, [from, to]) => sum + Math.max(0, to - from), 0) / 1000);
    }
    return busy;
  };
}

// One local step: its main-thread work, the number of the frame that painted
// the chrome, and the addon calls that left before that paint (`built`: the
// chrome already stood in the page).
async function frameStep(page, kind, arg, click) {
  await page.evaluate(({ kind, arg }) => window.__frame.arm(kind, arg), { kind, arg });
  await click();
  await page.waitForFunction(() => window.__frame.step.painted, null, { timeout: 10_000 });
  // Include reads dispatched on the next frame, without charging the wait
  // to the paint. Snapshot the wire first so every decoded send has a flag.
  const mark = await page.evaluate(() => new Promise((resolve) => {
    requestAnimationFrame(() => resolve(window.__frame.step.wireStart));
  }));
  const calls = (await sentSince(page, mark)).filter((f) => f.ui && CALL_TAGS.has(f.ui.tag));
  const { seq, work, frames, sends } = await page.evaluate(() => {
    const { seq, work, frames, sends } = window.__frame.step;
    return { seq, work, frames, sends };
  });
  const sent = new Map(sends.map((s) => [s.n, s]));
  const early = calls.filter((f) => !sent.get(f.n)?.painted).map((f) => {
    const at = sent.get(f.n);
    return `${f.ui.actionId ?? f.ui.tag} (${!at ? 'not recorded' : at.built ? 'built' : 'not built'})`;
  });
  return { seq, work, frames, calls: calls.length, early };
}

// `Action` and `ServerCall`: the two ways a panel asks the addon's server part.
const CALL_TAGS = new Set([0x0130, 0x0132]);

test.describe('Notes client code - the one-frame rule (SPEC §1.4, §2.9)', () => {
  test.use({ viewport: { width: 1440, height: 1000 } });

  test('one frame: local steps and applied replies stay within 16 ms of main-thread work, no call before the painted chrome', async ({ page, browserName }) => {
    test.setTimeout(1_200_000);
    await page.addInitScript(installWireTap);
    page.setDefaultTimeout(15_000);
    const runs = [];
    const early = [];
    const frames = {};
    await loginAsAdmin(page, { port: PORT, username: USER_FRAME.username, password: USER_FRAME.password });
    for (let run = 0; run < FRAME_RUNS; run += 1) {
      phase = `frame run ${run}`;
      if (run > 0) await page.reload();
      if (!(await tid(page, 'ws-new-note').isVisible())) await navItem(page).click();
      await expect(tid(page, 'ws-new-note')).toBeVisible({ timeout: 20_000 });
      await page.waitForFunction((sel) => Number(document.querySelector(`${sel} [data-testid="ws-note-list"]`)?.getAttribute('aria-rowcount')) > 0, SHELL);
      await installProbe(page);
      await installFrameProbe(page);
      const busy = browserName === 'chromium' ? await busyTrace(page) : null;
      const samples = { open_detach: [], switch_tab: [], dialog_folder: [], dialog_move: [], show_ctx: [], note_ctx_reply: [], apply_hello: [] };
      const full = {};
      const record = (kind, r, k) => {
        early.push(...r.early.map((id) => `${kind}: ${id}`));
        if (k < FRAME_WARMUP) return;
        samples[kind].push({ seq: r.seq, ms: r.work });
        (frames[kind] ??= []).push(r.frames);
      };
      const applied = (open) => {
        expect(open.applied, 'the open note got its document').toBeGreaterThan(0);
        return { seq: open.seq, apply: open.apply, ms: open.apply + open.paint };
      };
      const rounds = FRAME_WARMUP + FRAME_SAMPLES;
      const list = page.locator(`${SHELL} [data-testid="ws-filter"] input`);

      // ----- opening from the list: detach, show_ctx, note_ctx, Hello -----
      await list.fill('kwab');
      await page.waitForFunction(() => window.__ab.visibleRows().length > 5);
      const rows = (await page.evaluate(() => window.__ab.visibleRows())).slice(0, 6);
      await listRowLoc(page, rows[5]).click();
      await waitShows(page, seeded.get(rows[5]));
      let previous = rows[5];
      for (let k = 0; k < rounds; k += 1) {
        const id = rows[k % 5];
        const note = seeded.get(id);
        await page.evaluate(({ id, end }) => {
          window.__tfAddonPerf.reset();
          window.__frame.armOpen(id, end);
        }, { id, end: note.content.split('.')[0] });
        record('open_detach', await frameStep(page, 'noteChrome', { id, title: note.title, gone: seeded.get(previous).content.split('.')[0] }, () => listRowLoc(page, id).click()), k);
        await waitShows(page, note);
        await page.waitForFunction(() => window.__frame.open.full !== null
          && window.__tfAddonPerf.snapshot().recentClient.some((s) => s.metric === 'reply' && s.name === 'note_ctx'));
        if (k >= FRAME_WARMUP) {
          const { recent, open } = await page.evaluate(() => ({ recent: window.__tfAddonPerf.snapshot().recentClient, open: window.__frame.open }));
          samples.show_ctx.push(...recent.filter((s) => s.metric === 'client' && s.kind === 'event' && s.name === 'show_ctx'));
          samples.note_ctx_reply.push(...recent.filter((s) => s.metric === 'reply' && s.name === 'note_ctx'));
          samples.apply_hello.push(applied(open));
        }
        previous = id;
      }

      // ----- switching tabs -----
      for (const id of rows.slice(0, 4)) {
        if (id === previous) continue;
        await listRowLoc(page, id).click({ button: 'middle' });
        await waitShows(page, seeded.get(id));
      }
      // A later run also restores the long notes' tabs of the one before.
      const tabs = (await page.evaluate(() => window.__ab.visibleTabs())).filter((id) => rows.includes(id));
      for (let k = 0; k < rounds; k += 1) {
        const active = await page.evaluate(() => window.__ab.activeTab());
        const id = tabs.filter((x) => x !== active)[k % (tabs.length - 1)];
        record('switch_tab', await frameStep(page, 'noteChrome', { id, title: seeded.get(id).title, gone: seeded.get(active).content.split('.')[0] }, () => tabLabel(page, id).click()), k);
        await waitShows(page, seeded.get(id));
      }

      // ----- dialogs -----
      const modal = page.locator('[data-testid="ws-dialog-modal"]').first();
      const closeDialog = async () => {
        await page.locator('[data-testid="ws-dlg-cancel"]').first().click();
        await expect(modal).not.toHaveAttribute('open', /.*/);
      };
      for (let k = 0; k < rounds; k += 1) {
        record('dialog_folder', await frameStep(page, 'dialog', null, () => tid(page, 'ws-folder-new').click()), k);
        await closeDialog();
      }
      for (let k = 0; k < rounds; k += 1) {
        const menu = tid(page, 'ws-meta-menu');
        await menu.locator('tf-button').first().click();
        record('dialog_move', await frameStep(page, 'dialog', null, () => menu.locator('tf-menu-item[action="move"]').click()), k);
        await closeDialog();
      }

      // ----- full open of long notes -----
      await list.fill('Długa');
      await page.waitForFunction(() => window.__ab.rowcount() === 4);
      for (const [kind, notes] of Object.entries(longNotes)) {
        samples[`apply_hello_${kind}`] = [];
        full[kind] = [];
        for (let k = 0; k < rounds; k += 1) {
          const note = notes[k % 2];
          await page.evaluate(({ id, end }) => window.__frame.armOpen(id, end), { id: note.id, end: note.end });
          await listRowLoc(page, note.id).click();
          await page.waitForFunction(() => window.__frame.open.full !== null, null, { timeout: 30_000 });
          if (k < FRAME_WARMUP) continue;
          const open = await page.evaluate(() => window.__frame.open);
          full[kind].push(open.full);
          samples[`apply_hello_${kind}`].push(applied(open));
        }
      }
      await list.fill('');
      const traced = busy && await busy();
      const ms = (s) => (traced && s.seq ? traced.get(s.seq) + (s.apply ?? 0) : s.ms);
      runs.push({ samples: Object.fromEntries(Object.entries(samples).map(([kind, list]) => [kind, list.map(ms)])), full });
    }

    const pool = (pick) => Object.fromEntries(Object.keys(pick(runs[0])).map((kind) => [kind, {
      ...summarize(runs.flatMap((r) => pick(r)[kind])),
      p95_per_run: runs.map((r) => summarize(pick(r)[kind]).p95),
    }]));
    const steps = pool((r) => r.samples);
    const report = {
      label: LABEL,
      generated_at: new Date().toISOString(),
      browser: browserName,
      binary_mtime: fs.statSync(BINARY).mtime.toISOString(),
      method: `${FRAME_RUNS} runs (page reload) x ${FRAME_SAMPLES} samples after ${FRAME_WARMUP} warm-up rounds, ${NOTES_FRAME} notes, RTT 0. `
        + 'Local steps: main-thread work = the click task + the rendering of the frames up to the one that shows the result, without the wait for a frame (Chromium: from a trace, WebKit: from messages the page posts to itself, at its 1 ms clock). '
        + 'show_ctx / note_ctx_reply: export entry to effects applied (action-perf.js). apply_hello: decoding and applying the collab frames that carry the document (its views mount inside) + '
        + 'the rendering right after them. full_open: click to the frame with the whole text painted, waits included; not a gate.',
      budget_ms: FRAME_BUDGET_MS,
      steps,
      painted_in_frame: Object.fromEntries(Object.entries(frames).map(([k, v]) => [k, summarize(v)])),
      full_open: pool((r) => r.full),
      calls_before_painted_chrome: Object.entries(Object.groupBy(early, (e) => e)).map(([call, all]) => `${call} x${all.length}`),
    };
    fs.mkdirSync(path.dirname(FRAME_OUT_PATH), { recursive: true });
    fs.writeFileSync(FRAME_OUT_PATH, JSON.stringify(report, null, 2) + '\n');
    console.log(`[addon-frame-budget] ${browserName}: wrote ${FRAME_OUT_PATH}\n${JSON.stringify(report, null, 1)}`);

    expect.soft(report.calls_before_painted_chrome, 'an Action or a ServerCall left before the chrome was painted').toEqual([]);
    for (const [kind, list] of Object.entries(frames)) {
      expect.soft(Math.max(...list), `${kind}: the chrome was not painted in the first frame`).toBe(1);
    }
    for (const [kind, s] of Object.entries(steps)) {
      expect.soft(s.n, `${kind}: too few measurements`).toBeGreaterThanOrEqual(FRAME_RUNS * FRAME_SAMPLES);
      expect.soft(s.p95, `${kind}: p95 of main-thread work over one frame`).toBeLessThanOrEqual(FRAME_BUDGET_MS);
    }
  });
});
