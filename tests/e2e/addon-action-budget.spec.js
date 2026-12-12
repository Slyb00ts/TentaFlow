// =============================================================================
// File: tests/e2e/addon-action-budget.spec.js
// Description: Switching and saving budgets of the Notes N3 workspace (plan
//              docs/robocze/notatki-n3/plan-n3.md, A.11 and C.1) and the log
//              privacy check of N0. 2 000 synthetic notes of the admin and
//              10 000 of a second user are written into the addon database of
//              the stopped node, then the workspace is driven as a user and
//              timed from OUTSIDE the app: opening the app, a note from the
//              list, a tab, saving the body, the local filter, the word search,
//              and the purely local interactions (Event Timing against a no-op
//              click, with zero addon frames and zero HTTP requests). A unique
//              marker typed into a note must reach neither the browser console
//              nor the server output. Results go to a JSON file
//              (ADDON_BUDGET_OUT, label ADDON_BUDGET_LABEL) BEFORE any
//              assertion, so a failing run still leaves its numbers.
// Example: ADDON_BUDGET_LABEL=run1 \
//          ADDON_BUDGET_OUT=docs/robocze/notatki-n3/budzety-run1.json \
//          npx playwright test --project=addon-action-budget
// =============================================================================

const fs = require('fs');
const path = require('path');
const { test, expect } = require('@playwright/test');
const { BINARY, startBinary, stopBinary, waitForServer, binaryExists } = require('./helpers/spawn');
const { loginAsAdmin } = require('./helpers/auth');
const { installAddonInstance } = require('./helpers/addon-setup');
const { installWireTap, wireMark, sentSince, wireForget } = require('./helpers/n2-panel');
const {
  SHELL, NOTES_PERMISSIONS, saveBody, TOKENS, tid, contentBox, titleBox, stopNode, addonDb, sqlite, q, userId, seedNotes,
  waitIndexed, syntheticNotes, percentile,
} = require('./helpers/notes-workspace');

// -----------------------------------------------------------------------------
// Budgets - plan A.11, tightened by N3a (p95 20 ms for a switch and the word
// search, 16 ms for a save's round trip). `ENFORCED` are the kinds C.1
// enforces; the others are recorded. A single round over SANITY_MAX_MS is a
// broken run.
// -----------------------------------------------------------------------------
const BUDGETS = {
  switch_tab_warm: 20,
  switch_tab_cold: 150,
  open_from_list: 20,
  save_content: 600,
  // The debounced save_note frame leaving the page -> "Zapisano" visible.
  save_roundtrip: 16,
  quick_filter: 30,
  fts_search: 20,
  fts_search_10k: 200,
  open_app_warm: 300,
  open_app_cold: 800,
  open_app_10k_warm: 300,
  open_app_10k_cold: 800,
};
const ENFORCED = ['switch_tab_warm', 'switch_tab_cold', 'open_from_list', 'save_content', 'save_roundtrip', 'quick_filter', 'fts_search', 'fts_search_10k'];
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
const FOLDERS = [1, 2, 3].map((k) => ({ id: `folder_seed_${k}`, name: `Folder ${k}`, position: `a${k}` }));

let PORT;
let DB;
let proc;
let addonId;
let seedInfo;
// note id -> { title, content } of every seeded note.
const seeded = new Map();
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
  proc = startBinary({ port: PORT, db: DB, rustLog: SERVER_LOG_LEVEL });
  attach(proc);
  await waitForServer(PORT);
  const page = await browser.newPage({ ignoreHTTPSErrors: true });
  await loginAsAdmin(page, { port: PORT });
  const created = await page.evaluate(async (u) => {
    const { ApiBinary } = await import('/js/protocol/api-binary-shim.js');
    return ApiBinary.action('iamCreateUserRequest', {
      username: u.username, password: u.password, displayName: 'Budzet 10k', email: '', role: 'admin', groupIds: [],
    });
  }, USER_10K);
  expect(created?.userId, `user not created: ${JSON.stringify(created)}`).toBeTruthy();
  addonId = await installAddonInstance(page, { packageId: 'notes', displayName: 'Notatki Budget E2E', permissions: NOTES_PERMISSIONS });
  await page.close();
  await stopNode(proc);

  const admin = userId(DB, 'admin');
  const big = userId(DB, USER_10K.username);
  const db = addonDb(PORT, addonId);
  const folders = FOLDERS.map((f) => ({ ...f, owner: admin, created: 1795000000 }));
  const notesA = syntheticNotes({ owner: admin, count: NOTES_ADMIN, prefix: 'a', folders });
  const notesB = syntheticNotes({ owner: big, count: NOTES_10K, prefix: 'b' });
  for (const n of [...notesA, ...notesB]) seeded.set(n.id, { title: n.title, content: n.content });
  const t0 = Date.now();
  seedNotes(db, notesA, folders);
  seedNotes(db, notesB);
  const seedMs = Date.now() - t0;

  proc = startBinary({ port: PORT, db: DB, keepDb: true, rustLog: SERVER_LOG_LEVEL });
  attach(proc);
  await waitForServer(PORT);
  const indexed = await waitIndexed(db, { timeoutMs: 480_000 });
  seedInfo = { notes_admin: NOTES_ADMIN, notes_10k: NOTES_10K, seed_ms: seedMs, tick_catch_up_ms: indexed.waited_ms };
});

test.afterAll(() => stopBinary(proc));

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
  await page.evaluate((shellSel) => {
    const shell = () => document.querySelector(shellSel);
    const byTid = (id) => shell()?.querySelector(`[data-testid="${id}"]`) ?? null;
    const visible = (el) => !!el && el.isConnected && el.getClientRects().length > 0;
    const field = (id) => byTid(id)?.querySelector('textarea')?.value ?? null;
    const listItems = (id) => {
      const list = byTid(id);
      return list ? [...list.querySelectorAll('.tf-list-item[data-key]')].sort((a, b) => Number(a.dataset.index) - Number(b.dataset.index)) : [];
    };
    const rowcount = () => Number(byTid('ws-note-list')?.getAttribute('aria-rowcount') ?? -1);
    const predicates = {
      // The list counts `n` rows and shows the first of them.
      rowcount: (n) => rowcount() === n && listItems('ws-note-list').length > 0,
      // The editor shows this note.
      editorShows: ({ title, content }) => visible(byTid('note-title')) && field('note-title') === title && field('note-content') === content,
      // Filter result: `count` rows, every rendered one carrying token `k`
      // (note i of the seed carries TOKENS[i % 12]).
      filterShows: ({ count, k }) => {
        if (rowcount() !== count) return false;
        const keys = listItems('ws-note-list').map((el) => el.dataset.key);
        return keys.length > 0 && keys.every((key) => Number(key.split('_').pop()) % 12 === k);
      },
      // First word-search hit is the note titled `title`.
      ftsFirst: (title) => {
        const first = listItems('ws-fts-list')[0];
        return !!first && visible(first) && first.querySelector('[data-component-id="ws-fts-title"]')?.textContent.trim() === title;
      },
      savedShown: () => visible(byTid('ws-ed-saved')),
    };
    window.__ab = {
      predicates,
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
  }, SHELL);
}

async function measure(page, { kind, arg, eventType = 'click', last = false, action }) {
  await page.evaluate(({ kind, arg, eventType, last }) => window.__ab.arm(kind, arg, eventType, last), { kind, arg, eventType, last });
  await action();
  try {
    await page.waitForFunction(() => window.__ab.result() != null, null, { timeout: SANITY_MAX_MS * 5 });
  } finally {
    await page.evaluate(() => window.__ab.current?.stop());
  }
  const { ms, early } = await page.evaluate(() => ({ ms: window.__ab.result(), early: window.__ab.current.early }));
  if (early) throw new Error(`${kind}: the result showed before the last ${eventType}`);
  return ms;
}

const navItem = (page) => page.locator(`.addon-app-nav-item[data-addon-id="${addonId}"]`);
const listRowLoc = (page, id) => page.locator(`${SHELL} [data-testid="ws-note-list"] .tf-list-item[data-key="${id}"]`);
const tabLabel = (page, id) => page.locator(`${SHELL} [data-testid="ws-tab-strip"] .tf-list-item[data-key="${id}"] [data-testid="ws-tab-label"]`);
const otherScreen = (page) => page.locator('.sidebar .nav-item[data-view="flows"]');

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
  await tid(page, 'ws-tab-search').click();
  await expect(tid(page, 'ws-search-pane')).toBeVisible();
  await tid(page, 'ws-search-words').click();
  const box = page.locator(`${SHELL} [data-testid="ws-fts-box"] input`);
  await expect(box).toBeVisible();
  const out = [];
  for (let k = 0; k < ITER.fts_search; k += 1) {
    // Four-digit numbers: each is a token of exactly one note's title.
    const i = range[0] + ((k * 389) % (range[1] - range[0]));
    const title = seeded.get(`note_${prefix}_${String(i).padStart(5, '0')}`).title;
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

test.describe('Notes N3 workspace - budgets (A.11) and log privacy', () => {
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
    for (let k = 0; k < ITER.open_from_list; k += 1) {
      const rows = await page.evaluate(() => window.__ab.visibleRows());
      const active = await page.evaluate(() => window.__ab.activeTab());
      const pick = rows.filter((id) => id !== active)[k % (rows.length - 1)];
      samples.open_from_list.push(await measure(page, {
        kind: 'editorShows', arg: seeded.get(pick), action: () => listRowLoc(page, pick).click(),
      }));
    }

    // ----- switch_tab, warm: tabs opened in this page -----
    samples.switch_tab_warm = [];
    const tabs = await page.evaluate(() => window.__ab.visibleTabs());
    expect(tabs.length, 'too few tabs in view').toBeGreaterThan(3);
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
    const restored = await page.evaluate(() => window.__ab.activeTab());
    await page.waitForFunction((arg) => window.__ab.predicates.editorShows(arg), seeded.get(restored), { timeout: 20_000 });
    samples.switch_tab_cold = [];
    for (const pick of (await page.evaluate(() => window.__ab.visibleTabs())).filter((id) => id !== restored)) {
      samples.switch_tab_cold.push(await measure(page, {
        kind: 'editorShows', arg: seeded.get(pick), action: () => tabLabel(page, pick).click(),
      }));
    }

    // ----- quick_filter: one keystroke in the list filter -> the list -----
    samples.quick_filter = [];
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

    // ----- save_content: last keystroke -> "Zapisano", then the stored row -----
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
      await page.waitForFunction((arg) => window.__ab.predicates.editorShows(arg), seeded.get(pick));
      await expect(tid(page, 'ws-ed-saved'), 'a freshly opened note already says saved').toBeHidden();
      await contentBox(page).click();
      await page.keyboard.press('ControlOrMeta+End');
      const added = ` z${k}`;
      const sendMark = await wireMark(page);
      samples.save_content.push(await measure(page, {
        kind: 'savedShown', arg: null, eventType: 'input', last: true,
        action: () => page.keyboard.type(added, { delay: 25 }),
      }));
      // Round trip without the debounce: the save_note frame the debounce
      // released, to the badge (both page clocks). Typing is local, so the
      // debounced save is the only addon call in this window.
      const shownAt = await page.evaluate(() => window.__ab.current.t1);
      const saves = (await sentSince(page, sendMark))
        .filter((f) => f.variant === 'UiChannelCbor' && f.t <= shownAt);
      expect(saves.length, 'typing sent other than one debounced save before "Zapisano"').toBe(1);
      samples.save_roundtrip.push(shownAt - saves[0].t);
      const stored = sqlite(db, `SELECT content FROM notes WHERE id = ${q(pick)};`, { json: true })[0]?.content;
      saveChecks.push(stored === seeded.get(pick).content + added);
      seeded.set(pick, { ...seeded.get(pick), content: seeded.get(pick).content + added });
    }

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
    const mark = await wireMark(page);
    await startEventTiming(page);
    const folderRow = (name) => tid(page, 'ws-folder-tree').locator('.tf-tree__row').filter({ hasText: name });
    const steps = [
      () => tid(page, 'ws-toggle-ctx').click(), () => tid(page, 'ws-toggle-ctx').click(),
      () => tid(page, 'ws-toggle-side').click(), () => tid(page, 'ws-toggle-side').click(),
      () => folderRow(FOLDERS[0].name).click(), () => folderRow(FOLDERS[1].name).click(),
      () => tid(page, 'ws-view-pinned').click(), () => tid(page, 'ws-view-all').click(),
      () => tid(page, 'ws-tab-search').click(),
    ];
    for (let c = 0; c < ITER.local_cycles; c += 1) {
      for (const step of steps) {
        await step();
        await page.waitForTimeout(PACE_MS);
      }
    }
    const et = await readEventTiming(page);
    await page.waitForTimeout(500);
    const sent = await sentSince(page, mark);
    const addonFrames = sent.filter((f) => f.variant === 'UiChannelCbor');
    const otherFrames = sent.filter((f) => !/heartbeat/i.test(f.variant) && !NAV_COUNT_VARIANTS.has(f.variant) && f.variant !== 'UiChannelCbor');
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
    await page.waitForFunction((arg) => window.__ab.predicates.editorShows(arg), seeded.get(privacyNote));
    await titleBox(page).fill(`${marker} tytul`);
    await titleBox(page).press('Tab');
    await saveBody(page, `${marker} tresc notatki, ktora nie moze trafic do logow.`);
    await expect.poll(() => sqlite(db, `SELECT title, content FROM notes WHERE id = ${q(privacyNote)};`, { json: true })[0])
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
        + '(click; keydown Enter for fts; input for the filter; the LAST input for save_content; the sent save_note frame for '
        + 'save_roundtrip); t1 = first moment the '
        + 'DOM shows the result (MutationObserver + 4 ms poll). save_content additionally reads the stored row. '
        + 'Server RUST_LOG=' + SERVER_LOG_LEVEL + '.',
      budgets_ref: 'docs/robocze/notatki-n3/plan-n3.md A.11',
      actions: summary,
      samples_ms: Object.fromEntries(Object.entries(samples).map(([k, v]) => [k, v.map((x) => Math.round(x * 10) / 10)])),
      save_content_rows_stored: saveChecks,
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
        http_requests: ownRequests,
      },
      privacy: {
        console: { pass: uniqueConsoleHits.length === 0, hits: uniqueConsoleHits.length, evidence: uniqueConsoleHits.slice(0, 5) },
        server_log: { pass: serverHits.length === 0, hits: serverHits.length, evidence: serverHits.slice(0, 5) },
      },
    };
    fs.mkdirSync(path.dirname(OUT_PATH), { recursive: true });
    fs.writeFileSync(OUT_PATH, JSON.stringify(report, null, 2) + '\n');
    console.log(`[addon-action-budget] ${LABEL}: wrote ${OUT_PATH}\n${JSON.stringify(report.actions, null, 2)}\n${JSON.stringify(report.local_ui)}`);

    // Assertions come only after the report is on disk.
    expect.soft(uniqueConsoleHits, 'note text reached the browser console').toEqual([]);
    expect.soft(serverHits, 'note text reached the server output').toEqual([]);
    expect.soft(saveChecks.every(Boolean), `a saved body is not what the database holds: ${JSON.stringify(saveChecks)}`).toBe(true);
    expect.soft(addonFrames.length, 'local interactions sent addon frames').toBe(0);
    expect.soft(otherFrames.map((f) => f.variant), 'local interactions sent other frames').toEqual([]);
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
