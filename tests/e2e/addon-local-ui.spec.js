// =============================================================================
// File: tests/e2e/addon-local-ui.spec.js
// Description: Local addon UI without network traffic (stage N2 of
//              docs/NOTATKI_PLAN.md, plan section C.1). On the sdk-showcase
//              "n2" demo a user switches tabs, expands and collapses the tree,
//              drags the Split, opens and closes the dialog (button and
//              Alt+Shift+D), confirms locally, toggles the dashboard sidebar
//              and focus mode - 20 cycles - and the page sends NOT ONE frame
//              (heartbeats aside) and makes no HTTP request; Event Timing p95
//              of those interactions stays within 16 ms of the p95 of a no-op
//              click measured in the same run (Chromium new headless with GPU
//              compositing, see playwright.config.js). The persisted `__ui`
//              (tab, split width, tree expansion and selection) survives a
//              reload, the non-persisted one does not. Copy: unapproved shows
//              `n2-copy-unapproved`; after the admin approves `ui.local.copy`
//              the dialog carries `n2-btn-copy`, which copies locally.
// Example: npx playwright test --project=addon-local-ui
// =============================================================================

const { test, expect } = require('@playwright/test');
const { startBinary, stopBinary, waitForServer, binaryExists } = require('./helpers/spawn');
const { loginAsAdmin } = require('./helpers/auth');
const { installAddonInstance, collectConsoleErrors, diagnostics } = require('./helpers/addon-setup');
const {
  SHELL, N2_PERMISSIONS, TAG, installWireTap, wireMark, sentSince, recvSince, uiPayloads, wireForget,
  openN2, waitN2, byTid, stats,
} = require('./helpers/n2-panel');

const BASE_PORT = 18781;
const CYCLES = 20;
// Pause after every step: a person's pace, longer than the 200 ms sidebar
// and dialog transitions. Event Timing counts until the next paint, so
// clicks fired back to back while a transition runs measure the transition
// (150-200 ms each in headless Chromium, handler work 0-2 ms), not the
// interaction.
const PACE_MS = 300;
// Plan C.1: Event Timing p95 of local interactions <= p95 of a no-op click
// + 16 ms. Event Timing runs until the frame is presented, which on a GPU
// compositor takes a few frames even for a click that does nothing, so the
// budget is the margin over that floor, not an absolute number.
const EVENT_TIMING_MARGIN_MS = 16;
const BASELINE_CLICKS = 20;

let PORT;
let proc;
let addonId;

test.beforeAll(async ({ browser }, testInfo) => {
  test.skip(!binaryExists(), 'tentaflow binary not built (target_shared/{release-fast,release,debug})');
  test.setTimeout(180_000);
  PORT = BASE_PORT + testInfo.workerIndex * 2;
  proc = startBinary({ port: PORT, db: `/tmp/e2e-addon-local-ui-${PORT}.db` });
  await waitForServer(PORT);
  const page = await browser.newPage({ ignoreHTTPSErrors: true });
  await loginAsAdmin(page, { port: PORT });
  // Deliberately WITHOUT ui.local.copy: the Copy test approves it itself.
  addonId = await installAddonInstance(page, {
    packageId: 'sdk-showcase', displayName: 'Showcase Local UI E2E', permissions: N2_PERMISSIONS,
  });
  await page.close();
});

test.afterAll(() => stopBinary(proc));

// ----- the panel as a user drives it -----

const tabButton = (page, id) => page.locator(`${SHELL} [data-testid="n2-tabs"] button[data-tab-id="${id}"]`);
const treeNode = (page, id) => page.locator(`${SHELL} [data-testid="n2-tree"] li[data-node-id="${id}"]`);
const treeCaret = (page, id) => treeNode(page, id).locator(':scope > .tf-tree__row > .tf-tree__caret');
const treeRow = (page, id) => treeNode(page, id).locator(':scope > .tf-tree__row');
const divider = (page) => page.locator(`${SHELL} [data-testid="n2-split"] > .tf-split__divider`);
const primaryPane = (page) => page.locator(`${SHELL} [data-testid="n2-split"] > .tf-split__pane--primary`);
const modal = (page) => page.locator(`${SHELL} tf-modal[data-testid="n2-modal"]`);
const confirmDialog = (page) => page.locator('tf-modal[data-sdk-confirm]');

async function activeTab(page) {
  return page.locator(`${SHELL} [data-testid="n2-tabs"] button[aria-selected="true"]`).getAttribute('data-tab-id');
}

async function paneWidth(page) {
  return Math.round((await primaryPane(page).boundingBox()).width);
}

async function dragSplit(page, dx) {
  const box = await divider(page).boundingBox();
  const x = box.x + box.width / 2;
  const y = box.y + Math.min(box.height / 2, 200);
  await page.mouse.move(x, y);
  await page.mouse.down();
  await page.mouse.move(x + dx / 2, y, { steps: 3 });
  await page.mouse.move(x + dx, y, { steps: 3 });
  await page.mouse.up();
}

async function setTab(page, id) {
  await tabButton(page, id).click();
  await expect.poll(() => activeTab(page)).toBe(id);
}

async function toggleNode(page, id, expanded) {
  await treeCaret(page, id).click();
  await expect(treeNode(page, id)).toHaveAttribute('aria-expanded', String(expanded));
}

// The persisted `__ui` values of this panel as stored (one localStorage key
// per server, user, addon and panel).
async function storedUi(page) {
  return page.evaluate(() => {
    const key = Object.keys(localStorage).find((k) => k.startsWith('tentaflow_addon_ui') && k.endsWith('|n2'));
    return key ? JSON.parse(localStorage.getItem(key)) : null;
  });
}

async function modalOpen(page) {
  return modal(page).evaluate((el) => el.hasAttribute('open'));
}

// Waits until the panel finished its own opening traffic (shell, modal body,
// the whole collection), so what is sent afterwards belongs to the test.
async function settle(page) {
  await expect.poll(async () => {
    const recv = uiPayloads(await recvSince(page, 0));
    const deltas = recv.filter((p) => p.tag === TAG.COLLECTION_DELTA);
    return deltas.some((d) => d.finalChunk);
  }, { timeout: 15_000, message: 'the rows collection never finished loading' }).toBe(true);
  await page.waitForTimeout(500);
}

// Event Timing: every interaction the page handles, max duration per
// interactionId. Entries below `durationThreshold` (16 ms, the minimum) are
// not reported, so an interaction without an entry took under 16 ms.
async function startEventTiming(page) {
  await page.evaluate(() => {
    window.__et = new Map();
    window.__etObserver = new PerformanceObserver((list) => {
      for (const e of list.getEntries()) {
        if (!e.interactionId) continue;
        const prev = window.__et.get(e.interactionId);
        if (!prev || e.duration > prev.duration) {
          const t = e.target && e.target.closest ? e.target.closest('[data-testid],[data-component-id],[data-tab-id],.tf-tree__row,.tf-split__divider,#sidebar-toggle,tf-button') : null;
          const target = t ? (t.dataset?.testid || t.dataset?.componentId || t.dataset?.tabId || t.id || t.className || t.tagName) : (e.target?.tagName ?? null);
          window.__et.set(e.interactionId, {
            name: e.name,
            duration: e.duration,
            target: String(target).slice(0, 40),
            processing: Math.round(e.processingEnd - e.processingStart),
            inputDelay: Math.round(e.processingStart - e.startTime),
          });
        }
      }
    });
    window.__etObserver.observe({ type: 'event', durationThreshold: 16, buffered: false });
    window.__etCount = 0;
    // Interactions as Event Timing defines them: a pointer tap and a key
    // press. Installed once per page; a new measurement only resets it.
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
    return { interactions: window.__etCount, slow: [...window.__et.values()] };
  });
}

// Sidebar and focus-mode state, for failure messages.
async function focusState(page) {
  return page.evaluate(async () => {
    const { sidebarShell } = await import('/js/lib/sidebar-shell.js');
    const { isFocusMode } = await import('/js/lib/addon-workspace.js');
    return JSON.stringify({
      cls: document.querySelector('.app').className,
      override: sidebarShell.hasOverride(),
      preference: sidebarShell.isPreferenceCollapsed(),
      focus: isFocusMode(),
      stored: localStorage.getItem('tentaflow_sidebar_collapsed'),
    });
  });
}

// The dashboard's own sidebar counters (app.js refreshNavCounts, every 30 s,
// whatever screen is open): exactly these five requests, sent together. They
// are not caused by the panel and are reported apart from it.
const NAV_COUNT_VARIANTS = new Set([
  'ServiceBody.ReqList', 'MeshNodeListRequest', 'ClusterListRequest', 'AddonsListRequest', 'IamBody.ReqListUsers',
]);

function classify(frames) {
  const heartbeat = frames.filter((f) => /heartbeat/i.test(f.variant));
  const navCounts = frames.filter((f) => NAV_COUNT_VARIANTS.has(f.variant));
  const addonUi = frames.filter((f) => f.variant === 'UiChannelCbor');
  const other = frames.filter((f) => !/heartbeat/i.test(f.variant) && !NAV_COUNT_VARIANTS.has(f.variant));
  return { heartbeat, navCounts, addonUi, other };
}

// Event Timing p95 over `interactions` user interactions, `durations` being
// the ones reported (>= 16 ms); the rest took under 16 ms (counted as 0).
function eventTimingP95(interactions, durations) {
  const under = Math.max(0, interactions - durations.length);
  const all = [...Array(under).fill(0), ...durations].sort((a, b) => a - b);
  return all.length ? all[Math.max(1, Math.ceil(0.95 * all.length)) - 1] : null;
}

test.describe('Addon local UI (N2, C.1)', () => {
  test.use({ viewport: { width: 1440, height: 1000 } });

  test('20 cycles of local interaction send nothing; persisted __ui survives a reload', async ({ page }) => {
    test.setTimeout(480_000);
    const errors = collectConsoleErrors(page);
    await page.addInitScript(installWireTap);
    await loginAsAdmin(page, { port: PORT });
    await openN2(page, addonId);
    await settle(page);
    await wireForget(page);

    // Baseline of the measurement itself: clicks on a heading with no
    // handler, at the pace of the cycles. In the cycles the pointer always
    // arrives from another control, so the click repaints that control's
    // hover state, and with GPU compositing a repainted frame is presented
    // 2-3 frames later. The asserted baseline takes the same path (the
    // pointer rests on a button first); clicks that repaint nothing are
    // measured too and only reported.
    const noOp = page.locator(`${SHELL} [data-component-id="n2-title"]`);
    await startEventTiming(page);
    for (let k = 0; k < BASELINE_CLICKS; k += 1) {
      await noOp.click();
      await page.waitForTimeout(PACE_MS);
    }
    const staticBaseline = await readEventTiming(page);
    await page.evaluate(() => window.__etObserver.disconnect());
    await startEventTiming(page);
    for (let k = 0; k < BASELINE_CLICKS; k += 1) {
      await byTid(page, 'n2-btn-modal').hover();
      await page.waitForTimeout(PACE_MS);
      await noOp.click();
      await page.waitForTimeout(PACE_MS);
    }
    const baseline = await readEventTiming(page);
    await page.evaluate(() => window.__etObserver.disconnect());

    // A font file is otherwise fetched when its first glyph or weight is
    // drawn, in the middle of the interactions.
    await page.evaluate(() => Promise.all([...document.fonts].map((f) => f.load())));
    const requests = [];
    page.on('request', (r) => requests.push(`${r.method()} ${r.url()}`));
    const wsBefore = await page.evaluate(() => window.__wire.sockets.length);
    await startEventTiming(page);
    const mark = await wireMark(page);
    const t0 = Date.now();

    const widths = [];
    let confirmations = 0;
    // Each step is followed by a human pause (see PACE_MS).
    const human = () => page.waitForTimeout(PACE_MS);
    for (let cycle = 0; cycle < CYCLES; cycle += 1) {
      // Tabs: all three, back to the first.
      for (const id of ['rows', 'limits', 'layout']) {
        await setTab(page, id);
        await human();
      }

      // Tree: expand and collapse a node, select one.
      await toggleNode(page, 'panels', true);
      await human();
      await toggleNode(page, 'panels', false);
      await human();
      const pick = cycle % 2 === 0 ? 'collections' : 'lanes';
      await treeRow(page, pick).click();
      await expect(byTid(page, 'n2-selected')).toContainText(pick);
      await human();

      // Split: drag out and back.
      const before = await paneWidth(page);
      await dragSplit(page, 60);
      await expect.poll(() => paneWidth(page)).toBeGreaterThan(before + 30);
      widths.push(await paneWidth(page));
      await human();
      await dragSplit(page, -60);
      await expect.poll(() => paneWidth(page)).toBeLessThan(before + 30);
      await human();

      // Dialog: open by button, close by its button; open by shortcut,
      // confirm locally (every 4th cycle), close.
      await byTid(page, 'n2-btn-modal').click();
      await expect.poll(() => modalOpen(page)).toBe(true);
      await human();
      await byTid(page, 'n2-btn-modal-close').click();
      await expect.poll(() => modalOpen(page)).toBe(false);
      await human();
      await page.locator(`${SHELL} [data-component-id="n2-title"]`).click();
      await page.keyboard.press('Alt+Shift+D');
      await expect.poll(() => modalOpen(page), { message: 'Alt+Shift+D did not open the dialog' }).toBe(true);
      await human();
      if (cycle % 4 === 0) {
        await byTid(page, 'n2-btn-confirm').click();
        await expect(confirmDialog(page)).toHaveCount(1);
        await human();
        await confirmDialog(page).locator('tf-button[data-action="confirm"]').click();
        await expect(confirmDialog(page)).toHaveCount(0);
        await expect(byTid(page, 'n2-modal-confirmed')).toContainText('true');
        confirmations += 1;
        await human();
      }
      await byTid(page, 'n2-btn-modal-close').click();
      await expect.poll(() => modalOpen(page)).toBe(false);
      await human();

      // Dashboard sidebar, then focus mode: on and off.
      await page.locator('#sidebar-toggle').click();
      await human();
      await page.locator('#sidebar-toggle').click();
      await human();
      await byTid(page, 'n2-btn-focus').click();
      await expect(page.locator('.app'), `cycle ${cycle}: focus on`).toHaveClass(/sidebar-collapsed/);
      await human();
      await byTid(page, 'n2-btn-focus').click();
      await expect(page.locator('.app'), `cycle ${cycle}: focus off ${await focusState(page)}`).not.toHaveClass(/sidebar-collapsed/);
      await human();
    }
    // Anything an interaction might have sent would be out by now.
    await page.waitForTimeout(1000);
    const elapsedS = Math.round((Date.now() - t0) / 1000);

    const sent = await sentSince(page, mark);
    const recv = await recvSince(page, mark);
    const et = await readEventTiming(page);
    const cls = classify(sent);
    const wsAfter = await page.evaluate(() => window.__wire.sockets.length);
    const durations = et.slow.map((e) => e.duration);
    const p95 = eventTimingP95(et.interactions, durations);
    const baseP95 = eventTimingP95(baseline.interactions, baseline.slow.map((e) => e.duration));
    const byName = {};
    for (const e of et.slow) (byName[e.name] ??= []).push(e.duration);
    const byTarget = {};
    for (const e of et.slow) (byTarget[e.target] ??= []).push(e.duration);
    const ownOrigin = `https://127.0.0.1:${PORT}`;
    const ownRequests = requests.filter((r) => r.includes(ownOrigin));
    const renderer = await page.evaluate(() => {
      const gl = document.createElement('canvas').getContext('webgl');
      const ext = gl && gl.getExtension('WEBGL_debug_renderer_info');
      return ext ? gl.getParameter(ext.UNMASKED_RENDERER_WEBGL) : null;
    });
    const report = {
      renderer,
      cycles: CYCLES,
      elapsed_s: elapsedS,
      confirmations,
      sent_frames_total: sent.length,
      sent_addon_ui_frames: cls.addonUi.length,
      sent_other_frames: cls.other.length,
      sent_heartbeats: cls.heartbeat.length,
      sent_dashboard_nav_count_frames: cls.navCounts.length,
      sent_variants: [...new Set(sent.map((f) => f.variant))],
      received_frames: recv.length,
      received_variants: [...new Set(recv.map((f) => f.variant))],
      http_requests: requests,
      new_websockets: wsAfter - wsBefore,
      event_timing: {
        interactions: et.interactions,
        over_16ms: durations.length,
        p95_ms: p95 == null ? null : (p95 === 0 ? '<16' : p95),
        by_event: Object.fromEntries(Object.entries(byName).map(([k, v]) => [k, stats(v)])),
        by_target: Object.fromEntries(Object.entries(byTarget).map(([k, v]) => [k, stats(v)])),
        slowest: [...et.slow].sort((a, b) => b.duration - a.duration).slice(0, 6),
        baseline_no_handler: {
          interactions: baseline.interactions,
          over_16ms: baseline.slow.length,
          p95_ms: baseP95 === 0 ? '<16' : baseP95,
        },
        baseline_no_handler_no_repaint: {
          interactions: staticBaseline.interactions,
          over_16ms: staticBaseline.slow.length,
          p95_ms: eventTimingP95(staticBaseline.interactions, staticBaseline.slow.map((e) => e.duration)),
        },
        budget_ms: (baseP95 ?? 0) + EVENT_TIMING_MARGIN_MS,
      },
      split_widths_after_drag: stats(widths),
    };
    console.log(`[addon-local-ui] ${JSON.stringify(report)}`);

    expect(cls.addonUi, 'addon UI messages sent during local interaction').toEqual([]);
    expect(cls.other, `frames sent during local interaction: ${JSON.stringify(cls.other.slice(0, 5))}`).toEqual([]);
    // A nav-count tick is five frames sent together, at most one per 30 s.
    expect(cls.navCounts.length % NAV_COUNT_VARIANTS.size, 'partial nav-count set').toBe(0);
    expect(cls.navCounts.length / NAV_COUNT_VARIANTS.size).toBeLessThanOrEqual(Math.ceil(elapsedS / 30));
    expect(ownRequests, 'HTTP requests to the node during local interaction').toEqual([]);
    expect(wsAfter - wsBefore, 'a new connection was opened').toBe(0);
    expect(et.interactions, 'interactions were counted').toBeGreaterThan(CYCLES * 10);
    // Durations come in 8 ms steps and the ones under 16 ms are not reported
    // (counted as 0), on both sides of the comparison.
    expect(baseline.interactions, 'baseline clicks were counted').toBe(BASELINE_CLICKS);
    expect(p95 ?? 0, `Event Timing p95 over the no-op baseline ${baseP95} ms + ${EVENT_TIMING_MARGIN_MS} ms`)
      .toBeLessThanOrEqual((baseP95 ?? 0) + EVENT_TIMING_MARGIN_MS);

    // ----- __ui persistence across a reload -----
    await setTab(page, 'rows');
    await setTab(page, 'layout');
    await toggleNode(page, 'lanes', true);
    await treeRow(page, 'lane-latest').click();
    await expect(byTid(page, 'n2-selected')).toContainText('lane-latest');
    await dragSplit(page, 120);
    const keptWidth = await paneWidth(page);
    // Confirmed is NOT persisted: after the reload it is back to false.
    await byTid(page, 'n2-btn-modal').click();
    await byTid(page, 'n2-btn-confirm').click();
    await confirmDialog(page).locator('tf-button[data-action="confirm"]').click();
    await expect(byTid(page, 'n2-confirmed')).toContainText('true');
    await byTid(page, 'n2-btn-modal-close').click();
    await setTab(page, 'limits');
    // The values are written to storage after a short coalescing delay;
    // reloading before that is the separate test below.
    await expect.poll(() => storedUi(page), { message: 'persisted __ui never reached storage' })
      .toMatchObject({ '__ui.n2_tab': 'limits', '__ui.tree_selected': 'lane-latest' });
    const stored = await storedUi(page);

    await page.reload();
    await waitN2(page);
    await expect.poll(() => activeTab(page), { message: 'tab not restored' }).toBe('limits');
    await expect(treeNode(page, 'lanes')).toHaveAttribute('aria-expanded', 'true');
    await expect.poll(() => paneWidth(page), { message: 'split width not restored' }).toBe(keptWidth);
    await setTab(page, 'layout');
    await expect(byTid(page, 'n2-selected')).toContainText('lane-latest');
    await expect(byTid(page, 'n2-confirmed')).toContainText('false');
    console.log(`[addon-local-ui] persisted ${JSON.stringify({ keptWidth, stored })}`);
    expect(errors, diagnostics(errors, proc)).toEqual([]);
  });

  // UiState writes persisted values 250 ms after a change and flushes them on
  // `pagehide` / hidden: a change made in that window right before a reload
  // (or closing the tab) must still reach storage.
  test('a persisted __ui change survives a reload made right after it', async ({ page }) => {
    test.setTimeout(120_000);
    await loginAsAdmin(page, { port: PORT });
    await openN2(page, addonId);
    await setTab(page, 'layout');
    await expect.poll(() => storedUi(page)).toMatchObject({ '__ui.n2_tab': 'layout' });
    await setTab(page, 'limits');
    const beforeReload = await storedUi(page);
    await page.reload();
    await waitN2(page);
    console.log(`[addon-local-ui] reload-race ${JSON.stringify({ stored_at_reload: beforeReload?.['__ui.n2_tab'], restored: await activeTab(page) })}`);
    await expect.poll(() => activeTab(page), { message: 'tab chosen right before the reload was lost' }).toBe('limits');
  });

  test('Copy: unapproved shows the notice; approved copies locally without a message', async ({ page, context }) => {
    test.setTimeout(180_000);
    const errors = collectConsoleErrors(page);
    await context.grantPermissions(['clipboard-read', 'clipboard-write'], { origin: `https://127.0.0.1:${PORT}` });
    await page.addInitScript(installWireTap);
    await loginAsAdmin(page, { port: PORT });
    await openN2(page, addonId);

    // Not approved: the body says why, there is no Copy button.
    await byTid(page, 'n2-btn-modal').click();
    await expect.poll(() => modalOpen(page)).toBe(true);
    await expect(byTid(page, 'n2-copy-unapproved')).toBeVisible();
    await expect(page.locator(`${SHELL} [data-testid="n2-btn-copy"]`)).toHaveCount(0);
    await byTid(page, 'n2-btn-modal-close').click();

    // The admin approves ui.local.copy for the addon (its default row).
    const res = await page.evaluate(async (id) => {
      const { ApiBinary } = await import('/js/protocol/api-binary-shim.js');
      return ApiBinary.action('addonPermissionDefaultSetRequest', { addonId: id, permissionId: 'ui.local.copy', grantMode: 'allow' });
    }, addonId);
    expect(res?.ok, `approval failed: ${JSON.stringify(res)}`).not.toBe(false);

    // A fresh open of the panel renders the body with Copy.
    await byTid(page, 'n2-btn-back').click();
    await expect(byTid(page, 'open-n2-demo')).toBeVisible({ timeout: 15_000 });
    await byTid(page, 'open-n2-demo').click();
    await waitN2(page);
    await settle(page);
    await treeRow(page, 'workspace').click();
    await expect(byTid(page, 'n2-selected')).toContainText('workspace');
    await byTid(page, 'n2-btn-modal').click();
    await expect.poll(() => modalOpen(page)).toBe(true);
    await expect(byTid(page, 'n2-btn-copy'), 'approved Copy button missing').toBeVisible({ timeout: 10_000 });
    await expect(page.locator(`${SHELL} [data-testid="n2-copy-unapproved"]`)).toHaveCount(0);

    await page.evaluate(() => navigator.clipboard.writeText('before-copy'));
    const mark = await wireMark(page);
    await byTid(page, 'n2-btn-copy').click();
    await expect.poll(() => page.evaluate(() => navigator.clipboard.readText()), { message: 'nothing copied' }).toBe('workspace');
    await page.waitForTimeout(500);
    const sent = classify(await sentSince(page, mark)).other;
    console.log(`[addon-local-ui] copy ${JSON.stringify({ copied: 'workspace', sent_frames: sent.length })}`);
    expect(sent, 'Copy sent a message').toEqual([]);
    expect(errors, diagnostics(errors, proc)).toEqual([]);
  });
});
