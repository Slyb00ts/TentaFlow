// ===== File: modules/s3/occupancy.js - "Zajętość": how full a server, a bucket or everything is, when the room ends, and what would free the most =====

import { patchHtml, setRowsIfChanged } from '/js/lib/dom-patch.js';
import { T } from '/js/modules/s3/format.js';
import { chartOf, firstPlace, placesOf, readOf, saidOf, spareRows } from '/js/modules/s3/occupancy-model.js';
import { nodeAdvice } from '/js/modules/s3/errors.js';
import { createReadings } from '/js/modules/s3/snapshot.js';
import { GO, card, emptyState, esc, goCell, hint, nameCell, select, table, warning } from '/js/modules/s3/ui.js';
import '/js/components/tf-line-chart.js';

/** The days change once an hour, and counting what could go reads every file: no need to ask as often as elsewhere. */
const FRESH_MS = 10 * 60_000;

export function occupancyPage(ctx, view) {
  const readings = createReadings();
  let of = view.of;
  let store = null;
  let places = [];
  let readAt = 0;
  const at = (role) => ctx.body.querySelector(`[data-role="${role}"]`);

  function draw() {
    ctx.mainFrame('occupancy');
    if (!places.length) { ctx.draw('none', () => emptyState('database', T('held.none_title'), T('held.none'))); return; }
    ctx.draw('occupancy', () => `<div data-role="away"></div><div class="section-card"><div class="s3p-held"><div><h2 data-role="title"></h2><p class="s3p-text" data-role="sub"></p></div>
      ${select('of', '', places, of, { aria: T('held.whose') })}</div><div data-role="chart"></div></div>
      ${card('trash', T('held.spare_title'), '<div data-role="spare"></div>')}`);
  }

  function drawHeld(answer) {
    const { kind } = readOf(of);
    const { title, sub } = saidOf(answer, kind);
    at('title').textContent = title;
    at('sub').textContent = sub;
    patchHtml(at('away'), answer.away.map((n) => warning(`${T('held.away', { name: n.name })} ${nodeAdvice()}`)).join(''));
    const drawn = chartOf(answer, kind);
    const host = at('chart');
    if (!drawn) { host.innerHTML = hint(T('held.first_day')); return; }
    const chart = host.querySelector('tf-line-chart') || document.createElement('tf-line-chart');
    chart.height = 260;
    chart.narrow = null;
    chart.legend = { position: 'bottom', alignment: 'start' };
    Object.assign(chart, { xAxis: drawn.xAxis, yAxis: drawn.yAxis, tooltip: drawn.tooltip, series: drawn.series });
    if (!chart.isConnected) host.replaceChildren(chart);
  }

  function drawSpare({ spare }) {
    const host = at('spare');
    if (!spare.length) { host.innerHTML = hint(T('held.spare_none')); return; }
    if (!host.querySelector('tf-table')) host.innerHTML = table('spare-list', [['what', T('held.spare_what')], ['size', T('held.spare_size'), { width: '160px', text: true }], GO]);
    setRowsIfChanged(at('spare-list'), spareRows(spare, ctx.href).map((r) => ({ id: r.id, what: nameCell(r.name, r.bucket, r.href), size: r.size, go: goCell })));
  }

  async function load() {
    if (!store) {
      store = await ctx.store();
      places = placesOf(store, await ctx.api.buckets(store.admin));
      if (!places.some(([v]) => v === of)) of = firstPlace(store, places);
      draw();
    }
    if (!of) return;
    const place = readOf(of);
    await readings.read(() => ctx.api.held(place), drawHeld);
    // What could go is counted file by file: the rest does not wait for it.
    await readings.read(() => ctx.api.spare(place), drawSpare);
    readAt = Date.now();
  }

  async function onChange(e) {
    if (e.target.dataset?.role !== 'of' || !e.detail?.value || e.detail.value === of) return;
    of = e.detail.value;
    ctx.address({ tab: 'occupancy', of });
    at('spare').innerHTML = '';
    await ctx.reread(load);
  }

  return {
    async start() {
      ctx.mainFrame('occupancy');
      ctx.busy();
      ctx.body.addEventListener('change', onChange);
      try { await load(); } catch (err) { ctx.failed(err); }
    },
    async refresh() {
      if (readAt && Date.now() - readAt > FRESH_MS) await ctx.reread(load);
    },
    stop() { readings.stop(); ctx.body.removeEventListener('change', onChange); },
  };
}
