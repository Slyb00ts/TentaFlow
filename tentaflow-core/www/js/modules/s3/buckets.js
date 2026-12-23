// ===== File: modules/s3/buckets.js - the list of buckets, for an administrator and for a reader =====

import { patchHtml } from '/js/lib/dom-patch.js';
import { T } from '/js/modules/s3/format.js';
import { kindText, roomOf, roomText, silentNodes, stateOf, stoppedNodes } from '/js/modules/s3/bucket-model.js';
import { nodeAdvice } from '/js/modules/s3/errors.js';
import { placeText } from '/js/modules/s3/rights.js';
import { openNewBucket } from '/js/modules/s3/bucket-new.js';
import { openNodeWindow } from '/js/modules/s3/node-window.js';
import { notSetUp } from '/js/modules/s3/nodes.js';
import { createReadings } from '/js/modules/s3/snapshot.js';
import { GO, bar, btn, chip, emptyState, esc, fillTable, finds, goCell, nameCell, table, warning } from '/js/modules/s3/ui.js';

const STATES = { ok: 'ok', damaged: 'warn', full: 'warn', silent: 'warn', stopped: 'warn', off: 'err' };
/** The state of a bucket; a silent node is named a node only to the one who runs the store. */
export const stateChip = (state, admin = true) => chip(STATES[state], T(state === 'silent' && !admin ? 'state.away' : `state.${state}`), { dot: true });

/** The line under a bucket's name: what it is for, or whose it is. */
export function bucketNote(info, projects = []) {
  const project = info.projectId && projects.find((p) => p.id === info.projectId)?.name;
  if (project) return T('kind.of_project', { name: project });
  return kindText(info.template) || (info.ownerName ? T('bucket.owned_by', { name: info.ownerName }) : '');
}

export function bucketsPage(ctx) {
  const readings = createReadings();
  let data = null;
  let query = '';
  let page = 1;
  /** The window that turns the store on opens by itself once; whoever closes it finds the button. */
  let offered = false;
  const at = (role) => ctx.body.querySelector(`[data-role="${role}"]`);

  async function read() {
    const store = await ctx.store(true);
    const [list, projects] = await Promise.all([store.admin ? ctx.api.bucketList() : ctx.api.shared(), store.admin ? ctx.projects() : []]);
    return { store, admin: store.admin, projects, buckets: list.buckets, away: list.away, incomplete: list.incomplete === true };
  }

  const adminRow = (b) => {
    const { share } = roomOf(b);
    const note = bucketNote(b, data.projects);
    return {
      name: nameCell(b.name, note, ctx.href({ bucket: b.name })),
      room: `<div class="s3p-room-cell"><span>${esc(roomText(b)) || esc(T('size.unknown'))}</span>${share != null ? bar(Math.min(100, share * 100), share >= 0.9 ? 'warning' : 'accent') : ''}</div>`,
      state: stateChip(stateOf(b, data.store, data.away), data.admin),
      go: goCell,
    };
  };
  const readerRow = (b) => ({
    name: nameCell(b.name, bucketNote(b), ctx.href({ bucket: b.name })),
    what: esc(placeText(b)),
    go: goCell,
  });

  function warnings() {
    if (data.admin) {
      return silentNodes(data.buckets, data.store, data.away).map((n) => warning(`${T('buckets.node_silent', { name: n.name, n: n.buckets })} ${nodeAdvice()}`)).join('')
        + stoppedNodes(data.buckets, data.store, data.away).map((n) => warning(T('buckets.node_stopped', { name: n.name, n: n.buckets }))).join('');
    }
    // Nobody else is told node names: "vm-s3-2" says nothing to them, what to do does.
    return data.incomplete || data.away.length ? warning(T('buckets.incomplete')) : '';
  }

  // A word nobody explains to a doctor otherwise: said once, above the list.
  const intro = `<p class="s3p-text s3p-intro">${esc(T('buckets.what'))}</p>`;

  const turnOn = () => openNodeWindow(ctx, { nodes: data.store.candidates, first: true, onDone: () => load().catch(() => {}) });

  /** The two ways to make buckets: the second gives groups their rights, which is for an administrator of the platform. */
  const makers = () => (data.admin ? `${data.store.platform ? btn(T('units.title'), { act: 'units' }) : ''}${btn(T('bucket.new'), { variant: 'primary', icon: 'plus', act: 'new-bucket' })}` : '');

  function draw() {
    const { buckets, admin, store } = data;
    ctx.mainFrame('buckets');
    if (!buckets.length && !store.addresses.length) {
      ctx.draw(`setup:${store.manage}:${store.candidates.length}`, () => notSetUp(store));
      if (store.manage && store.candidates.length && !offered) turnOn();
      offered = true;
      return;
    }
    if (admin && !buckets.length && !store.addresses.some((a) => a.running)) {
      ctx.draw('nowhere', () => emptyState('database', T('node.none_works'), T('node.see_nodes'), btn(T('node.to_nodes'), { variant: 'primary', act: 'nodes' })));
      return;
    }
    if (!buckets.length) {
      // A silent node may hold a bucket somebody shared: "nobody gave you anything" would be a guess.
      const unsure = !admin && (data.incomplete || data.away.length > 0);
      ctx.draw(`empty:${admin}:${warnings()}`, () => `${intro}${warnings()}${emptyState('database', T(unsure ? 'buckets.unsure_title' : 'buckets.none_title'), T(admin ? 'buckets.none_admin' : unsure ? 'buckets.unsure' : 'buckets.none_reader'), makers())}`);
      return;
    }
    if (ctx.draw(`list:${admin}`, () => `${intro}<div class="s3p-bar"><tf-searchbox data-role="search" placeholder="${esc(T('buckets.search'))}"></tf-searchbox><span class="s3p-space"></span>${makers()}</div>
        <div data-role="warnings"></div>
        ${admin
    ? table('list', [['name', T('buckets.col_name'), { width: '46%' }], ['room', T('buckets.col_room'), { width: '28%' }], ['state', T('buckets.col_state')], GO], { empty: T('common.nothing_found') })
    : table('list', [['name', T('buckets.col_name'), { width: '56%' }], ['what', T('buckets.col_rights')], GO], { empty: T('common.nothing_found') })}`)) {
      at('search').addEventListener('search', (e) => { query = e.detail.value || ''; page = 1; draw(); });
      at('list').addEventListener('page-change', (e) => { page = e.detail.page; draw(); });
    }
    patchHtml(at('warnings'), warnings());
    const found = buckets.filter((b) => finds(query, b.name, bucketNote(b, data.projects))).sort((a, b) => a.name.localeCompare(b.name));
    page = fillTable(at('list'), found.map(admin ? adminRow : readerRow), page);
  }

  const load = () => readings.read(read, (next) => { data = next; draw(); });

  const onClick = (e) => {
    const act = e.target.closest?.('[data-act]')?.dataset.act;
    if (act === 'new-bucket') openNewBucket(ctx, { onMade: () => load().catch(() => {}) });
    if (act === 'add-node') turnOn();
    if (act === 'nodes') ctx.go({ tab: 'nodes' });
    if (act === 'units') ctx.go({ make: 'units' });
  };

  return {
    async start() {
      ctx.mainFrame('buckets');
      ctx.busy();
      ctx.body.addEventListener('click', onClick);
      try { await load(); } catch (err) { ctx.failed(err); }
    },
    async refresh() {
      if (!data) return;
      try { if (await load()) ctx.notice(''); } catch (err) { if (!ctx.lost(err)) ctx.refused(err); }
    },
    stop() { readings.stop(); ctx.body.removeEventListener('click', onClick); },
  };
}
