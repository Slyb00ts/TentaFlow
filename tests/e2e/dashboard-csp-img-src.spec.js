// =============================================================================
// File: tests/e2e/dashboard-csp-img-src.spec.js
// Description: Privacy rule for images (stage N4 of docs/NOTATKI_PLAN.md, plan
//              docs/robocze/notatki-n4/plan-n4.md A.6.4 and C.7): the dashboard
//              HTML carries a CSP whose img-src admits only the own origin,
//              data: and blob:, and a page rendering markdown with an external
//              image sends no request to that host - neither through the
//              Markdown renderer (placeholder) nor through a raw <img> (CSP).
// Example: npx playwright test --project=dashboard-csp-img-src
// =============================================================================

const { test, expect } = require('@playwright/test');
const { startBinary, stopBinary, waitForServer, binaryExists } = require('./helpers/spawn');

const BASE_PORT = 18671;
const FOREIGN_HOST = 'external.example';

let PORT;
let proc;

test.beforeAll(async ({}, testInfo) => {
  test.skip(!binaryExists(), 'tentaflow binary not built (target_shared/{release-fast,release,debug})');
  PORT = BASE_PORT + testInfo.workerIndex * 2;
  proc = startBinary({ port: PORT, db: `/tmp/e2e-csp-img-src-${PORT}.db` });
  await waitForServer(PORT);
});

test.afterAll(async () => {
  stopBinary(proc);
});

test('dashboard CSP keeps images on the own origin', async ({ page }) => {
  const base = `https://127.0.0.1:${PORT}`;
  // Chromium reports a CSP-blocked load as a request that fails before the
  // network; everything else aimed at the foreign host is a leak.
  const foreign = [];
  page.on('request', (req) => {
    if (new URL(req.url()).host === FOREIGN_HOST) foreign.push(req);
  });

  const response = await page.goto(`${base}/`);
  const csp = response.headers()['content-security-policy'] ?? '';
  expect(csp).toContain("img-src 'self' data: blob:");

  const result = await page.evaluate(async (host) => {
    const violations = [];
    document.addEventListener('securitypolicyviolation', (e) => {
      violations.push({ directive: e.effectiveDirective, uri: e.blockedURI });
    });
    const { ComponentRenderer } = await import('/js/sdk-runtime/component-renderer.js');
    const { bootstrapSdkRuntime } = await import('/js/sdk-runtime/bootstrap.js');
    const { StateStore } = await import('/js/sdk-runtime/state-store.js');
    const { MARKDOWN_TAG } = await import('/js/sdk-runtime/data-markdown-renderer.js');
    bootstrapSdkRuntime();
    const engine = new ComponentRenderer({
      store: new StateStore({ addon_id: 'a', panel_id: 'p', panel_epoch: 1n }),
      eventDispatcher: { emit() {} },
      locale: 'en-US',
    });
    const md = engine.render({
      tag: MARKDOWN_TAG,
      id: 'md',
      fields: [
        [0, { kind: 'literal', value: `Text ![chart](https://${host}/md.png)` }],
        [1, ['image']],
        [3, 'self'],
      ],
      handlers: null, bind: null, a11y: null, visibility: null, test_id: null,
    });
    document.body.appendChild(md);
    // A raw <img> stands for any renderer that would still load it directly.
    const raw = document.createElement('img');
    raw.src = `https://${host}/raw.png`;
    document.body.appendChild(raw);
    await new Promise((r) => setTimeout(r, 500));
    return {
      mdImages: md.querySelectorAll('img').length,
      placeholder: md.querySelector('.tf-markdown__image-external')?.textContent ?? null,
      violations,
    };
  }, FOREIGN_HOST);

  expect(result.mdImages).toBe(0);
  expect(result.placeholder).toContain('chart');
  expect(result.violations.some((v) => v.directive === 'img-src' && v.uri.includes(FOREIGN_HOST))).toBe(true);
  expect(foreign.map((r) => new URL(r.url()).pathname)).not.toContain('/md.png');
  for (const req of foreign) {
    expect(await req.response()).toBeNull();
    // Chromium names a load refused by CSP `csp` (no response, no socket).
    expect(req.failure()?.errorText).toBe('csp');
  }
});
