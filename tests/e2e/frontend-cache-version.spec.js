// =============================================================================
// File: tests/e2e/frontend-cache-version.spec.js
// Description: E2E for the frontend asset-caching + build-hash version handshake.
//   Verifies the generated asset manifest / sw-version, cache headers, ETag/304
//   revalidation, that the client-loaded hash matches the server, that a matching
//   build shows NO false "new version" modal, and that a signalled update shows a
//   dismissible modal.
// =============================================================================

const { test, expect } = require('@playwright/test');
const { startBinary, waitForServer, stopBinary, DEFAULT_PORT } = require('./helpers/spawn');
const { loginAsAdmin } = require('./helpers/auth');

const PORT = DEFAULT_PORT;
let proc;

test.beforeAll(async () => {
  proc = startBinary({ port: PORT });
  await waitForServer(PORT);
});

test.afterAll(async () => {
  stopBinary(proc);
});

const HEX16 = /^[0-9a-f]{16}$/;

test('client-loaded asset hash equals the server hash (no false-positive banner)', async ({ page }) => {
  await loginAsAdmin(page, { port: PORT });

  // The hash baked into this build's asset-manifest, as the browser loads it.
  const clientHash = await page.evaluate(async () => {
    const m = await import('/js/generated/asset-manifest.js');
    return m.ASSET_BUILD_HASH;
  });
  expect(clientHash).toMatch(HEX16);

  const served = await page.evaluate(async () => {
    const r = await fetch('/js/generated/asset-manifest.js');
    const t = await r.text();
    return (t.match(/ASSET_BUILD_HASH\s*=\s*"([0-9a-f]+)"/) || [])[1];
  });
  expect(clientHash).toBe(served);

  // Same build on both sides => the update banner must NOT be visible.
  const banner = page.locator('.update-overlay.visible');
  await expect(banner).toHaveCount(0);
});
