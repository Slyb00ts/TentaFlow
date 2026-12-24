// =============================================================================
// File: mockups_unified/lib/shot.mjs
// Purpose: Pictures of a mockup on a desktop and on a phone. The phone is a real
//          touch context (pointer: coarse), so the touch sizes are the true ones.
// Usage:   node mockups_unified/lib/shot.mjs <page> <out-dir> [--only=id,id] [--phone|--desktop]
//          One picture per `section[id]` of the page, or the whole viewport when
//          the page has none. Uses the installed Chrome.
// =============================================================================
import { createRequire } from 'node:module';
import { mkdirSync } from 'node:fs';
import { join } from 'node:path';
import { ROOT, serve } from './serve.mjs';

const { chromium } = createRequire(join(process.env.TF_E2E || join(ROOT, 'tests', 'e2e'), '/'))('playwright-core');
const args = process.argv.slice(2);
const [page, out] = args.filter((a) => !a.startsWith('--'));
const only = args.find((a) => a.startsWith('--only='))?.slice(7).split(',');
const sizes = [
  { name: 'desktop', viewport: { width: 1440, height: 1500 } },
  { name: 'phone', viewport: { width: 390, height: 844 }, hasTouch: true, isMobile: true, deviceScaleFactor: 2 },
].filter((s) => !args.some((a) => a === '--phone' || a === '--desktop') || args.includes(`--${s.name}`));

mkdirSync(out, { recursive: true });
const { server, url } = await serve();
const browser = await chromium.launch({ channel: 'chrome', headless: true });
// Several tabs share the sections of a page, so a whole catalogue takes seconds.
const TABS = 4;
await Promise.all(sizes.flatMap(({ name, ...options }) => Array.from({ length: TABS }, async (_, lane) => {
  const context = await browser.newContext({ ...options, locale: 'pl-PL' });
  const tab = await context.newPage();
  tab.on('pageerror', (e) => lane || console.log(`[${name}] page error: ${e.message}`));
  tab.on('console', (m) => lane || (m.type() === 'error' && console.log(`[${name}] console: ${m.text().slice(0, 300)}`)));
  await tab.goto(`${url}/mockups_unified/${page}`);
  await tab.waitForFunction(() => document.documentElement.dataset.ready === '1', null, { timeout: 30000 });
  const ids = (await tab.$$eval('section[id]', (s) => s.map((e) => e.id))).filter((id) => !only || only.includes(id));
  const mine = (ids.length ? ids : [null]).filter((_, i) => i % TABS === lane);
  if (mine.length) await tab.waitForTimeout(1000);
  for (const id of mine) {
    // Things drawn only while on screen (a graph, a face) have to be on screen.
    if (id) { await tab.$eval(`section[id="${id}"]`, (e) => e.scrollIntoView()); await tab.waitForTimeout(500); }
    const clip = id && await tab.$eval(`section[id="${id}"]`, (e) => {
      const r = e.getBoundingClientRect();
      return { x: 0, y: r.top + scrollY, width: innerWidth, height: r.height };
    });
    await tab.screenshot({ path: join(out, `${name}-${id || 'page'}.png`), ...(clip && { fullPage: true, clip }) });
  }
  if (!lane) {
    const wide = await tab.evaluate(() => document.documentElement.scrollWidth - innerWidth);
    if (wide > 0) console.log(`[${name}] the page is ${wide}px wider than the screen`);
  }
  await context.close();
})));
await browser.close();
server.close();
