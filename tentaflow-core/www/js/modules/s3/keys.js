// ===== File: modules/s3/keys.js - the list of keys =====

import { patchHtml } from '/js/lib/dom-patch.js';
import { T, fmtList, tailOf, twins } from '/js/modules/s3/format.js';
import { keyNote, keyState, placesOfAnswer, untilText } from '/js/modules/s3/key-model.js';
import { nodeAdvice } from '/js/modules/s3/errors.js';
import { openNewKey } from '/js/modules/s3/key-new.js';
import { createReadings } from '/js/modules/s3/snapshot.js';
import { GO, PER_PAGE, btn, chip, emptyState, esc, fillTable, finds, goCell, nameCell, table, warning } from '/js/modules/s3/ui.js';
import { escapeAttr } from '/js/utils.js';

/** Who the keys belong to, for their sentences. */
export async function knownOf(ctx) {
  const [me, directory, projects] = await Promise.all([ctx.me(), ctx.directory(), ctx.projects()]);
  return { meId: me.id, people: directory.users, projects };
}

export const stateOfKey = (key) => { const s = keyState(key); return chip(s.tone, s.text, { dot: true }); };

export function keysPage(ctx) {
  const readings = createReadings();
  let keys = null;
  let known = null;
  let query = '';
  let page = 1;
  let away = [];
  let admin = false;
  const places = new Map();
  const asked = new Set();
  const at = (role) => ctx.body.querySelector(`[data-role="${role}"]`);
  const newButton = () => btn(T('newkey.title'), { variant: 'primary', icon: 'plus', act: 'new-key' });
  const note = (k) => keyNote(k, places.get(k.accessKeyId) ?? null, known);

  function draw() {
    if (!keys.length) {
      ctx.draw('empty', () => emptyState('key', T('keys.none_title'), T('keys.none'), newButton()));
      return;
    }
    if (ctx.draw('list', () => `<div class="s3p-bar"><tf-searchbox data-role="search" placeholder="${escapeAttr(T('keys.search'))}"></tf-searchbox><span class="s3p-space"></span>${newButton()}</div><div data-role="warnings"></div>
      ${table('list', [['name', T('keys.col_name'), { width: '56%' }], ['until', T('keys.col_until')], ['state', T('keys.col_state')], GO], { empty: T('common.nothing_found') })}`)) {
      at('search').addEventListener('search', (e) => { query = e.detail.value || ''; page = 1; draw(); });
      at('list').addEventListener('page-change', (e) => { page = e.detail.page; draw(); });
    }
    patchHtml(at('warnings'), !away.length ? '' : warning(admin ? `${T('keys.away', { list: fmtList(away) })} ${nodeAdvice()}` : T('keys.away_other')));
    const doubled = twins(keys.map((k) => k.name));
    const label = (k) => (doubled.has(k.name) ? `${k.name} (${tailOf(k.accessKeyId)})` : k.name);
    const found = keys.filter((k) => finds(query, k.name, note(k), k.accessKeyId)).sort((a, b) => a.name.localeCompare(b.name));
    page = fillTable(at('list'), found.map((k) => ({
      name: nameCell(label(k), note(k), ctx.href({ access: k.accessKeyId })),
      until: k.expiresAtMs == null ? esc(untilText(k)) : `<span class="s3p-date" data-before="${escapeAttr(T('key.until_short'))} ">${esc(untilText(k))}</span>`,
      state: stateOfKey(k),
      go: goCell,
    })), page);
    readPlaces(found.slice((page - 1) * PER_PAGE, page * PER_PAGE));
  }

  /** What the keys on the screen may do: asked after the list is drawn, once for each key;
   *  anew with the next refresh when a node did not answer: it may hold more of their buckets. */
  let asking = false;
  let unsure = false;
  async function readPlaces(shown) {
    const ids = shown.map((k) => k.accessKeyId).filter((id) => !asked.has(id));
    if (!ids.length || asking) return;
    asking = true;
    try {
      const answer = await ctx.api.keyRights(ids);
      unsure = answer.incomplete || answer.away.length > 0;
      for (const id of ids) { places.set(id, placesOfAnswer(answer, id)); asked.add(id); }
      away = answer.away.filter(Boolean);
    } catch {
      // The names, ends and states of the keys stand without this line.
      for (const id of ids) asked.add(id);
      unsure = true;
    } finally {
      asking = false;
    }
    if (readings.open) draw();
  }

  const load = (fresh = false) => readings.read(() => Promise.all([ctx.api.keys(), knownOf(ctx)]), ([next, who]) => {
    if (fresh || unsure) { asked.clear(); unsure = false; }
    keys = next;
    known = who;
    draw();
  });
  const onClick = (e) => { if (e.target.closest?.('[data-act="new-key"]')) openNewKey(ctx); };

  return {
    async start() {
      ctx.mainFrame('keys');
      ctx.busy();
      ctx.body.addEventListener('click', onClick);
      ctx.changedKeys = () => load(true).catch(() => {});
      // Who runs the store is told which node is silent; the list does not wait for it.
      ctx.store().then((s) => { admin = s.admin; if (keys && readings.open) draw(); }).catch(() => {});
      try { await load(); } catch (err) { ctx.failed(err); }
    },
    async refresh() {
      if (!keys) return;
      try { if (await load()) ctx.notice(''); } catch (err) { if (!ctx.lost(err)) ctx.refused(err); }
    },
    stop() {
      readings.stop();
      ctx.changedKeys = null;
      ctx.body.removeEventListener('click', onClick);
    },
  };
}
