// ===== File: modules/tables/settings.js - what the administrators of the app set and look at =====
//
// The limits of queries, the journal of every query (who, when, which tables, how
// many rows, how it ended; never what was asked), the copies of the list of
// tables, and the programs behind the app, named only here.

import { T, ENDINGS, errorText, fmtDuration, fmtNumber, fmtSize, fmtWhen } from '/js/modules/tables/words.js';
import { alertBox, attr, btn, errorHtml, esc, loading } from '/js/modules/tables/ui.js';
import { confirmDialog } from '/js/lib/confirm-dialog.js';
import '/js/components/tf-input.js';
import '/js/components/tf-select.js';
import '/js/components/tf-table.js';
import '/js/components/tf-tabs.js';

const TABS = ['limits', 'journal', 'copies', 'about'];
const JOURNAL_PAGE = 100;
const LIMITS = [
  ['minutes', 1, 1440],
  ['file_rows', 1000, 10_000_000],
  ['memory_gb', 4, 1024],
  ['journal_days', 30, 3650],
];
const camel = (key) => key.replace(/_([a-z])/g, (_, c) => c.toUpperCase());

export function settingsPage(ctx, route) {
  let alive = true;
  const tab = TABS.includes(route.s) ? route.s : 'limits';

  function start() {
    ctx.frame({ crumbs: [[T('title'), null], [T('settings.title'), null]], title: T('settings.title') });
    const works = ctx.status?.state === 'works';
    ctx.body.innerHTML = `<tf-tabs variant="underline" value="${tab}" data-role="tabs">${TABS.map((t) => `<tf-tab id="${t}">${esc(T(`settings.tab_${t}`))}</tf-tab>`).join('')}</tf-tabs><div data-role="tab" class="tq-tab"></div>`;
    ctx.body.querySelector('[data-role="tabs"]').addEventListener('change', (e) => {
      const next = e.detail?.value;
      if (next && next !== tab) ctx.go({ s: next });
    });
    const host = ctx.body.querySelector('[data-role="tab"]');
    if (tab === 'about') drawAbout(host);
    else if (!works && tab !== 'limits') host.innerHTML = alertBox('info', esc(T('settings.needs_work')));
    else if (tab === 'journal') drawJournal(host);
    else if (tab === 'copies') drawCopies(host);
    else drawLimits(host);
  }

  // ---- limits --------------------------------------------------------------------

  async function drawLimits(host) {
    host.innerHTML = loading();
    let limits;
    try {
      limits = await ctx.api.limits();
    } catch (err) {
      if (alive) host.innerHTML = alertBox('danger', errorHtml(err));
      return;
    }
    if (!alive) return;
    host.innerHTML = `<div class="section-card tq-card"><div class="tq-form tq-limits">
      ${LIMITS.map(([key, least, most]) => `<tf-input type="number" data-role="${key}" label="${attr(T(`limits.${key}`))}" value="${attr(limits[camel(key)])}" min="${least}" max="${most}" hint="${attr(T(`limits.${key}_hint`, { least: fmtNumber(least), most: fmtNumber(most) }))}"></tf-input>`).join('')}
      </div>
      <div class="tq-hint">${esc(T('limits.memory_restart'))}</div>
      <div class="tq-card-actions">${btn(T('save'), { act: 'save', variant: 'primary' })}</div><div data-role="said"></div></div>`;
    const said = host.querySelector('[data-role="said"]');
    host.querySelector('[data-act="save"]').addEventListener('click', async (e) => {
      const button = e.target.closest('tf-button');
      const next = Object.fromEntries(LIMITS.map(([key]) => [camel(key), Number(host.querySelector(`[data-role="${key}"]`).value)]));
      const restart = next.memoryGb !== limits.memoryGb;
      if (restart && !await confirmDialog({ title: T('limits.restart_title'), lead: T('limits.restart_lead'), confirmLabel: T('limits.restart_go') })) return;
      button.setAttribute('disabled', '');
      said.innerHTML = '';
      try {
        await ctx.api.setLimits(next);
        limits = next;
        if (alive) said.innerHTML = alertBox('info', esc(T('limits.saved')));
        if (restart) ctx.refresh();
      } catch (err) {
        if (alive) said.innerHTML = alertBox('danger', errorHtml(err));
      } finally {
        button.removeAttribute('disabled');
      }
    });
  }

  // ---- the journal -----------------------------------------------------------------

  function drawJournal(host) {
    const filters = { person: '', table: '', outcomes: [], fromMs: null, toMs: null };
    host.innerHTML = `<p class="tq-lead">${esc(T('journal.lead'))}</p>
      <div class="tf-toolbar tq-toolbar">
        <tf-input data-role="person" placeholder="${attr(T('journal.person'))}" aria-label="${attr(T('journal.person'))}"></tf-input>
        <tf-input data-role="table" placeholder="${attr(T('journal.table'))}" aria-label="${attr(T('journal.table'))}"></tf-input>
        <tf-select data-role="outcome" aria-label="${attr(T('journal.outcome'))}"><option value="">${esc(T('journal.any'))}</option>${['running', ...ENDINGS, 'cut_off'].map((c) => `<option value="${c}">${esc(T(`outcome.${c}`))}</option>`).join('')}</tf-select>
        ${btn(T('journal.find'), { act: 'find', icon: 'search' })}
      </div>
      <tf-table data-role="entries" empty-message="${attr(T('journal.empty'))}">
        <tf-column key="when" label="${attr(T('journal.col_when'))}"></tf-column>
        <tf-column key="person" label="${attr(T('journal.col_person'))}"></tf-column>
        <tf-column key="tables" label="${attr(T('journal.col_tables'))}" fill></tf-column>
        <tf-column key="rows" label="${attr(T('journal.col_rows'))}" renderer="num"></tf-column>
        <tf-column key="took" label="${attr(T('journal.col_took'))}"></tf-column>
        <tf-column key="outcome" label="${attr(T('journal.col_outcome'))}"></tf-column>
        <tf-column key="trace" label="${attr(T('journal.col_trace'))}" hide-below="1180"></tf-column>
      </tf-table>
      <div class="tq-center" data-role="more"></div>`;
    const grid = host.querySelector('[data-role="entries"]');
    let rows = [];
    let next = null;
    const read = async (after) => {
      const more = host.querySelector('[data-role="more"]');
      more.innerHTML = loading();
      try {
        const page = await ctx.api.journal(filters, after, JOURNAL_PAGE);
        if (!alive) return;
        rows = (after ? rows : []).concat(page.entries.map((e) => ({
          id: e.runId,
          when: fmtWhen(e.timeMs),
          person: e.person || T('journal.gone_account'),
          tables: e.tables.map((t) => `${t.schema}.${t.table}${t.changed ? ` (${T('journal.changed')})` : ''}`).join(', '),
          rows: fmtNumber(e.rows),
          took: fmtDuration(e.durationMs),
          outcome: T(`outcome.${[...ENDINGS, 'running', 'cut_off'].includes(e.outcome) ? e.outcome : 'failed'}`),
          trace: e.trace,
        })));
        next = page.next;
        grid.rows = rows;
        more.innerHTML = next ? btn(T('journal.more'), { act: 'more' }) : '';
        more.querySelector('[data-act="more"]')?.addEventListener('click', () => read(next));
      } catch (err) {
        if (alive) more.innerHTML = alertBox('danger', errorHtml(err));
      }
    };
    host.querySelector('[data-act="find"]').addEventListener('click', () => {
      filters.person = host.querySelector('[data-role="person"]').value.trim();
      filters.table = host.querySelector('[data-role="table"]').value.trim();
      const outcome = host.querySelector('[data-role="outcome"]').value;
      filters.outcomes = outcome ? [outcome] : [];
      read(null);
    });
    read(null);
  }

  // ---- copies of the list of tables ----------------------------------------------------

  async function drawCopies(host) {
    host.innerHTML = loading();
    let copies;
    try {
      copies = await ctx.api.copies();
    } catch (err) {
      if (alive) host.innerHTML = alertBox('danger', errorHtml(err));
      return;
    }
    if (!alive) return;
    const admin = ctx.status.admin;
    const newer = admin.newer || [];
    host.innerHTML = `<div class="section-card tq-card">
      <p class="tq-lead">${esc(T('copies.lead'))}</p>
      ${admin.listLost ? alertBox('danger', esc(T('home.list_lost'))) : ''}
      ${admin.restoreReason ? alertBox('danger', `${esc(T('copies.restore_failed'))} ${esc(errorText({ reason: admin.restoreReason }))}`) : ''}
      ${newer.length ? newerHtml(newer) : ''}
      <div class="tq-card-actions">${btn(T('copies.now'), { act: 'copy-now', icon: 'save' })}</div><div data-role="said"></div></div>
      <tf-table data-role="copies" empty-message="${attr(T('copies.none'))}">
        <tf-column key="when" label="${attr(T('copies.col_when'))}" fill></tf-column>
        <tf-column key="size" label="${attr(T('copies.col_size'))}" renderer="num"></tf-column>
      </tf-table>`;
    const said = host.querySelector('[data-role="said"]');
    const grid = host.querySelector('[data-role="copies"]');
    grid.rows = copies.map((c) => ({ id: c.copyId, when: fmtWhen(c.madeMs), size: fmtSize(c.bytes) }));
    grid.rowActions = (row) => {
      const b = document.createElement('tf-button');
      b.setAttribute('size', 'sm');
      b.textContent = T('copies.restore');
      b.addEventListener('click', async (e) => {
        e.stopPropagation();
        const ok = await confirmDialog({ title: T('copies.restore_title'), lead: T('copies.restore_lead', { when: row.when }), confirmLabel: T('copies.restore') });
        if (!ok) return;
        try {
          await ctx.api.restore(row.id);
          await ctx.refresh();
        } catch (err) { said.innerHTML = alertBox('danger', errorHtml(err)); }
      });
      return b;
    };
    host.querySelector('[data-act="copy-now"]').addEventListener('click', async (e) => {
      const button = e.target.closest('tf-button');
      button.setAttribute('disabled', '');
      try {
        await ctx.api.copyNow();
        if (alive) drawCopies(host);
      } catch (err) {
        if (alive) { said.innerHTML = alertBox('danger', errorHtml(err)); button.removeAttribute('disabled'); }
      }
    });
    for (const b of host.querySelectorAll('[data-act="take"]')) {
      b.addEventListener('click', async () => {
        try {
          await ctx.api.takeNewer(b.dataset.schema, b.dataset.table);
          await ctx.refresh();
        } catch (err) { said.innerHTML = alertBox('danger', errorHtml(err)); }
      });
    }
    host.querySelector('[data-act="leave"]')?.addEventListener('click', async () => {
      try {
        await ctx.api.leaveNewer();
        await ctx.refresh();
      } catch (err) { said.innerHTML = alertBox('danger', errorHtml(err)); }
    });
  }

  const newerHtml = (newer) => `<div class="tq-newer"><div class="tq-strong">${esc(T('copies.newer_title'))}</div><div class="tq-muted">${esc(T('copies.newer_lead'))}</div>
    ${newer.map((n) => `<div class="tq-newer-row"><div><div>${esc(`${n.schema}.${n.table}`)}</div><div class="tq-muted">${esc(T(`copies.why_${n.why}`, { when: fmtWhen(n.writtenMs) }))}${n.shownMs && n.shownMs > n.writtenMs ? ` ${esc(T('copies.shown_later'))}` : ''}</div></div>
      ${btn(T('copies.take'), { act: 'take', size: 'sm' }).replace('<tf-button', `<tf-button data-schema="${attr(n.schema)}" data-table="${attr(n.table)}"`)}</div>`).join('')}
    <div class="tq-card-actions">${btn(T('copies.leave'), { act: 'leave', size: 'sm' })}</div></div>`;

  // ---- the programs ----------------------------------------------------------------------

  function drawAbout(host) {
    const s = ctx.status;
    const a = s.admin || {};
    const programs = (a.programs || []).map((p) => `<div class="tq-row"><div class="tq-row-label">${esc(p.name)}</div><div class="tq-row-value">${esc(p.version)}</div></div>`).join('');
    const on = !['off', 'elsewhere'].includes(s.state);
    host.innerHTML = `<div class="section-card tq-card">
      <div class="tq-rows">
        <div class="tq-row"><div class="tq-row-label">${esc(T('about.state'))}</div><div class="tq-row-value">${esc(T(`state.${s.state}`))}</div></div>
        <div class="tq-row"><div class="tq-row-label">${esc(T('about.node'))}</div><div class="tq-row-value">${esc(s.nodeId || '-')}</div></div>
        ${a.lastCopy ? `<div class="tq-row"><div class="tq-row-label">${esc(T('about.last_copy'))}</div><div class="tq-row-value">${esc(fmtWhen(a.lastCopy.madeMs))}</div></div>` : ''}
        ${programs}
      </div>
      <p class="tq-hint">${esc(T('about.closed'))}</p>
      ${a.detail ? `<details class="tq-tech" open><summary>${esc(T('technical'))}</summary><pre>${esc(a.detail)}</pre></details>` : ''}
    </div>
    ${on ? `<div class="section-card tq-card tq-danger"><div class="tq-strong">${esc(T('about.off_title'))}</div><p class="tq-muted">${esc(T('about.off_lead'))}</p><div class="tq-card-actions">${btn(T('about.off'), { act: 'off', variant: 'danger' })}</div><div data-role="said"></div></div>` : ''}`;
    host.querySelector('[data-act="off"]')?.addEventListener('click', async () => {
      const ok = await confirmDialog({ title: T('about.off_title'), lead: T('about.off_lead'), confirmLabel: T('about.off'), variant: 'danger' });
      if (!ok) return;
      try {
        await ctx.api.disable();
        await ctx.refresh();
      } catch (err) { host.querySelector('[data-role="said"]').innerHTML = alertBox('danger', errorHtml(err)); }
    });
  }

  return { start, stop() { alive = false; } };
}
