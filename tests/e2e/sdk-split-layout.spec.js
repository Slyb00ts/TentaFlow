// =============================================================================
// File: tests/e2e/sdk-split-layout.spec.js
// Description: Layout regression of the SDK Split (0x0105) under the real
//              controls.css: a vertical Split whose parent sizes it by its
//              content (the Notes editor inside an Inspector body) must give
//              its secondary pane the content's height, so a click on a field
//              in that pane reaches the field. With a zero flex-basis the pane
//              collapsed to 0 px and its overflow clipped the whole editor: it
//              stayed painted, but every click fell through to the column
//              behind it. Needs no node; layout cannot be measured in happy-dom.
// Example: npx playwright test --project=sdk-split-layout
// =============================================================================

const { test, expect } = require('@playwright/test');
const fs = require('node:fs');
const path = require('node:path');

const CONTROLS_CSS = fs.readFileSync(path.resolve(__dirname, '../../tentaflow-core/www/css/controls.css'), 'utf8');

// Markup as renderSplit / renderInspector build it: an empty primary pane (the
// hidden conflict slot) above the editor pane.
function page(parent) {
  return `<!doctype html><html><head><meta charset="utf-8"><style>${CONTROLS_CSS}</style></head>
    <body style="margin:0">${parent(`
      <div class="tf-split tf-split--vertical tf-split--divider-none" data-testid="split">
        <div class="tf-split__pane tf-split__pane--primary"></div>
        <div class="tf-split__divider"></div>
        <div class="tf-split__pane tf-split__pane--secondary" data-testid="pane">
          <div style="display:flex;flex-direction:column;gap:8px">
            <textarea data-testid="field" style="height:40px"></textarea>
            <div style="height:400px"></div>
            <button data-testid="below">Below</button>
          </div>
        </div>
      </div>`)}</body></html>`;
}

test('a vertical Split sized by its content keeps its secondary pane clickable', async ({ page: p }) => {
  await p.setContent(page((split) => `<aside class="tf-inspector" style="height:auto">
    <div class="tf-inspector__body" style="display:block">${split}</div></aside>`));
  const pane = await p.getByTestId('pane').boundingBox();
  expect(pane.height, 'the secondary pane collapsed').toBeGreaterThan(440);
  for (const id of ['field', 'below']) {
    const target = p.getByTestId(id);
    await target.scrollIntoViewIfNeeded();
    const hit = await target.evaluate((el) => {
      const r = el.getBoundingClientRect();
      return document.elementFromPoint(r.x + r.width / 2, r.y + r.height / 2) === el;
    });
    expect(hit, `a click on ${id} lands on another element`).toBe(true);
  }
});
