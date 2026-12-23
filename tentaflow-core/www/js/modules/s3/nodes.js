// ===== File: modules/s3/nodes.js - "Węzły": where the store keeps its files, how much room there is, and turning a node on and off =====

import { patchHtml } from '/js/lib/dom-patch.js';
import { T, fmtSize } from '/js/modules/s3/format.js';
import { localError, nodeAdvice } from '/js/modules/s3/errors.js';
import { diskOf, diskText, nodeState, problemText, together } from '/js/modules/s3/node-model.js';
import { bucketsOf, openNodeWindow, openTurnOff } from '/js/modules/s3/node-window.js';
import { createReadings } from '/js/modules/s3/snapshot.js';
import { bar, btn, chip, emptyState, esc, text } from '/js/modules/s3/ui.js';

const TONES = { ok: 'ok', off: 'neutral', broken: 'err', silent: 'warn' };

/** Nothing keeps files yet: what an administrator does about it, and what anybody else is told. */
export const notSetUp = (store) => emptyState('database', T('node.setup_title'), T(store.manage ? 'node.setup' : 'node.setup_other'), store.manage && store.candidates.length ? btn(T('node.on_title'), { variant: 'primary', act: 'add-node' }) : '');

export function nodesPage(ctx) {
  const readings = createReadings();
  let store = null;

  /** The list of files the search uses: said only when the search may miss something. */
  function indexHint(index) {
    if (index?.problem) return `<div class="s3p-hint is-warn">${esc(problemText(index.problem))}</div>`;
    return index?.building ? `<div class="tb-vr-hint">${esc(T('node.indexing', { n: index.building }))}</div>` : '';
  }

  function row(h) {
    const state = nodeState(h);
    const disk = state === 'ok' ? diskOf(h) : null;
    const name = h.name || T('node.unnamed');
    const buckets = bucketsOf(h).length;
    const why = state === 'broken' ? problemText(h.problem || { code: 'start_failed' }) : state === 'silent' ? nodeAdvice() : '';
    const about = [h.volumePath, T('node.buckets', { n: buckets })].filter(Boolean);
    const act = (what, label, o = {}) => btn(label, { size: 'sm', act: what, id: h.nodeId, aria: `${label}: ${name}`, ...o });
    const actions = !store.manage || state === 'silent' ? '' : `${act('node-settings', T('node.settings'), { variant: 'ghost' })}${state === 'off' ? act('node-on', T('node.turn_on')) : act('node-off', T('node.turn_off'))}`;
    return `<div class="tb-vrow" data-node="${esc(h.nodeId)}"><div class="tb-vr-label">${esc(name)}</div>
      <div><div class="tb-vr-value">${chip(TONES[state], T(`node.state_${state}`), { dot: true })}${disk ? `${bar(disk.share * 100, disk.share >= 0.9 ? 'warning' : 'accent')}` : ''}</div>
        ${disk ? `<div class="tb-vr-hint">${esc(diskText(disk))}</div>` : ''}${why ? `<div class="s3p-hint is-warn">${esc(why)}</div>` : ''}<div class="tb-vr-hint">${about.map(esc).join('<span aria-hidden="true"> · </span>')}</div>${state === 'ok' ? indexHint(h.index) : ''}</div>
      ${actions ? `<div class="tb-vr-action">${actions}</div>` : ''}</div>`;
  }

  function draw() {
    ctx.mainFrame('nodes');
    if (!store.hosts.length) { ctx.draw(`none:${store.manage}:${store.candidates.length}`, () => notSetUp(store)); return; }
    ctx.draw('nodes', () => `${text(T('node.what'))}<div class="s3p-bar"><b data-role="together"></b><span class="s3p-space"></span><span data-role="add"></span></div>
      <div class="section-card"><div class="tb-vrows s3p-nodes" data-role="nodes"></div></div>`);
    const all = together(store.hosts);
    const at = (role) => ctx.body.querySelector(`[data-role="${role}"]`);
    at('together').textContent = all.nodes ? T('node.together', { n: all.nodes, total: fmtSize(all.total), free: fmtSize(all.free) }) : T('node.none_works');
    patchHtml(at('add'), !store.manage ? '' : store.candidates.length ? btn(T('node.add'), { variant: 'primary', icon: 'plus', act: 'add-node' }) : `<span class="s3p-hint">${esc(T('node.add_none'))}</span>`);
    patchHtml(at('nodes'), store.hosts.map(row).join(''));
  }

  const load = () => readings.read(() => ctx.store(true), (next) => {
    // The store answers anybody; that the nodes are not theirs to see is a refusal like any other.
    if (!next.admin) throw localError('role', { permission: 's3.admin' });
    store = next;
    draw();
  });
  const again = () => ctx.reread(load);

  async function onClick(e) {
    const b = e.target.closest?.('[data-act]');
    if (!b || !store || b.hasAttribute('disabled')) return;
    const host = store.hosts.find((h) => h.nodeId === b.dataset.id);
    if (b.dataset.act === 'add-node') openNodeWindow(ctx, { nodes: store.candidates, first: !store.hosts.length, onDone: again });
    if (!host) return;
    if (b.dataset.act === 'node-settings') openNodeWindow(ctx, { nodes: [], host, onDone: again });
    if (b.dataset.act === 'node-off') openTurnOff(ctx, host, { onDone: again });
    if (b.dataset.act === 'node-on') {
      b.setAttribute('disabled', '');
      try {
        const { running, problem } = await ctx.api.nodeSwitch(host.nodeId, true);
        ctx.refused(null);
        if (running) ctx.said(T('node.turned_on', { name: host.name || T('node.unnamed') }));
        else ctx.refused(localError(problem?.code || 'start_failed', problem?.params || {}));
      } catch (err) {
        ctx.refused(err);
      } finally {
        b.removeAttribute('disabled');
        load().catch(() => {});
      }
    }
  }

  return {
    async start() {
      ctx.mainFrame('nodes');
      ctx.busy();
      ctx.body.addEventListener('click', onClick);
      try { await load(); } catch (err) { ctx.failed(err); }
    },
    async refresh() {
      if (!store) return;
      await again();
    },
    stop() { readings.stop(); ctx.body.removeEventListener('click', onClick); },
  };
}
