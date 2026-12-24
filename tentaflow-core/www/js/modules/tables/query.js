// ===== File: modules/tables/query.js - the query page: SQL, its answer, the queries a person keeps =====
//
// A query runs while the page asks for its answer, and "Przerwij" stops it at once.
// On the left: the person's own queries and the tables they may read, a click puts
// a table's name into the text. The answer on the screen has the first thousand
// rows; "Pobierz" runs the query again into a file.

import { T, endingText, errorText, fmtDuration, fmtNumber, fmtSize } from '/js/modules/tables/words.js';
import { alertBox, attr, btn, errorHtml, esc, loading, openWindow } from '/js/modules/tables/ui.js';
import { fileName, saveFile, startRun } from '/js/modules/tables/runner.js';
import '/js/components/tf-code-editor.js';
import '/js/components/tf-input.js';
import '/js/components/tf-spinner.js';
import '/js/components/tf-table.js';

const SCREEN_ROWS = 1000;
const TICK_MS = 1000;

/** SQL another page opens here ("Zapytaj o te dane"); taken once. */
let handed = '';
export function handOver(sql) { handed = sql || ''; }

/** A name a query takes as it is, in quotes when it needs them. */
export function sqlName(name) {
  return /^[a-z_][a-z0-9_]*$/.test(name) ? name : `"${String(name).replace(/"/g, '""')}"`;
}

export function queryPage(ctx, route) {
  let alive = true;
  let saved = [];
  let current = null;
  let run = null;
  let tick = 0;
  let editor = null;
  let limits = null;

  async function start() {
    ctx.frame({ crumbs: [[T('title'), null], [T('query.new'), null]], title: T('query.new') });
    ctx.body.innerHTML = loading();
    let collections;
    try {
      [saved, collections] = await Promise.all([ctx.api.saved(), ctx.api.collections()]);
    } catch (err) {
      if (alive) ctx.body.innerHTML = alertBox('danger', errorHtml(err));
      return;
    }
    if (!alive) return;
    current = saved.find((q) => q.queryId === route.q) || null;
    const readable = collections.filter((c) => c.level);
    const first = readable.find((c) => c.collectionId === route.c) || readable[0];
    let text = current?.sql || handed;
    handed = '';
    if (!text && route.v === 'create' && first) text = T('query.create_example', { schema: sqlName(first.schema) });
    else if (!text && first) text = `SELECT *\nFROM ${sqlName(first.schema)}.\nLIMIT 100`;
    drawFrame();
    ctx.body.innerHTML = `<div class="tq-query">
      <div class="tq-side">
        <div class="section-card tq-side-card"><div class="tq-side-title">${esc(T('query.mine'))}</div><div data-role="saved"></div></div>
        <div class="section-card tq-side-card"><div class="tq-side-title">${esc(T('query.tables'))}</div><div class="tq-muted tq-side-hint">${esc(T('query.tables_hint'))}</div><div data-role="tables"></div></div>
      </div>
      <div class="tq-main">
        <div class="section-card tq-editor-card">
          <tf-code-editor data-role="sql" language="plain" aria-label="${attr(T('query.sql'))}"></tf-code-editor>
          <div class="tq-run-line" data-role="run-line"></div>
        </div>
        <div data-role="answer"></div>
      </div></div>`;
    editor = ctx.body.querySelector('[data-role="sql"]');
    editor.value = text;
    drawSaved();
    drawTables(readable);
    drawRunLine();
    ctx.api.limits().then((l) => { limits = l; }).catch(() => { /* Only an administrator reads them; the words go without the number. */ });
  }

  function drawFrame() {
    const title = current?.name || T('query.new');
    ctx.frame({ crumbs: [[T('title'), null], [title, null]], title, actions: btn(T('query.save'), { act: 'save' }) });
    document.querySelector('#tq-root [data-f="actions"] [data-act="save"]').addEventListener('click', saveWindow);
  }

  function drawSaved() {
    const host = ctx.body.querySelector('[data-role="saved"]');
    host.innerHTML = saved.length
      ? `<div class="tq-side-list">${saved.map((q) => `<a class="tq-side-item${q.queryId === current?.queryId ? ' is-current' : ''}" href="${attr(ctx.href({ q: q.queryId }))}">${esc(q.name)}</a>`).join('')}</div>`
      : `<div class="tq-muted">${esc(T('query.none_saved'))}</div>`;
  }

  async function drawTables(readable) {
    const host = ctx.body.querySelector('[data-role="tables"]');
    if (!readable.length) { host.innerHTML = `<div class="tq-muted">${esc(T('query.no_tables'))}</div>`; return; }
    host.innerHTML = readable.map((c) => `<div class="tq-side-group"><div class="tq-side-group-name">${esc(c.name)}</div><div class="tq-side-names" data-c="${attr(c.collectionId)}"><div class="tq-muted">…</div></div></div>`).join('');
    await Promise.all(readable.map(async (c) => {
      const box = host.querySelector(`[data-c="${CSS.escape(c.collectionId)}"]`);
      try {
        const names = await ctx.api.tables(c.collectionId);
        if (!alive) return;
        box.innerHTML = names.length
          ? names.map((n) => `<button type="button" class="tq-side-name" data-insert="${attr(`${sqlName(c.schema)}.${sqlName(n)}`)}">${esc(n)}</button>`).join('')
          : `<div class="tq-muted">${esc(T('query.collection_empty'))}</div>`;
      } catch (err) {
        if (alive) box.innerHTML = `<div class="tq-muted">${esc(errorText(err))}</div>`;
      }
    }));
    host.addEventListener('click', (e) => {
      const name = e.target.closest('[data-insert]')?.dataset.insert;
      if (!name) return;
      editor.replaceSelection(name);
      editor.focus();
    });
  }

  // ---- running ---------------------------------------------------------------

  function drawRunLine() {
    const line = ctx.body.querySelector('[data-role="run-line"]');
    if (run && !run.state.ended) {
      const seconds = Math.round((Date.now() - run.began) / 1000);
      line.innerHTML = `${btn(T('query.stop'), { act: 'stop', icon: 'stop' })}<span class="tq-running"><tf-spinner size="sm"></tf-spinner>${esc(T('query.counting', { n: seconds }))}</span>`;
      line.querySelector('[data-act="stop"]').addEventListener('click', () => { run.stop(); });
      return;
    }
    line.innerHTML = btn(T('query.run'), { act: 'run', variant: 'primary', icon: 'play' });
    line.querySelector('[data-act="run"]').addEventListener('click', runQuery);
  }

  async function runQuery() {
    const sql = editor.value.trim();
    const answer = ctx.body.querySelector('[data-role="answer"]');
    if (!sql) { answer.innerHTML = alertBox('danger', esc(T('error.query_empty'))); return; }
    answer.innerHTML = '';
    const began = Date.now();
    run = { ...startRun(ctx.api, { Sql: { sql } }), began };
    drawRunLine();
    clearInterval(tick);
    tick = setInterval(() => { if (alive && run && !run.state.ended) drawRunLine(); }, TICK_MS);
    try {
      const state = await run.done;
      if (!alive) return;
      drawAnswer(state, sql);
    } catch (err) {
      if (alive) answer.innerHTML = alertBox('danger', errorHtml(err));
    } finally {
      clearInterval(tick);
      if (alive) { run = null; drawRunLine(); }
    }
  }

  function drawAnswer(state, sql) {
    const answer = ctx.body.querySelector('[data-role="answer"]');
    const ended = state.ended;
    const said = ended?.code === 'more_rows' ? '' : endingText(ended, { minutes: limits?.minutes || 0 });
    if (said && !state.columns) { answer.innerHTML = alertBox(ended.code === 'stopped' ? 'info' : 'danger', esc(said)); return; }
    const columns = state.columns || [];
    // A file runs the query again: worth it only for an answer that came whole.
    const filed = columns.length && ['whole', 'more_rows'].includes(ended?.code);
    const head = ended?.code === 'more_rows' ? T('query.rows_first', { n: fmtNumber(SCREEN_ROWS) }) : T('query.rows', { n: state.rows.length, count: fmtNumber(state.rows.length) });
    answer.innerHTML = `<div class="section-card tq-answer">
      <div class="tq-answer-head"><div><div class="tq-strong">${esc(head)}</div><div class="tq-muted">${esc(T('query.took', { time: fmtDuration(state.ms) }))}</div></div>
        <span class="tq-spacer"></span><span class="tq-muted" data-role="file"></span>${filed ? btn(T('table.download'), { act: 'download', icon: 'download', size: 'sm' }) : ''}</div>
      ${said ? alertBox(ended.code === 'stopped' ? 'info' : 'danger', esc(said)) : ''}
      ${ended?.code === 'more_rows' ? alertBox('info', esc(T('query.more_in_file'))) : ''}
      ${columns.length ? `<tf-table data-role="grid" empty-message="${attr(T('table.no_rows'))}">${columns.map((c, i) => `<tf-column key="c${i}" label="${attr(c.name)}"></tf-column>`).join('')}</tf-table>` : ''}
    </div>`;
    const grid = answer.querySelector('[data-role="grid"]');
    if (grid) grid.rows = state.rows.map((row, i) => Object.fromEntries([['id', i], ...row.map((v, j) => [`c${j}`, v ?? ''])]));
    answer.querySelector('[data-act="download"]')?.addEventListener('click', (e) => download(sql, e.target.closest('tf-button'), answer.querySelector('[data-role="file"]')));
  }

  async function download(sql, button, file) {
    button.setAttribute('disabled', '');
    const fileRun = startRun(ctx.api, { Sql: { sql } }, { csv: true, onChange(state) { if (alive) file.textContent = T('table.downloading', { size: fmtSize(state.bytes) }); } });
    try {
      const state = await fileRun.done;
      if (!alive) return;
      if (['whole', 'more_rows'].includes(state.ended?.code)) {
        saveFile(fileName(current?.name || T('query.file')), state.csv);
        file.textContent = state.ended.code === 'more_rows' ? T('table.file_cut') : '';
      } else {
        file.textContent = endingText(state.ended, { file: true, minutes: limits?.minutes || 0 });
      }
    } catch (err) {
      if (alive) file.textContent = errorText(err);
    } finally {
      button.removeAttribute('disabled');
    }
  }

  // ---- keeping a query -----------------------------------------------------------

  function saveWindow() {
    openWindow({
      title: T(current ? 'query.save_title_again' : 'query.save_title'),
      width: 440,
      body: `<div class="tq-form"><tf-input data-role="name" label="${attr(T('query.name'))}" value="${attr(current?.name || '')}" maxlength="200"></tf-input>
        <div class="tq-hint">${esc(T('query.save_hint'))}</div></div>`,
      footer: `${current ? btn(T('query.forget'), { act: 'forget', variant: 'danger' }) : ''}<span class="tq-spacer"></span>${btn(T('cancel'), { act: 'cancel' })}${btn(T('save'), { act: 'keep', variant: 'primary' })}`,
      on: {
        keep: (win) => win.run(async () => {
          const name = win.$('[data-role="name"]').value.trim();
          const query = { queryId: current?.queryId || '', name, sql: editor.value, changedMs: 0 };
          const id = await ctx.api.save(query);
          win.close();
          current = { ...query, queryId: id };
          saved = await ctx.api.saved();
          ctx.address({ q: id });
          if (alive) { drawFrame(); drawSaved(); }
        }),
        forget: (win) => win.run(async () => {
          await ctx.api.forget(current.queryId);
          win.close();
          current = null;
          saved = await ctx.api.saved();
          ctx.address({ q: 'new' });
          if (alive) { drawFrame(); drawSaved(); }
        }),
      },
    });
  }

  return {
    start,
    stop() {
      alive = false;
      clearInterval(tick);
      run?.stop();
    },
  };
}
