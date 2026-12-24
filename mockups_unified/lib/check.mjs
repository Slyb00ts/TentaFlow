// =============================================================================
// File: mockups_unified/lib/check.mjs
// Purpose: Measures a mockup instead of trusting the eye: what sticks out of its
//          card, text cut without an ellipsis, heights outside the system,
//          things of one row that are not centred on one line, and targets too
//          small for a finger. Prints one line per finding.
// Usage:   node mockups_unified/lib/check.mjs [page]     (default controls.html)
// =============================================================================
import { createRequire } from 'node:module';
import { join } from 'node:path';
import { ROOT, serve } from './serve.mjs';

const { chromium } = createRequire(join(process.env.TF_E2E || join(ROOT, 'tests', 'e2e'), '/'))('playwright-core');
const page = process.argv[2] || 'controls.html';
const { server, url } = await serve();
const browser = await chromium.launch({ channel: 'chrome', headless: true });

function measure(phone) {
  const out = [];
  const px = (v) => Math.round(v * 10) / 10;
  const token = (name) => parseFloat(getComputedStyle(document.documentElement).getPropertyValue(name));
  const heights = [token('--tf-control-sm'), token('--tf-control'), token('--tf-control-lg')];
  const name = (e) => `${e.tagName.toLowerCase()}${e.id ? `#${e.id}` : ''}${typeof e.className === 'string' && e.className ? `.${e.className.trim().split(/\s+/).slice(0, 2).join('.')}` : ''} "${(e.textContent || e.getAttribute('placeholder') || '').trim().replace(/\s+/g, ' ').slice(0, 24)}"`;
  const seen = (e) => { const r = e.getBoundingClientRect(); const s = getComputedStyle(e); return r.width > 0 && r.height > 0 && s.visibility !== 'hidden' && s.opacity !== '0'; };
  const boxes = [...document.querySelectorAll('.mu-box, [data-check]')];
  if (document.documentElement.scrollWidth > innerWidth) out.push(`page is ${document.documentElement.scrollWidth - innerWidth}px wider than the screen`);
  for (const box of boxes) {
    const title = `${box.closest('section')?.id || ''} / ${box.querySelector('.mu-cap')?.firstChild?.textContent || ''}`;
    const edge = box.getBoundingClientRect();
    for (const e of box.querySelectorAll('*')) {
      if (!seen(e) || e.closest('svg') !== null && e.tagName !== 'svg') continue;
      const r = e.getBoundingClientRect(); const s = getComputedStyle(e);
      let clipped = false;
      for (let p = e.parentElement; p && p !== box; p = p.parentElement) if (getComputedStyle(p).overflowX !== 'visible') { clipped = true; break; }
      if (!clipped && s.position !== 'fixed' && (r.right > edge.right + 1 || r.left < edge.left - 1 || r.bottom > edge.bottom + 1)) out.push(`${title}: sticks out ${name(e)}`);
      const textOnly = e.childNodes.length && [...e.childNodes].every((n) => n.nodeType === 3);
      if (textOnly && s.overflowX === 'hidden' && s.textOverflow !== 'ellipsis' && e.scrollWidth > e.clientWidth + 1) out.push(`${title}: text cut ${name(e)}`);
      if (e.matches('button, .tf-input-wrap, .tf-select-selected, .tf-searchbox, .tf-segmented')) {
        const reach = getComputedStyle(e, '::before'); const grow = reach.position === 'absolute' && reach.content !== 'none' ? -2 * parseFloat(reach.top) || 0 : 0;
        const h = px(r.height);
        if (e.matches('.tf-btn, .tf-input-wrap, .tf-searchbox, .tf-segmented') && !heights.some((v) => Math.abs(v - h) < 0.6) && h < heights[2] * 1.4) out.push(`${title}: height ${h} ${name(e)}`);
        if (phone && h + grow < 28 && e.matches('button:not([data-variant="link"], .tf-btn-link)')) out.push(`${title}: small for a finger ${h} ${name(e)}`);
      }
    }
    for (const row of box.querySelectorAll('.mu-row, .tf-toolbar')) {
      const items = [...row.children].filter(seen).map((e) => { const r = e.getBoundingClientRect(); return { e, top: r.top, mid: r.top + r.height / 2, bottom: r.bottom }; });
      if (getComputedStyle(row).alignItems !== 'center') continue;
      const lines = [];
      for (const i of items) { const l = lines.find((x) => i.mid > x[0].top && i.mid < x[0].bottom); if (l) l.push(i); else lines.push([i]); }
      for (const l of lines) for (const i of l) if (Math.abs(i.mid - l[0].mid) > 0.75) out.push(`${title}: off the line by ${px(i.mid - l[0].mid)} ${name(i.e)}`);
    }
  }
  return [...new Set(out)];
}

await Promise.all([['desktop', { viewport: { width: 1440, height: 900 } }], ['phone', { viewport: { width: 390, height: 844 }, hasTouch: true, isMobile: true }]].map(async ([label, options]) => {
  const tab = await (await browser.newContext({ ...options, locale: 'pl-PL' })).newPage();
  tab.on('pageerror', (e) => console.log(`[${label}] page error: ${e.message}`));
  tab.on('console', (m) => m.type() === 'error' && !m.text().includes('404') && console.log(`[${label}] console: ${m.text().slice(0, 300)}`));
  tab.on('response', (r) => r.status() === 404 && console.log(`[${label}] missing: ${new URL(r.url()).pathname}`));
  await tab.goto(`${url}/mockups_unified/${page}`);
  await tab.waitForFunction(() => document.documentElement.dataset.ready === '1', null, { timeout: 20000 });
  await tab.waitForTimeout(800);
  for (const line of await tab.evaluate(measure, label === 'phone')) console.log(`[${label}] ${line}`);
}));
await browser.close();
server.close();
