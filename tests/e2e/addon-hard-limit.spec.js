// =============================================================================
// File: tests/e2e/addon-hard-limit.spec.js
// Description: The 2 s hard limit of a serial-lane addon action (stage N2 of
//              docs/NOTATKI_PLAN.md, owner decision D1). On the sdk-showcase
//              "n2" demo a user clicks the deliberately slow action (~3 s of
//              work) and right after it the fast one on the same serial lane:
//              Core must cut the slow one at 2 s (ActionAck with AddonTimeout
//              0x1F03, a toast with the time-limit message and that error
//              code, owner decision D1), the lane must move
//              on to the fast one at once, the slow action must never count a
//              run, the fast one must.
// Example: npx playwright test --project=addon-hard-limit
// =============================================================================

const { test, expect } = require('@playwright/test');
const { startBinary, stopBinary, waitForServer, binaryExists } = require('./helpers/spawn');
const { loginAsAdmin } = require('./helpers/auth');
const { installAddonInstance, collectConsoleErrors, diagnostics } = require('./helpers/addon-setup');
const {
  SHELL, N2_PERMISSIONS, TAG, installWireTap, wireMark, recvSince, uiPayloads, openN2, byTid,
} = require('./helpers/n2-panel');

const BASE_PORT = 18701;
// tentaflow-sdk-spec error_code.rs: AddonTimeout.
const ADDON_TIMEOUT = 0x1F03;
const HARD_LIMIT_MS = 2000;
// The criterion of the task: the notice appears "around 2 s", well before the
// 3 s the slow action would need.
const TOAST_MAX_MS = 3000;

let PORT;
let proc;
let addonId;

test.beforeAll(async ({ browser }, testInfo) => {
  test.skip(!binaryExists(), 'tentaflow binary not built (target_shared/{release-fast,release,debug})');
  test.setTimeout(180_000);
  PORT = BASE_PORT + testInfo.workerIndex * 2;
  proc = startBinary({ port: PORT, db: `/tmp/e2e-addon-hard-limit-${PORT}.db` });
  await waitForServer(PORT);
  const page = await browser.newPage({ ignoreHTTPSErrors: true });
  await loginAsAdmin(page, { port: PORT });
  addonId = await installAddonInstance(page, {
    packageId: 'sdk-showcase', displayName: 'Showcase Hard Limit E2E', permissions: N2_PERMISSIONS,
  });
  await page.close();
});

test.afterAll(() => stopBinary(proc));

// The number shown by a counter text ("... 3" in any locale).
async function counter(page, id) {
  const text = await byTid(page, id).textContent();
  const m = /(\d+)\s*$/.exec(text.trim()) ?? /(\d+)/.exec(text);
  expect(m, `${id} shows no number: "${text}"`).toBeTruthy();
  return Number(m[1]);
}

test.describe('Addon action hard limit (N2, D1)', () => {
  test.use({ viewport: { width: 1440, height: 1000 } });

  test('slow serial action is cut at 2 s with a notice, the fast one behind it runs', async ({ page }) => {
    test.setTimeout(120_000);
    const errors = collectConsoleErrors(page);
    await page.addInitScript(installWireTap);
    await loginAsAdmin(page, { port: PORT });
    await openN2(page, addonId);
    await page.locator(`${SHELL} [data-testid="n2-tabs"]`).getByRole('tab', { name: /./ }).nth(2).click();
    await expect(byTid(page, 'n2-btn-slow')).toBeVisible();

    const limitText = await page.evaluate(async () => {
      const { I18n } = await import('/js/i18n.js');
      return I18n.t('addon.action_time_limit', { code: '0x1F03 AddonTimeout' });
    });
    expect(limitText).not.toContain('addon.action_time_limit');
    // D1: the notice carries the error code.
    expect(limitText).toContain('0x1F03 AddonTimeout');

    const runs = [];
    for (let round = 0; round < 3; round += 1) {
      const slowBefore = await counter(page, 'n2-slow-runs');
      const fastBefore = await counter(page, 'n2-fast-runs');
      // Each round starts with no notice of the previous one on screen.
      await expect(page.locator('.toast').filter({ hasText: limitText })).toHaveCount(0, { timeout: 15_000 });
      const toastsBefore = 0;
      const mark = await wireMark(page);

      // The user's two clicks, timed on the page clock from the first one.
      await page.evaluate(() => {
        window.__hl = { t0: null, toastAt: null, fastAt: null };
        window.addEventListener('click', () => { if (window.__hl.t0 == null) window.__hl.t0 = performance.now(); }, { capture: true, once: true });
      });
      await byTid(page, 'n2-btn-slow').click();
      await byTid(page, 'n2-btn-fast').click();
      await page.evaluate(({ limitText, fastBefore, toastsBefore }) => {
        const fastEl = () => document.querySelector('.addon-app-shell [data-testid="n2-fast-runs"]');
        const num = (el) => Number((/(\d+)\s*$/.exec((el?.textContent ?? '').trim()) ?? [])[1] ?? NaN);
        const check = () => {
          const h = window.__hl;
          const toasts = [...document.querySelectorAll('.toast')].filter((t) => t.textContent.includes(limitText)).length;
          if (h.toastAt == null && toasts > toastsBefore) h.toastAt = performance.now();
          if (h.fastAt == null && num(fastEl()) > fastBefore) h.fastAt = performance.now();
          if (h.toastAt == null || h.fastAt == null) requestAnimationFrame(check);
        };
        check();
        new MutationObserver(check).observe(document.body, { subtree: true, childList: true, characterData: true });
      }, { limitText, fastBefore, toastsBefore });

      // Both outcomes are awaited up to 10 s; what arrived is reported
      // before anything is asserted.
      await page.waitForFunction(() => window.__hl.toastAt != null && window.__hl.fastAt != null, null, { timeout: 10_000 })
        .catch(() => {});
      const timing = await page.evaluate(() => window.__hl);

      // The slow action never finished: its counter stays where it was, also
      // after the 3 s it would have needed.
      await page.waitForTimeout(1500);
      const slowAfter = await counter(page, 'n2-slow-runs');

      const acks = uiPayloads(await recvSince(page, mark)).filter((p) => p.tag === TAG.ACTION_ACK);
      const toastText = timing.toastAt == null
        ? ''
        : await page.locator('.toast').filter({ hasText: limitText }).last().textContent().catch(() => '');
      const run = {
        round,
        time_to_toast_ms: timing.toastAt == null ? null : Math.round(timing.toastAt - timing.t0),
        time_to_fast_result_ms: timing.fastAt == null ? null : Math.round(timing.fastAt - timing.t0),
        fast_after_toast_ms: timing.toastAt == null || timing.fastAt == null ? null : Math.round(timing.fastAt - timing.toastAt),
        acks: acks.map((a) => ({ status: a.status, errorCode: a.errorCode == null ? null : `0x${a.errorCode.toString(16)}`, t: Math.round(a.t - timing.t0) })),
        slow_runs: [slowBefore, slowAfter],
        fast_runs: [fastBefore, await counter(page, 'n2-fast-runs')],
        toast_text: toastText.trim(),
        toast_shows_error_code: /0x1f03|AddonTimeout|1F03/i.test(toastText),
      };
      runs.push(run);
      console.log(`[addon-hard-limit] ${JSON.stringify(run)}`);

      expect(timing.toastAt, `round ${round}: no time-limit notice\n${diagnostics(errors, proc)}`).not.toBeNull();
      expect(timing.fastAt, `round ${round}: the fast action never showed its result`).not.toBeNull();
      expect(run.toast_shows_error_code, `round ${round}: the notice does not name the error code`).toBe(true);
      expect(slowAfter, 'the cut slow action must not count a run').toBe(slowBefore);
      expect(run.time_to_toast_ms, 'time-limit notice later than the criterion').toBeLessThan(TOAST_MAX_MS);
      expect(run.time_to_toast_ms, 'notice before the 2 s limit could have fired').toBeGreaterThanOrEqual(HARD_LIMIT_MS - 50);
      const failedAck = acks.find((a) => a.errorCode === ADDON_TIMEOUT);
      expect(failedAck, `no ActionAck with AddonTimeout 0x1F03: ${JSON.stringify(run.acks)}`).toBeTruthy();
      expect(failedAck.status).not.toBe('ok');
      expect(acks.filter((a) => a.status === 'ok').length, 'the fast action was acknowledged ok').toBe(1);
      // The lane moved on right after the cut: the fast action's result shows
      // well within one fast round after the notice.
      expect(run.fast_after_toast_ms, 'the fast action waited long after the cut').toBeLessThan(1000);
    }

    console.log(`[addon-hard-limit] summary ${JSON.stringify({
      time_to_toast_ms: runs.map((r) => r.time_to_toast_ms),
      fast_after_toast_ms: runs.map((r) => r.fast_after_toast_ms),
    })}`);
    expect(errors, diagnostics(errors, proc)).toEqual([]);
  });
});
