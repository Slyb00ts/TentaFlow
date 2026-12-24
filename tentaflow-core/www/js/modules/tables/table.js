// ===== File: modules/tables/table.js - one table: its rows without SQL, its columns, who may use it, its history =====
//
// Looking through rows is a query like any other: it goes into the journal, it is
// weighed by the rights of the person, and the server writes its SQL (`look.rs`),
// which "Zapytaj o te dane" opens on the query page. The screen shows the first
// thousand rows; a file has as many as the administrator allows.

import { T, endingText, errorText, fmtNumber, fmtSize, fmtWhen, kindName } from '/js/modules/tables/words.js';
import { alertBox, attr, btn, errorHtml, esc, loading, openWindow } from '/js/modules/tables/ui.js';
import { countOf, fileName, saveFile, startRun } from '/js/modules/tables/runner.js';
import { decides, drawAccess, findCollection } from '/js/modules/tables/collection.js';
import { handOver } from '/js/modules/tables/query.js';
import '/js/components/tf-input.js';
import '/js/components/tf-searchbox.js';
import '/js/components/tf-select.js';
import '/js/components/tf-table.js';
import '/js/components/tf-tabs.js';

const TABS = ['data', 'columns', 'access', 'history'];
const SCREEN_ROWS = 1000;
const FILTERS = ['has', 'equal', 'from', 'to', 'empty', 'filled'];
const SEARCH_AFTER_MS = 400;

export function tablePage(ctx, route) {
  let alive = true;
  let collection = null;
  let table = null;
  const tab = TABS.includes(route.tab) ? route.tab : 'data';
  const look = { search: '', filters: [], sort: null, changeId: route.v || null };
  const runs = new Set();
  /** Rows asked for again make the answers to the earlier question late. */
  let reading = 0;
  let lastSql = '';
  let searchTimer = 0;

  const track = (run) => {
    runs.add(run);
    run.done.finally(() => runs.delete(run)).catch(() => {});
    return run;
  };
  const stopAll = () => { for (const run of runs) run.stop(); };

  async function start() {
    ctx.frame({ crumbs: [[T('title'), null], ['…', null]], title: route.t });
    ctx.body.innerHTML = loading();
    try {
      collection = await findCollection(ctx.api, route.c);
      if (collection?.level) table = await ctx.api.table(route.c, route.t);
    } catch (err) {
      if (alive) ctx.body.innerHTML = alertBox('danger', errorHtml(err));
      return;
    }
    if (!alive) return;
    if (!collection?.level || !table) {
      ctx.frame({ crumbs: [[T('title'), null]], title: route.t });
      ctx.body.innerHTML = alertBox('info', esc(T('table.gone')));
      return;
    }
    drawFrame();
  }

  function drawFrame() {
    const changed = table.changes[0];
    const sub = [table.description, changed ? T('table.changed', { when: fmtWhen(changed.madeMs) }) : ''].filter(Boolean).join(' · ');
    ctx.frame({
      crumbs: [[T('title'), null], [collection.name, { c: collection.collectionId }], [table.name, null]],
      title: table.name,
      sub,
      actions: btn(T('table.ask'), { act: 'ask', variant: 'primary' }),
    });
    document.querySelector('#tq-root [data-f="actions"] [data-act="ask"]').addEventListener('click', ask);
    const tabs = TABS.filter((t) => t !== 'access' || decides(ctx, collection));
    ctx.body.innerHTML = `<tf-tabs variant="underline" value="${tab}" data-role="tabs">${tabs.map((t) => `<tf-tab id="${t}">${esc(T(`table.tab_${t}`))}</tf-tab>`).join('')}</tf-tabs><div data-role="tab" class="tq-tab"></div>`;
    ctx.body.querySelector('[data-role="tabs"]').addEventListener('change', (e) => {
      const next = e.detail?.value;
      if (next && next !== tab) ctx.go({ c: collection.collectionId, t: table.name, ...(next !== 'data' && { tab: next }) });
    });
    const host = ctx.body.querySelector('[data-role="tab"]');
    if (tab === 'columns') drawColumns(host);
    else if (tab === 'history') drawHistory(host);
    else if (tab === 'access') drawAccess(ctx, collection, host, () => alive);
    else drawData(host);
  }

  /** The query page, with the query of what is shown now. */
  async function ask() {
    if (!lastSql) {
      const run = track(startRun(ctx.api, { Rows: { look: wire() } }));
      try { lastSql = (await run.done).sql; } catch { lastSql = ''; }
    }
    handOver(lastSql);
    ctx.go({ q: 'new', c: collection.collectionId });
  }

  const wire = () => ({
    collectionId: collection.collectionId,
    table: table.name,
    changeId: look.changeId,
    search: look.search,
    filters: look.filters,
    sort: look.sort,
  });

  // ---- rows ------------------------------------------------------------------

  function drawData(host) {
    const shown = look.changeId ? table.changes.find((c) => c.changeId === look.changeId) : null;
    const plain = table.columns.filter((c) => c.plain);
    host.innerHTML = `${shown ? alertBox('info', `${esc(T('table.earlier', { when: fmtWhen(shown.madeMs) }))} <a href="${attr(ctx.href({ c: collection.collectionId, t: table.name }))}">${esc(T('table.to_now'))}</a>`) : ''}
      <div class="tf-toolbar tq-toolbar">
        <tf-searchbox data-role="search" placeholder="${attr(T('table.search'))}" value="${attr(look.search)}"></tf-searchbox>
        <div class="tq-filters" data-role="filters"></div>
        ${plain.length ? btn(T('table.add_filter'), { act: 'add-filter', variant: 'ghost', icon: 'plus', size: 'sm' }) : ''}
      </div>
      <div class="tq-count-line"><div class="tq-muted" data-role="count"></div><span class="tq-spacer"></span><div data-role="file"></div>${btn(T('table.download'), { act: 'download', icon: 'download', size: 'sm' })}</div>
      <div data-role="note"></div>
      <tf-table remote-sort sortable data-role="rows" empty-message="${attr(T('table.no_rows'))}">
        ${table.columns.map((c) => `<tf-column key="c${table.columns.indexOf(c)}" label="${attr(c.name)}"${c.plain ? ' sortable' : ''}></tf-column>`).join('')}
      </tf-table>`;
    host.querySelector('[data-role="search"]').addEventListener('search', (e) => {
      clearTimeout(searchTimer);
      searchTimer = setTimeout(() => { look.search = (e.detail?.value || '').trim(); readRows(host); }, SEARCH_AFTER_MS);
    });
    host.querySelector('[data-act="add-filter"]')?.addEventListener('click', () => filterWindow(plain, (f) => { look.filters.push(f); readRows(host); }));
    host.querySelector('[data-act="download"]').addEventListener('click', () => download(host));
    const grid = host.querySelector('[data-role="rows"]');
    grid.addEventListener('sort', (e) => {
      const column = table.columns[Number(String(e.detail.key).slice(1))];
      look.sort = column ? { column: column.name, down: e.detail.dir === 'desc' } : null;
      readRows(host);
    });
    if (look.sort) grid.sort = { key: `c${table.columns.findIndex((c) => c.name === look.sort.column)}`, dir: look.sort.down ? 'desc' : 'asc' };
    readRows(host);
  }

  function drawFilters(host) {
    const box = host.querySelector('[data-role="filters"]');
    box.innerHTML = look.filters.map((f, i) => `<tf-chip size="sm" removable data-i="${i}" label="${attr(filterLabel(f))}"></tf-chip>`).join('');
    for (const chipEl of box.querySelectorAll('tf-chip')) {
      chipEl.addEventListener('remove', () => { look.filters.splice(Number(chipEl.dataset.i), 1); readRows(host); });
    }
  }

  const filterLabel = (f) => (['empty', 'filled'].includes(f.is) ? T(`filter.label_${f.is}`, { column: f.column }) : T(`filter.label_${f.is}`, { column: f.column, value: f.value }));

  async function readRows(host) {
    stopAll();
    const mine = ++reading;
    const current = () => alive && mine === reading;
    lastSql = '';
    drawFilters(host);
    const grid = host.querySelector('[data-role="rows"]');
    const count = host.querySelector('[data-role="count"]');
    const note = host.querySelector('[data-role="note"]');
    note.innerHTML = '';
    count.textContent = T('table.reading');
    const total = (look.changeId ? table.changes.find((c) => c.changeId === look.changeId) : table.changes[0])?.rows;
    const filtered = Boolean(look.search || look.filters.length);
    const rows = track(startRun(ctx.api, { Rows: { look: wire() } }, {
      onChange(state) {
        if (!current()) return;
        grid.rows = state.rows.map((row, i) => Object.fromEntries([['id', i], ...row.map((v, j) => [`c${j}`, v ?? ''])]));
      },
    }));
    const counted = filtered ? track(startRun(ctx.api, { Count: { look: wire() } })) : null;
    try {
      const state = await rows.done;
      if (!current()) return;
      lastSql = state.sql;
      const n = counted ? countOf(await counted.done) : total;
      if (!current()) return;
      count.textContent = n == null
        ? T('table.rows_shown', { n: state.rows.length, count: fmtNumber(state.rows.length) })
        : filtered ? T('table.rows_of', { shown: fmtNumber(n), n: total ?? n, all: fmtNumber(total ?? n) }) : T('table.rows_all', { n, count: fmtNumber(n) });
      const said = endingText(state.ended, { rows: SCREEN_ROWS, minutes: 0 });
      if (state.ended?.code === 'more_rows') note.innerHTML = alertBox('info', esc(T('table.first_rows', { rows: fmtNumber(SCREEN_ROWS) })));
      else if (said) note.innerHTML = alertBox('danger', esc(said));
    } catch (err) {
      if (current()) { count.textContent = ''; note.innerHTML = alertBox('danger', errorHtml(err)); }
    }
  }

  async function download(host) {
    const button = host.querySelector('[data-act="download"]');
    const file = host.querySelector('[data-role="file"]');
    button.setAttribute('disabled', '');
    const run = track(startRun(ctx.api, { Rows: { look: wire() } }, {
      csv: true,
      onChange(state) { if (alive) file.textContent = T('table.downloading', { size: fmtSize(state.bytes) }); },
    }));
    try {
      const state = await run.done;
      if (!alive) return;
      if (['whole', 'more_rows'].includes(state.ended?.code)) {
        saveFile(fileName(table.name), state.csv);
        file.textContent = state.ended.code === 'more_rows' ? T('table.file_cut') : '';
      } else {
        file.textContent = endingText(state.ended, { file: true });
      }
    } catch (err) {
      if (alive) file.textContent = errorText(err);
    } finally {
      button.removeAttribute('disabled');
    }
  }

  // ---- columns and history -----------------------------------------------------

  function drawColumns(host) {
    host.innerHTML = `<tf-table data-role="columns">
      <tf-column key="name" label="${attr(T('table.col_column'))}"></tf-column>
      <tf-column key="kind" label="${attr(T('table.col_kind'))}"></tf-column>
      <tf-column key="description" label="${attr(T('table.col_description'))}" fill></tf-column>
    </tf-table>`;
    host.querySelector('[data-role="columns"]').rows = table.columns.map((c) => ({ id: c.name, name: c.name, kind: kindName(c.kind), description: c.description || '' }));
  }

  function drawHistory(host) {
    if (!table.changes.length) {
      host.innerHTML = `<tf-empty-state icon="history" title="${attr(T('table.no_changes'))}"></tf-empty-state>`;
      return;
    }
    host.innerHTML = `<tf-table data-role="changes">
      <tf-column key="when" label="${attr(T('table.col_when'))}"></tf-column>
      <tf-column key="what" label="${attr(T('table.col_what'))}" fill></tf-column>
      <tf-column key="rows" label="${attr(T('table.col_rows'))}" renderer="num"></tf-column>
    </tf-table>`;
    const grid = host.querySelector('[data-role="changes"]');
    const what = (c) => {
      const kind = ['append', 'overwrite', 'delete', 'replace'].includes(c.what) ? T(`change.${c.what}`) : c.what;
      const added = c.addedRows ? T('change.added', { n: c.addedRows, count: fmtNumber(c.addedRows) }) : '';
      const removed = c.removedRows ? T('change.removed', { n: c.removedRows, count: fmtNumber(c.removedRows) }) : '';
      return [kind, added, removed].filter(Boolean).join(', ');
    };
    grid.rows = table.changes.map((c, i) => ({
      id: c.changeId,
      when: `${fmtWhen(c.madeMs)}${i === 0 ? ` (${T('change.now')})` : ''}`,
      what: what(c),
      rows: c.rows == null ? '' : fmtNumber(c.rows),
    }));
    grid.rowActions = (row) => {
      if (row.id === table.changes[0].changeId) return null;
      const b = document.createElement('tf-button');
      b.setAttribute('size', 'sm');
      b.textContent = T('table.show_state');
      b.addEventListener('click', (e) => { e.stopPropagation(); ctx.go({ c: collection.collectionId, t: table.name, v: row.id }); });
      return b;
    };
  }

  // ---- a filter ------------------------------------------------------------------

  function filterWindow(columns, add) {
    const w = openWindow({
      title: T('filter.title'),
      width: 460,
      body: `<div class="tq-form">
        <tf-select data-role="column" label="${attr(T('filter.column'))}">${columns.map((c) => `<option value="${attr(c.name)}">${esc(c.name)}</option>`).join('')}</tf-select>
        <tf-select data-role="is" label="${attr(T('filter.is'))}">${FILTERS.map((f) => `<option value="${f}">${esc(T(`filter.${f}`))}</option>`).join('')}</tf-select>
        <tf-input data-role="value" label="${attr(T('filter.value'))}"></tf-input></div>`,
      footer: `${btn(T('cancel'), { act: 'cancel' })}${btn(T('filter.add'), { act: 'save', variant: 'primary' })}`,
      on: {
        save: (win) => {
          const is = win.$('[data-role="is"]').value;
          const value = win.$('[data-role="value"]').value.trim();
          if (!['empty', 'filled'].includes(is) && !value) { win.error(T('filter.value_needed')); return; }
          add({ column: win.$('[data-role="column"]').value, is, value: ['empty', 'filled'].includes(is) ? '' : value });
          win.close();
        },
      },
    });
    const value = w.$('[data-role="value"]');
    w.$('[data-role="is"]').addEventListener('change', (e) => { value.hidden = ['empty', 'filled'].includes(e.target.value); });
  }

  return {
    start,
    stop() {
      alive = false;
      clearTimeout(searchTimer);
      stopAll();
    },
  };
}
