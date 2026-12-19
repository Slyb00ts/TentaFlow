// ===== File: modules/s3/buckets.js - the list of buckets, for an administrator and for a reader =====

import { patchHtml } from '/js/lib/dom-patch.js';
import { T, fmtList } from '/js/modules/s3/format.js';
import { kindOf, kindText, nodeOf, roomOf, roomText, silentNodes, stateOf } from '/js/modules/s3/bucket-model.js';
import { placeText } from '/js/modules/s3/rights.js';
import { openNewBucket } from '/js/modules/s3/bucket-new.js';
import { GO, PER_PAGE, bar, btn, chip, emptyState, esc, fillTable, finds, goCell, ico, nameCell, table } from '/js/modules/s3/ui.js';

const STATES = { ok: 'ok', full: 'warn', off: 'err' };
export const stateChip = (state) => chip(STATES[state], T(`state.${state}`), { dot: true });

/** The line under a bucket's name: what it is for, or whose it is. */
export function bucketNote(ctx, info, projects = []) {
  const project = info.projectId && projects.find((p) => p.id === info.projectId)?.name;
  if (project) return T('kind.of_project', { name: project });
  return kindText(ctx.kinds.get(info.name)) || (info.ownerName ? T('bucket.owned_by', { name: info.ownerName }) : '');
}

const warning = (message) => `<div class="s3p-warning" role="status">${ico('warning')}<span>${esc(message)}</span></div>`;

/** Asks for what a list of buckets does not carry: the kind of each, a few at a time and once. */
async function readKinds(ctx, names, changed) {
  const todo = names.filter((n) => !ctx.kinds.has(n));
  for (const n of todo) ctx.kinds.set(n, '');
  const worker = async () => {
    while (todo.length) {
      const name = todo.shift();
      try {
        ctx.kinds.set(name, kindOf(await ctx.api.config(name)));
        changed();
      } catch {
        // A node that is silent now may answer the next time the list is read.
        ctx.kinds.delete(name);
      }
    }
  };
  await Promise.all(Array.from({ length: Math.min(4, todo.length) }, worker));
}

export function bucketsPage(ctx) {
  let alive = true;
  let data = null;
  let query = '';
  let page = 1;
  const at = (role) => ctx.body.querySelector(`[data-role="${role}"]`);

  async function read() {
    const store = await ctx.store(true);
    if (!store.admin) {
      const shared = await ctx.api.shared();
      return { store, admin: false, buckets: shared.buckets, away: shared.away, incomplete: shared.incomplete };
    }
    const [buckets, projects] = await Promise.all([ctx.api.buckets(), ctx.projects()]);
    return { store, admin: true, buckets, projects };
  }

  const adminRow = (b) => {
    const { share } = roomOf(b);
    const note = bucketNote(ctx, b, data.projects);
    return {
      name: nameCell(b.name, note, ctx.href({ bucket: b.name })),
      room: `<div class="s3p-room-cell"><span>${esc(roomText(b)) || esc(T('size.unknown'))}</span>${share != null ? bar(Math.min(100, share * 100), share >= 0.9 ? 'warning' : 'accent') : ''}</div>`,
      state: stateChip(stateOf(b, data.store)),
      go: goCell,
    };
  };
  const readerRow = (b) => ({
    name: nameCell(b.name, bucketNote(ctx, b), ctx.href({ bucket: b.name })),
    what: esc(placeText(b)),
    go: goCell,
  });

  function warnings() {
    if (data.admin) return silentNodes(data.buckets, data.store).map((n) => warning(T('buckets.node_silent', { name: n.name, n: n.buckets }))).join('');
    const names = data.away.map((n) => n.name).filter(Boolean);
    if (names.length) return warning(T('buckets.away', { list: fmtList(names) }));
    return data.incomplete ? warning(T('buckets.incomplete')) : '';
  }

  function draw() {
    const { buckets, admin } = data;
    ctx.mainFrame('buckets');
    if (!buckets.length) {
      // A silent node may hold a bucket somebody shared: "nobody gave you anything" would be a guess.
      const unsure = !admin && (data.incomplete || data.away.length > 0);
      ctx.draw(`empty:${admin}:${warnings()}`, () => `${warnings()}${emptyState('database', T(unsure ? 'buckets.unsure_title' : 'buckets.none_title'), T(admin ? 'buckets.none_admin' : unsure ? 'buckets.unsure' : 'buckets.none_reader'), admin ? btn(T('bucket.new'), { variant: 'primary', icon: 'plus', act: 'new-bucket' }) : '')}`);
      return;
    }
    if (ctx.draw(`list:${admin}`, () => `<div class="s3p-bar"><tf-searchbox data-role="search" placeholder="${esc(T('buckets.search'))}"></tf-searchbox><span class="s3p-space"></span>${admin ? btn(T('bucket.new'), { variant: 'primary', icon: 'plus', act: 'new-bucket' }) : ''}</div>
        <div data-role="warnings"></div>
        ${admin
    ? table('list', [['name', T('buckets.col_name'), { width: '46%' }], ['room', T('buckets.col_room'), { width: '28%' }], ['state', T('buckets.col_state')], GO], { empty: T('common.nothing_found') })
    : table('list', [['name', T('buckets.col_name'), { width: '56%' }], ['what', T('buckets.col_rights')], GO], { empty: T('common.nothing_found') })}`)) {
      at('search').addEventListener('search', (e) => { query = e.detail.value || ''; page = 1; draw(); });
      at('list').addEventListener('page-change', (e) => { page = e.detail.page; draw(); });
    }
    patchHtml(at('warnings'), warnings());
    const found = buckets.filter((b) => finds(query, b.name, bucketNote(ctx, b, data.projects))).sort((a, b) => a.name.localeCompare(b.name));
    page = fillTable(at('list'), found.map(admin ? adminRow : readerRow), page);
    if (admin) {
      const shown = found.slice((page - 1) * PER_PAGE, page * PER_PAGE).filter((b) => !nodeOf(b.homeNode, data.store).down && !data.store.unreadable.includes(b.name));
      readKinds(ctx, shown.map((b) => b.name), () => { if (alive) draw(); });
    }
  }

  async function load() {
    const next = await read();
    if (!alive) return;
    data = next;
    draw();
  }

  const onClick = (e) => {
    if (e.target.closest?.('[data-act="new-bucket"]')) openNewBucket(ctx, { onMade: () => load().catch(() => {}) });
  };

  return {
    async start() {
      ctx.mainFrame('buckets');
      ctx.busy();
      ctx.body.addEventListener('click', onClick);
      try { await load(); } catch (err) { if (alive) ctx.failed(err); }
    },
    async refresh() {
      if (!data) return;
      try { await load(); if (alive) ctx.notice(''); } catch (err) { if (alive) ctx.refused(err); }
    },
    stop() { alive = false; ctx.body.removeEventListener('click', onClick); },
  };
}
