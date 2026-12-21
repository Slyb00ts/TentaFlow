// ============ File: relation-graph-benchmark.mjs - Measure the SDK graph with its real shaders and worker ============
//
// Requires the generated protocol-wasm assets. Run from the repository root:
// node tests/e2e/relation-graph-benchmark.mjs [5000 20000 50000]

import assert from 'node:assert/strict';
import { readFile } from 'node:fs/promises';
import { chromium } from 'playwright';

const assets = new URL('../../tentaflow-core/www/', import.meta.url);
const html = await readFile(new URL('index.html', assets), 'utf8');
const sprite = html.match(/<svg [^>]+data-role="sprite">[\s\S]*?<\/svg>/)[0];
const sizes = process.argv.length > 2 ? process.argv.slice(2).map(Number) : [5000, 20000, 50000];
const errors = [];
// The headless shell otherwise picks SwiftShader even on Apple silicon.
const browser = await chromium.launch({
  args: process.platform === 'darwin' ? ['--enable-gpu', '--use-angle=metal'] : ['--enable-gpu'],
});
try {
  const page = await browser.newPage({ viewport: { width: 1280, height: 800 }, locale: 'pl' });
  console.log('Chromium ' + browser.version() + ', ' + process.platform + ' ' + process.arch);
  page.on('pageerror', e => { errors.push(e); console.error(e); });
  await page.route('**/*', route => {
    const url = new URL(route.request().url());
    if (url.origin !== 'https://graph.test') return route.abort();
    if (url.pathname === '/') {
      return route.fulfill({ contentType: 'text/html', body: `<!doctype html><meta charset="utf-8">
        <link rel="stylesheet" href="/css/controls.css">
        <style>body { margin: 0; background: var(--tf-bg); font-family: system-ui; }
        tf-relation-graph { box-sizing: border-box; height: 100dvh; }</style>
        ${sprite}<tf-relation-graph controls></tf-relation-graph>` });
    }
    const asset = new URL(url.pathname.slice(1), assets);
    return asset.href.startsWith(assets.href) ? route.fulfill({ path: asset.pathname }) : route.abort();
  });
  await page.goto('https://graph.test/');
  await page.evaluate(async () => {
    localStorage.setItem('tf-sfx-enabled', '0');
    const { I18n } = await import('/js/i18n.js');
    await I18n.init();
    const wasm = await import('/js/protocol/wasm_glue.js');
    await wasm.default();
    const { installFoldTable } = await import('/js/sdk-runtime/collection-query.js');
    installFoldTable(wasm.foldTable());
    await import('/js/components/tf-relation-graph.js');
    window.graph = document.querySelector('tf-relation-graph');
  });
  await page.waitForFunction(() => window.graph._visible, null, { timeout: 5000 });
  assert.equal(await page.evaluate(() => Boolean(window.graph._surface?.gl)), true, 'WebGL2 required for the drawing benchmark');
  console.log(await page.evaluate(() => {
    const gl = window.graph._surface.gl;
    const info = gl.getExtension('WEBGL_debug_renderer_info');
    return info ? gl.getParameter(info.UNMASKED_RENDERER_WEBGL) : gl.getParameter(gl.RENDERER);
  }));

  for (const n of sizes) {
    const stats = await page.evaluate(async n => {
      let graph = window.graph;
      const frame = () => new Promise(resolve => requestAnimationFrame(resolve));
      let seed = 501;
      const random = () => (seed = Math.imul(1664525, seed) + 1013904223 >>> 0) / 4294967296;
      const groupSize = Math.min(250, n);
      const nodes = Array.from({ length: n }, (_, i) => ({
        id: 'n' + i,
        label: ['Rozmowa', 'Przetwarzanie', 'Wdrożenie', 'Założenia', 'Projekt'][i % 5] + ' · ' + i,
        nodeType: ['note', 'person', 'tag', 'project', 'entity'][i % 5],
        group: Math.floor(i / groupSize),
        owner: 'Autor ' + i % 11,
        folder: 'Folder ' + i % 19,
        date: Date.UTC(2026, 0, 1 + i % 365),
      }));
      const edges = Array.from({ length: n * (n === 5000 ? 4 : 5) }, (_, i) => {
        const a = i % n;
        const start = Math.floor(a / groupSize) * groupSize;
        const b = random() < 0.9 ? start + Math.floor(random() ** 2 * groupSize) : Math.floor(random() * n);
        return {
          id: 'e' + i, sourceId: nodes[a].id, targetId: nodes[b < n && b !== a ? b : (a + 1) % n].id,
          edgeType: ['relation', 'wiki-link', 'bridge'][i % 3], weight: random(),
        };
      });
      const data = { nodes, edges, scope: 'benchmark-' + n };
      const t0 = performance.now();
      graph.setGraph(data);
      const buildMs = performance.now() - t0;
      await frame();
      const coldMs = performance.now() - t0;
      while (graph._worker) {
        if (performance.now() - t0 > 60000) throw new Error('layout exceeded one minute');
        await frame();
      }
      const layoutMs = performance.now() - t0;
      const gl = graph._surface.gl;
      const calls = ['texSubImage2D', 'bufferData', 'bufferSubData', 'drawArraysInstanced'];
      let bytes = 0, draws = 0;
      const gpu = () => {
        const stats = { bytes, draws };
        bytes = draws = 0;
        return stats;
      };
      for (const key of calls) {
        const fn = gl[key];
        gl[key] = function(...args) {
          if (key === 'drawArraysInstanced') draws++;
          else {
            const data = args[key === 'bufferData' ? 1 : key === 'bufferSubData' ? 2 : 8];
            bytes += data.byteLength;
          }
          return fn.apply(this, args);
        };
      }
      const t1 = performance.now();
      const previous = graph;
      graph = window.graph = document.createElement('tf-relation-graph');
      graph.controls = true;
      previous.remove();
      graph.setGraph(data);
      document.body.append(graph);
      while (!graph.querySelector('canvas.tf-graph-gl')) {
        if (performance.now() - t1 > 5000) throw new Error('remount timed out');
        await frame();
      }
      if (graph._worker) throw new Error('cached layout started another worker');
      const warmMs = performance.now() - t1;
      const upload = { mount: gpu() };
      const lookup = performance.now();
      const count = graph.search('wdrozenie').length;
      const searchMs = performance.now() - lookup;
      await frame();
      upload.search = gpu();
      graph.search('');
      const filter = performance.now();
      graph.setFilters({ centerId: 'n20', depth: 2, minWeight: 0.25 });
      const filterMs = performance.now() - filter;
      await frame();
      upload.filter = gpu();
      graph.setFilters();
      graph.fitView();
      const intervals = [];
      let prev = await frame();
      gpu();
      for (let i = 0; i < 120; i++) {
        graph.zoomBy(i < 60 ? 1.012 : 1 / 1.012);
        const now = await frame();
        if (i >= 5) intervals.push(now - prev);
        prev = now;
      }
      const fps = 1000 * intervals.length / intervals.reduce((a, b) => a + b);
      upload.zoom = gpu();
      const p95Ms = intervals.sort((a, b) => a - b)[Math.floor(intervals.length * 0.95)];
      const index = Math.min(20, n - 1);
      graph.selectedNodeId = nodes[index].id;
      graph._ui.toggleFilters(true);
      await frame();
      upload.select = gpu();
      const control = graph.querySelector('.tf-graph-filters select');
      control.focus();
      const before = graph._graph;
      const title = graph.querySelector('.tf-graph-detail .tf-graph-title');
      const label = title.firstChild;
      const canvas = graph.querySelector('canvas.tf-graph-gl');
      const mutations = new MutationObserver(() => {});
      mutations.observe(graph, { attributes: true, childList: true, subtree: true, characterData: true });
      // Real edits also advance the timestamp. Keep the date inside the
      // timeline's existing range to isolate the one visible text change.
      const edit = { ...nodes[index], label: 'Korekta', date: nodes[index].date + 1000 };
      const patchStart = performance.now();
      graph.patchGraph({ nodes: [edit] });
      const patchMs = performance.now() - patchStart;
      const recorded = mutations.takeRecords();
      mutations.disconnect();
      if (before !== graph._graph || graph._worker || !canvas.isConnected || document.activeElement !== control) {
        throw new Error('an edit restarted layout, replaced a canvas or stole filter focus');
      }
      if (title.firstChild !== label || title.textContent !== edit.label || recorded.length !== 1
          || recorded[0].target !== label || recorded[0].type !== 'characterData') {
        throw new Error('an edit mutated unrelated DOM: ' + recorded.map(record =>
          record.target.localName + '.' + record.target.className + '/' + record.attributeName).join(', '));
      }
      await frame();
      upload.title = gpu();
      graph.patchGraph({ edges: [{ ...edges[index], weight: 0.35 }] });
      await frame();
      upload.edge = gpu();

      // Some addons bind a full snapshot on every host update. A save
      // inside an active timeline range cannot invalidate its mask.
      graph.setFilters({ from: nodes[index].date });
      await frame();
      gpu();
      const mask = before.edgeVisible;
      const repeated = graph.nodes.slice();
      repeated[index] = { ...edit, date: edit.date + 1000 };
      mutations.observe(graph, { attributes: true, childList: true, subtree: true, characterData: true });
      graph.setGraph({ scope: data.scope, nodes: repeated, edges: graph.edges.slice() });
      const unchanged = mutations.takeRecords().length === 0;
      mutations.disconnect();
      await frame();
      const replay = gpu();
      if (!unchanged || graph._graph !== before || graph._worker || before.edgeVisible !== mask
          || replay.bytes || replay.draws || document.activeElement !== control) {
        throw new Error('an unchanged visible date invalidated the graph');
      }
      graph.patchGraph({ nodes: [{ ...edit, date: nodes[index].date - 1 }] });
      if (before.visible[index]) throw new Error('a save across the date boundary left stale visibility');
      for (const key of calls) delete gl[key];
      graph._ui.toggleFilters(false);
      return { nodes: n, edges: edges.length, buildMs, coldMs, layoutMs, warmMs, searchMs, filterMs, count, fps, p95Ms,
        patchMs, mutations: recorded.length, upload, error: gl.getError(), available: !graph._unavailable };
    }, n);
    assert.equal(stats.available, true);
    assert.equal(stats.error, 0);
    assert.ok(stats.count > 0);
    assert.equal(stats.mutations, 1);
    const texels = Math.ceil(n / 256) * 256;
    assert.deepEqual(stats.upload, {
      mount: { bytes: texels * 13 + stats.edges * 13, draws: 2 },
      search: { bytes: texels, draws: 2 },
      filter: { bytes: texels + stats.edges, draws: 2 },
      zoom: { bytes: 0, draws: 240 },
      select: { bytes: texels, draws: 2 },
      title: { bytes: 0, draws: 0 },
      edge: { bytes: 4, draws: 2 },
    });
    console.log(JSON.stringify(stats, (_, v) => typeof v === 'number' ? Math.round(v * 10) / 10 : v));
  }

  // These samples inspect the actual GPU output, not the label overlay. In
  // particular a manual drag edits the existing CPU position buffer in place.
  await page.emulateMedia({ reducedMotion: 'reduce' });
  await page.evaluate(() => {
    const graph = document.createElement('tf-relation-graph');
    graph.controls = true;
    graph.layout = 'manual';
    graph.setGraph({
      nodes: [{ id: 'a', x: -180, y: 0 }, { id: 'b', x: 180, y: 0 }],
      edges: [{ id: 'ab', sourceId: 'a', targetId: 'b', edgeType: 'relation', weight: 1 }],
    });
    window.graph.replaceWith(graph);
    window.graph = graph;
    window.readPixel = (x, y) => {
      const gl = graph._surface.gl;
      const pixel = new Uint8Array(4);
      gl.readPixels(x, gl.drawingBufferHeight - 1 - y, 1, 1, gl.RGBA, gl.UNSIGNED_BYTE, pixel);
      return pixel[3];
    };
  });
  await page.waitForFunction(() => window.graph.querySelector('canvas.tf-graph-gl') != null);
  const p = await page.evaluate(() => {
    const { x, y, k } = window.graph._view;
    const bounds = window.graph._canvas.getBoundingClientRect();
    return { x: x - 180 * k, y, left: bounds.left, top: bounds.top };
  });
  const line = await page.evaluate(async () => {
    const g = window.graph;
    const { x, y } = g._view;
    const samples = [window.readPixel(x, y)];
    for (const mask of [{ edgeTypes: [] }, {}]) {
      g.setFilters(mask);
      await new Promise(resolve => requestAnimationFrame(resolve));
      samples.push(window.readPixel(x, y));
    }
    return samples;
  });
  assert.ok(line[0] > 0 && line[1] === 0 && line[2] === line[0], 'edge mask must be uploaded on every filter change');
  await page.mouse.move(p.x + p.left, p.y + p.top);
  await page.mouse.down();
  await page.mouse.move(p.x + p.left, p.y + p.top + 80);
  await page.mouse.up();
  const drag = await page.evaluate(async p => {
    await new Promise(resolve => requestAnimationFrame(resolve));
    return [window.readPixel(p.x, p.y), window.readPixel(p.x, p.y + 80)];
  }, p);
  assert.deepEqual(drag, [0, 255], 'the position texture must follow a drag');
  await page.locator('.tf-graph-overlay').focus();
  await page.keyboard.press('ArrowRight');
  const keyboard = await page.evaluate(async () => {
    await new Promise(resolve => requestAnimationFrame(resolve));
    const g = window.graph;
    return g.reducedMotion && !g._flight && g.selectedNodeId === 'a'
      && window.readPixel(g._size.w / 2, g._size.h / 2) === 255;
  });
  assert.ok(keyboard, 'reduced-motion keyboard navigation centres a node without animating');

  // With the on-screen keyboard open, the status, warning and detail card
  // previously left the list at zero height despite rendering virtual rows.
  await page.setViewportSize({ width: 335, height: 322 });
  await page.locator('.tf-graph-detail tf-button[icon=link]').click();
  const contextRecovery = await page.evaluate(async () => {
    const graph = window.graph;
    const canvas = graph.querySelector('canvas.tf-graph-gl');
    const gl = canvas.getContext('webgl2');
    const ext = gl.getExtension('WEBGL_lose_context');
    if (!ext) throw new Error('WEBGL_lose_context missing');
    const event = name => new Promise((resolve, reject) => {
      const timer = setTimeout(() => reject(new Error(name + ' timed out')), 5000);
      canvas.addEventListener(name, () => { clearTimeout(timer); resolve(); }, { once: true });
    });
    const lost = event('webglcontextlost');
    ext.loseContext();
    await lost;
    const list = graph.listMode && graph.querySelector('.tf-graph-list tf-list').renderedRowCount > 0
      && graph.querySelector('.tf-graph-list [role=listbox]').getBoundingClientRect().height >= 36
      && document.documentElement.scrollWidth <= 335;
    await new Promise(resolve => setTimeout(resolve, 100));
    const restored = event('webglcontextrestored');
    ext.restoreContext();
    await restored;
    await new Promise(resolve => requestAnimationFrame(resolve));
    return list && !graph.listMode && canvas.isConnected
      && window.readPixel(graph._size.w / 2, graph._size.h / 2) === 255 && gl.getError() === gl.NO_ERROR;
  });
  assert.ok(contextRecovery, 'context loss must show a keyboard list and restore drawing');
  console.log('Edge filtering, drag, reduced motion, narrow list and context restoration passed.');
  assert.deepEqual(errors, []);
} finally {
  await browser.close();
}
