// =============================================================================
// File: tests/e2e/addon-collections.spec.js
// Description: Keyed addon collections in the browser (stage N2 of
//              docs/NOTATKI_PLAN.md, plan section C.2), on the sdk-showcase
//              "n2" demo with its 10 000-row collection in a virtual List:
//              initial chunks under 1 MB, at most 120 rows in the DOM, a 5 s
//              scroll to the end measured frame by frame (rAF intervals,
//              longtasks), search / id prefix / category filtered in the
//              browser with no message and timed from input to result,
//              touch / remove / restore changing only the affected row (one
//              mutated subtree of a scrolled list) with the version going up,
//              and what the addon resends when the panel opens again: after
//              a reconnect and after "back" + open the browser still holds
//              the rows (collections are kept per panel for the page
//              lifetime, plan G9) and must not get them again; a page reload
//              starts empty and gets the whole collection.
// Example: npx playwright test --project=addon-collections
// =============================================================================

const { test, expect } = require('@playwright/test');
const { startBinary, stopBinary, waitForServer, binaryExists, baseUrl } = require('./helpers/spawn');
const { loginAsAdmin } = require('./helpers/auth');
const { installAddonInstance, collectConsoleErrors, diagnostics } = require('./helpers/addon-setup');
const {
  SHELL, N2_PERMISSIONS, TAG, installWireTap, wireMark, sentSince, recvSince, uiPayloads, wireForget,
  openN2, waitN2, byTid, stats,
} = require('./helpers/n2-panel');

const BASE_PORT = 18821;
const ROWS = 10000;
const ROW_HEIGHT = 40;
// Plan C.2.
const CRITERIA = {
  frame_p95_ms: 20,
  frames_over_33ms_pct: 1,
  longtasks_over_50ms: 0,
  max_dom_rows: 120,
  filter_p95_ms: 30,
  initial_chunk_bytes: 1024 * 1024,
};
const SCROLL_MS = 5000;

// The collection as the addon builds it (addons/sdk-showcase/src/n2.rs,
// row_item), so expected filter results are computed, not read back.
const TITLE_WORDS = ['Żółw', 'Łódź', 'Kraków', 'Gęś', 'Źdźbło', 'Ćma', 'Ślimak', 'Ożarów', 'Orbit', 'Kernel', 'Vector', 'Signal'];
const CATEGORIES = ['alpha', 'beta', 'gamma', 'delta'];
const ROW_MODEL = Array.from({ length: ROWS }, (_, i) => ({
  id: `row-${String(i).padStart(5, '0')}`,
  title: `${TITLE_WORDS[i % 12]} ${TITLE_WORDS[Math.floor(i / 12) % 12]} ${i}`,
  category: CATEGORIES[(i * 7) % 4],
}));
const fold = (t) => t.normalize('NFD').replace(/\p{M}/gu, '').replace(/ł/g, 'l').replace(/Ł/g, 'L').toLowerCase();

let PORT;
let proc;
let addonId;

test.beforeAll(async ({ browser }, testInfo) => {
  test.skip(!binaryExists(), 'tentaflow binary not built (target_shared/{release-fast,release,debug})');
  test.setTimeout(180_000);
  PORT = BASE_PORT + testInfo.workerIndex * 2;
  proc = startBinary({ port: PORT, db: `/tmp/e2e-addon-collections-${PORT}.db` });
  await waitForServer(PORT);
  const page = await browser.newPage({ ignoreHTTPSErrors: true });
  await loginAsAdmin(page, { port: PORT });
  addonId = await installAddonInstance(page, {
    packageId: 'sdk-showcase', displayName: 'Showcase Collections E2E', permissions: N2_PERMISSIONS,
  });
  await page.close();
});

test.afterAll(() => stopBinary(proc));

// ----- the list -----

const LIST = `${SHELL} [data-testid="n2-rows-list"]`;
const scroller = (page) => page.locator(`${LIST} .tf-list.tf-scroll`);

async function openRowsTab(page) {
  await page.locator(`${SHELL} [data-testid="n2-tabs"] button[data-tab-id="rows"]`).click();
  await expect(page.locator(LIST)).toBeVisible();
}

// Collection deltas received since `mark`, in order.
async function deltasSince(page, mark) {
  return uiPayloads(await recvSince(page, mark)).filter((p) => p.tag === TAG.COLLECTION_DELTA);
}

async function waitLoaded(page, mark) {
  await expect.poll(async () => (await deltasSince(page, mark)).some((d) => d.finalChunk), {
    timeout: 20_000, message: 'the rows collection never finished loading',
  }).toBe(true);
}

// What the list shows: row count the list reports, the rendered rows.
async function listView(page) {
  return page.evaluate((sel) => {
    const wrap = document.querySelector(sel);
    // A virtual list recycles row nodes, so DOM order is not list order.
    const items = [...wrap.querySelectorAll('.tf-list-item[data-key]')]
      .sort((a, b) => Number(a.dataset.index) - Number(b.dataset.index));
    return {
      rowcount: Number(wrap.getAttribute('aria-rowcount')),
      rendered: items.length,
      rows: items.map((el) => ({
        index: Number(el.dataset.index),
        key: el.dataset.key,
        title: el.querySelector('[data-testid="n2-row-title"]')?.textContent ?? '',
        category: el.querySelector('tf-badge')?.getAttribute('value') ?? '',
        edits: el.querySelector('[data-testid="n2-row-edits"]')?.textContent ?? '',
      })),
    };
  }, LIST);
}

async function versionShown(page) {
  const text = await byTid(page, 'n2-rows-version').textContent();
  const m = /(\d+)\s*$/.exec(text.trim()) ?? /(\d+)/.exec(text);
  return m ? Number(m[1]) : null;
}

function expectedCount(pred) {
  return ROW_MODEL.filter(pred).length;
}

// Times one filter change from the `input` event (capture phase) to the list
// showing exactly `count` matching rows with every rendered row passing `check`.
async function timeFilter(page, inputLocator, value, check, count) {
  await page.evaluate(({ sel, kind, arg, count }) => {
    const wrap = document.querySelector(sel);
    const f = (t) => t.normalize('NFD').replace(/\p{M}/gu, '').replace(/ł/g, 'l').replace(/Ł/g, 'L').toLowerCase();
    const ok = () => {
      if (Number(wrap.getAttribute('aria-rowcount')) !== count) return false;
      const items = [...wrap.querySelectorAll('.tf-list-item[data-key]')];
      if (count > 0 && items.length === 0) return false;
      return items.every((el) => {
        if (kind === 'title') return f(el.querySelector('[data-testid="n2-row-title"]')?.textContent ?? '').includes(arg);
        if (kind === 'prefix') return el.dataset.key.startsWith(arg);
        if (kind === 'category') return el.querySelector('tf-badge')?.getAttribute('value') === arg;
        return true;
      });
    };
    const probe = { t0: null, t1: null };
    window.__ft = probe;
    const check = () => {
      if (probe.t0 == null || probe.t1 != null) return;
      if (ok()) { probe.t1 = performance.now(); stop(); }
    };
    const onInput = () => { if (probe.t0 == null) probe.t0 = performance.now(); check(); };
    const obs = new MutationObserver(check);
    obs.observe(wrap, { subtree: true, childList: true, attributes: true, characterData: true });
    const timer = setInterval(check, 2);
    window.addEventListener(kind === 'category' ? 'click' : 'input', onInput, true);
    function stop() {
      obs.disconnect();
      clearInterval(timer);
      window.removeEventListener(kind === 'category' ? 'click' : 'input', onInput, true);
    }
    probe.stop = stop;
  }, { sel: LIST, ...check, count });
  if (check.kind === 'category') await inputLocator.click();
  else await inputLocator.fill(value);
  try {
    await page.waitForFunction(() => window.__ft.t1 != null, null, { timeout: 5000 });
  } finally {
    await page.evaluate(() => window.__ft.stop());
  }
  return page.evaluate(() => window.__ft.t1 - window.__ft.t0);
}

// Starts recording which rendered rows of the list change: every mutation
// is attributed to the row (data-key) it happened in; one outside any row is
// a structural change of the list itself.
async function watchRows(page) {
  await page.evaluate((sel) => {
    const wrap = document.querySelector(sel);
    const rec = { rows: new Set(), structural: 0, records: 0 };
    window.__rowWatch = rec;
    const obs = new MutationObserver((list) => {
      for (const m of list) {
        rec.records += 1;
        const node = m.target.nodeType === 1 ? m.target : m.target.parentElement;
        const item = node?.closest?.('.tf-list-item[data-key]');
        if (item) rec.rows.add(item.dataset.key);
        else if (m.type === 'childList' || m.attributeName !== 'aria-rowcount') rec.structural += 1;
      }
    });
    obs.observe(wrap, { subtree: true, childList: true, attributes: true, characterData: true });
    rec.stop = () => obs.disconnect();
  }, LIST);
}

async function stopWatch(page) {
  return page.evaluate(() => {
    const r = window.__rowWatch;
    r.stop();
    return { rows: [...r.rows], structural: r.structural, records: r.records };
  });
}

async function scrollToIndex(page, index) {
  await scroller(page).evaluate((el, top) => { el.scrollTop = top; }, Math.max(0, index * ROW_HEIGHT - 120));
  await expect.poll(async () => (await listView(page)).rows.some((r) => r.key === ROW_MODEL[index].id)).toBe(true);
}

async function rowEdits(page, key) {
  const row = (await listView(page)).rows.find((r) => r.key === key);
  const m = row ? /(\d+)/.exec(row.edits) : null;
  return m ? Number(m[1]) : null;
}

function deltaSummary(d) {
  return {
    reset: d.reset, final: d.finalChunk, base: d.baseSeq, seq: d.seq, upserts: d.upserts, removes: d.removes, bytes: d.frameSize,
  };
}

// ----- tests -----

test.describe('Addon collections (N2, C.2)', () => {
  test.use({ viewport: { width: 1440, height: 1000 } });

  test('10 000 rows: chunks, DOM bound, 5 s scroll to the end, local filters', async ({ page }) => {
    test.setTimeout(240_000);
    const errors = collectConsoleErrors(page);
    await page.addInitScript(installWireTap);
    await loginAsAdmin(page, { port: PORT });
    const openMark = await wireMark(page);
    await openN2(page, addonId);
    await waitLoaded(page, openMark);
    const chunks = await deltasSince(page, openMark);
    await openRowsTab(page);
    await expect.poll(async () => (await listView(page)).rowcount).toBe(ROWS);
    const first = await listView(page);
    await wireForget(page);

    // ----- scroll to the end over 5 s -----
    const scroll = await scroller(page).evaluate(async (el, durationMs) => {
      const longtasks = [];
      const lt = new PerformanceObserver((l) => { for (const e of l.getEntries()) longtasks.push(Math.round(e.duration)); });
      try { lt.observe({ type: 'longtask', buffered: false }); } catch { /* not supported */ }
      const max = el.scrollHeight - el.clientHeight;
      const intervals = [];
      let maxRows = 0;
      let prev = null;
      el.scrollTop = 0;
      await new Promise((resolve) => {
        let start = null;
        const frame = (ts) => {
          if (start == null) start = ts;
          if (prev != null) intervals.push(ts - prev);
          prev = ts;
          maxRows = Math.max(maxRows, el.querySelectorAll('.tf-list-item[data-key]').length);
          const p = Math.min(1, (ts - start) / durationMs);
          el.scrollTop = p * max;
          if (p < 1) requestAnimationFrame(frame);
          else resolve();
        };
        requestAnimationFrame(frame);
      });
      // Two more frames for the last rows to render.
      await new Promise((r) => requestAnimationFrame(() => requestAnimationFrame(r)));
      lt.disconnect();
      const keys = [...el.querySelectorAll('.tf-list-item[data-key]')].map((n) => n.dataset.key);
      return { intervals, maxRows, longtasks, lastKeys: keys.slice(-3), scrollTop: el.scrollTop, max };
    }, SCROLL_MS);
    const sorted = [...scroll.intervals].sort((a, b) => a - b);
    const p95 = sorted[Math.max(1, Math.ceil(0.95 * sorted.length)) - 1];
    const over33 = scroll.intervals.filter((v) => v > 33).length;
    const scrollReport = {
      frames: scroll.intervals.length,
      frame_p50_ms: Math.round(sorted[Math.floor(sorted.length / 2)] * 10) / 10,
      frame_p95_ms: Math.round(p95 * 10) / 10,
      longest_frame_ms: Math.round(sorted[sorted.length - 1] * 10) / 10,
      frames_over_33ms: over33,
      frames_over_33ms_pct: Math.round((over33 / scroll.intervals.length) * 1000) / 10,
      longtasks_ms: scroll.longtasks,
      max_dom_rows: scroll.maxRows,
      last_rows: scroll.lastKeys,
    };
    console.log(`[addon-collections] scroll ${JSON.stringify(scrollReport)}`);

    // ----- local filters -----
    const filterMark = await wireMark(page);
    const searchBox = page.locator(`${SHELL} [data-testid="n2-search"] input`).first();
    const prefixBox = page.locator(`${SHELL} [data-testid="n2-prefix"] input`).first();
    const timings = { search: [], prefix: [], category: [] };
    const searches = ['zolw', 'lodz', 'krakow', 'ges', 'zdzblo', 'cma', 'slimak', 'ozarow', 'orbit', 'kernel', 'ŻÓŁW', 'vector 1'];
    for (const q of searches) {
      const needle = fold(q);
      const count = expectedCount((r) => fold(r.title).includes(needle));
      timings.search.push(await timeFilter(page, searchBox, q, { kind: 'title', arg: needle }, count));
    }
    // "zolw" finds "Żółw": the rendered rows carry the diacritics.
    await searchBox.fill('zolw');
    await expect.poll(async () => (await listView(page)).rows[0]?.title ?? '').toContain('Żółw');
    await timeFilter(page, searchBox, '', { kind: 'none', arg: '' }, ROWS);
    for (const prefix of ['row-0', 'row-01', 'row-050', 'row-0999', 'row-09999', 'row-1']) {
      const count = expectedCount((r) => r.id.startsWith(prefix));
      timings.prefix.push(await timeFilter(page, prefixBox, prefix, { kind: 'prefix', arg: prefix }, count));
    }
    await timeFilter(page, prefixBox, '', { kind: 'none', arg: '' }, ROWS);
    for (const cat of ['alpha', 'beta', 'gamma', 'delta', 'alpha']) {
      const count = expectedCount((r) => r.category === cat);
      timings.category.push(await timeFilter(page, byTid(page, `n2-cat-${cat}`), null, { kind: 'category', arg: cat }, count));
    }
    // Search and category together, then everything off.
    await searchBox.fill('kernel');
    await expect.poll(async () => (await listView(page)).rowcount)
      .toBe(expectedCount((r) => r.category === 'alpha' && fold(r.title).includes('kernel')));
    await searchBox.fill('');
    await byTid(page, 'n2-cat-all').click();
    await expect.poll(async () => (await listView(page)).rowcount).toBe(ROWS);
    await page.waitForTimeout(500);
    const filterSent = (await sentSince(page, filterMark)).filter((f) => !/heartbeat/i.test(f.variant));
    const filterReport = {
      search: stats(timings.search), prefix: stats(timings.prefix), category: stats(timings.category),
      all: stats([...timings.search, ...timings.prefix, ...timings.category]),
      sent_frames: filterSent.map((f) => f.variant),
    };
    const chunkReport = chunks.map(deltaSummary);
    console.log(`[addon-collections] initial ${JSON.stringify({ chunks: chunkReport, first_view: { rowcount: first.rowcount, rendered: first.rendered, first: first.rows[0] } })}`);
    console.log(`[addon-collections] filters ${JSON.stringify(filterReport)}`);

    // ----- assertions (after the numbers are out) -----
    expect(chunks.length).toBeGreaterThan(0);
    expect(chunks[0].reset, 'the first open starts with a reset').toBe(true);
    expect(chunks.reduce((n, c) => n + c.upserts, 0)).toBe(ROWS);
    for (const c of chunks) expect(c.frameSize, 'initial chunk over 1 MB').toBeLessThan(CRITERIA.initial_chunk_bytes);
    expect(first.rows[0].key).toBe('row-00000');
    expect(first.rendered).toBeLessThanOrEqual(CRITERIA.max_dom_rows);
    expect(scroll.lastKeys, 'the end of the list was not reached').toContain('row-09999');
    expect(scrollReport.max_dom_rows, 'too many rows in the DOM while scrolling').toBeLessThanOrEqual(CRITERIA.max_dom_rows);
    expect.soft(scrollReport.frame_p95_ms, 'frame interval p95').toBeLessThanOrEqual(CRITERIA.frame_p95_ms);
    expect.soft(scrollReport.frames_over_33ms_pct, 'share of frames over 33 ms').toBeLessThan(CRITERIA.frames_over_33ms_pct);
    expect.soft(scroll.longtasks.filter((d) => d > 50), 'longtasks over 50 ms while scrolling').toEqual([]);
    expect(filterSent, 'filtering sent a message').toEqual([]);
    expect.soft(filterReport.all.p95, 'filter input-to-result p95').toBeLessThan(CRITERIA.filter_p95_ms);
    expect(errors, diagnostics(errors, proc)).toEqual([]);
  });

  test('touch / remove / restore change only their row; reopen resends only what is missing', async ({ page, context }) => {
    test.setTimeout(240_000);
    const errors = collectConsoleErrors(page);
    await page.addInitScript(installWireTap);
    await loginAsAdmin(page, { port: PORT });
    let mark = await wireMark(page);
    await openN2(page, addonId);
    await waitLoaded(page, mark);
    await openRowsTab(page);
    await expect.poll(async () => (await listView(page)).rowcount).toBe(ROWS);

    // ----- touch row-05000 with the list scrolled there -----
    await scrollToIndex(page, 5000);
    const v0 = await versionShown(page);
    const e0 = await rowEdits(page, 'row-05000');
    await wireForget(page);
    mark = await wireMark(page);
    await watchRows(page);
    await byTid(page, 'n2-rows-touch').click();
    await expect.poll(() => rowEdits(page, 'row-05000')).toBe(e0 + 1);
    await expect.poll(() => versionShown(page)).toBe(v0 + 1);
    await page.waitForTimeout(300);
    const touched = await stopWatch(page);
    const touchDeltas = await deltasSince(page, mark);
    console.log(`[addon-collections] touch ${JSON.stringify({ version: [v0, v0 + 1], edits: [e0, e0 + 1], mutated: touched, deltas: touchDeltas.map(deltaSummary) })}`);
    expect(touched.rows, 'a touch mutated other rows than the touched one').toEqual(['row-05000']);
    expect(touched.structural, 'a touch rebuilt the list around the row').toBe(0);
    expect(touchDeltas.length).toBe(1);
    expect(touchDeltas[0]).toMatchObject({ reset: false, upserts: 1, removes: 0, upsertIds: ['row-05000'] });

    // ----- remove (behind a local Confirm) and restore -----
    await scroller(page).evaluate((el) => { el.scrollTop = 0; });
    await expect.poll(async () => (await listView(page)).rows.some((r) => r.key === 'row-00000')).toBe(true);
    mark = await wireMark(page);
    await byTid(page, 'n2-rows-remove').click();
    const confirm = page.locator('tf-modal[data-sdk-confirm]');
    await expect(confirm).toHaveCount(1);
    // Nothing leaves the browser until the user confirms.
    await page.waitForTimeout(300);
    expect((await sentSince(page, mark)).filter((f) => f.variant === 'UiChannelCbor'), 'remove sent before the confirmation').toEqual([]);
    await confirm.locator('tf-button[data-action="confirm"]').click();
    await expect.poll(async () => (await listView(page)).rowcount).toBe(ROWS - 1);
    await expect.poll(() => versionShown(page)).toBe(v0 + 2);
    expect((await listView(page)).rows.some((r) => r.key === 'row-00000'), 'removed row still shown').toBe(false);
    const removeDeltas = await deltasSince(page, mark);
    expect(removeDeltas.length).toBe(1);
    expect(removeDeltas[0]).toMatchObject({ reset: false, upserts: 0, removes: 1, removeIds: ['row-00000'] });

    mark = await wireMark(page);
    await byTid(page, 'n2-rows-restore').click();
    await expect.poll(async () => (await listView(page)).rowcount).toBe(ROWS);
    await expect.poll(() => versionShown(page)).toBe(v0 + 3);
    await expect.poll(async () => (await listView(page)).rows[0]?.key).toBe('row-00000');
    const restoreDeltas = await deltasSince(page, mark);
    expect(restoreDeltas.length).toBe(1);
    expect(restoreDeltas[0]).toMatchObject({ reset: false, upserts: 1, removes: 0, upsertIds: ['row-00000'] });
    console.log(`[addon-collections] remove/restore ${JSON.stringify({ remove: removeDeltas.map(deltaSummary), restore: restoreDeltas.map(deltaSummary) })}`);

    // ----- reconnect: the browser holds the rows, nothing is resent -----
    const versionHeld = await versionShown(page);
    await wireForget(page);
    mark = await wireMark(page);
    await page.evaluate(() => window.__wire.sockets[window.__wire.sockets.length - 1].close());
    await expect.poll(async () => uiPayloads(await recvSince(page, mark)).some((p) => p.tag === TAG.PANEL_SHELL), {
      timeout: 30_000, message: 'the panel did not resync after the reconnect',
    }).toBe(true);
    await page.waitForTimeout(1500);
    const reconnectDeltas = await deltasSince(page, mark);
    expect((await listView(page)).rowcount).toBe(ROWS);

    // ----- reconnect after another tab changed a row: only that row -----
    const other = await context.newPage();
    await other.goto(`${baseUrl(PORT)}/#/addon-app?addonId=${encodeURIComponent(addonId)}&panelId=n2&layout=workspace`);
    await waitN2(other);
    await other.locator(`${SHELL} [data-testid="n2-tabs"] button[data-tab-id="rows"]`).click();
    await other.locator(`${SHELL} [data-testid="n2-rows-touch"]`).click();
    await expect.poll(async () => {
      const t = await other.locator(`${SHELL} [data-testid="n2-rows-version"]`).textContent();
      return Number((/(\d+)\s*$/.exec(t.trim()) ?? [])[1]);
    }).toBe(versionHeld + 1);
    await other.close();
    await scrollToIndex(page, 5000);
    const e1 = await rowEdits(page, 'row-05000');
    await wireForget(page);
    mark = await wireMark(page);
    await page.evaluate(() => window.__wire.sockets[window.__wire.sockets.length - 1].close());
    await expect.poll(async () => uiPayloads(await recvSince(page, mark)).some((p) => p.tag === TAG.PANEL_SHELL), {
      timeout: 30_000, message: 'the panel did not resync after the second reconnect',
    }).toBe(true);
    // The rebuilt panel shows the list from its top again.
    await scrollToIndex(page, 5000);
    await expect.poll(() => rowEdits(page, 'row-05000'), { message: 'the change of the other tab never arrived' }).toBe(e1 + 1);
    await page.waitForTimeout(1000);
    const catchUpDeltas = await deltasSince(page, mark);

    // ----- back + open: the kept collection; a page reload: empty -----
    const versionBeforeBack = await versionShown(page);
    mark = await wireMark(page);
    await byTid(page, 'n2-btn-back').click();
    await expect(byTid(page, 'open-n2-demo')).toBeVisible({ timeout: 15_000 });
    await byTid(page, 'open-n2-demo').click();
    await waitN2(page);
    await openRowsTab(page);
    // The list is there from the kept rows, before and without any delta.
    await expect.poll(async () => (await listView(page)).rowcount).toBe(ROWS);
    await page.waitForTimeout(1500);
    const backOpenDeltas = await deltasSince(page, mark);
    const backOpenView = await listView(page);
    const versionAfterBack = await versionShown(page);
    await wireForget(page);
    // The tap is installed again by the reload; its counter starts over.
    await page.reload();
    await waitN2(page);
    await waitLoaded(page, 0);
    const reloadDeltas = await deltasSince(page, 0);

    const sum = (ds) => ({
      deltas: ds.length,
      resets: ds.filter((d) => d.reset).length,
      upserts: ds.reduce((n, d) => n + d.upserts, 0),
      bytes: ds.reduce((n, d) => n + d.frameSize, 0),
      detail: ds.map(deltaSummary),
    });
    const reopenReport = {
      reconnect_unchanged: sum(reconnectDeltas),
      reconnect_after_other_tab_touch: sum(catchUpDeltas),
      back_and_open: sum(backOpenDeltas),
      page_reload: sum(reloadDeltas),
    };
    console.log(`[addon-collections] reopen ${JSON.stringify(reopenReport)}`);

    expect(reconnectDeltas, 'the addon resent rows the browser already held').toEqual([]);
    expect(catchUpDeltas.length, 'catch-up after a reconnect').toBe(1);
    expect(catchUpDeltas[0]).toMatchObject({ reset: false, upserts: 1, upsertIds: ['row-05000'] });
    // Back + open keeps the collection of the panel (plan G9): its PanelOpen
    // carries the cursor of the current version, so the addon sends nothing.
    expect(backOpenDeltas, 'back + open resent rows the browser kept').toEqual([]);
    expect(backOpenView.rowcount).toBe(ROWS);
    expect(backOpenView.rows[0]?.key).toBe('row-00000');
    expect(versionAfterBack).toBe(versionBeforeBack);
    // A page reload keeps nothing in memory: the whole collection again.
    expect(reopenReport.page_reload.upserts).toBe(ROWS);
    expect(errors, diagnostics(errors, proc)).toEqual([]);
  });
});
