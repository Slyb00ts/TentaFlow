// ===== File: modules/s3/sent.js - "Przesył" of a bucket: the files sent to it, and whether each came as it was sent =====

import { patchHtml, setRowsIfChanged } from '/js/lib/dom-patch.js';
import { T, fmtWhen, isoDay } from '/js/modules/s3/format.js';
import { openChecks } from '/js/modules/s3/checks-window.js';
import { createReadings } from '/js/modules/s3/snapshot.js';
import { csvLine, saveText } from '/js/modules/s3/report.js';
import { btn, chip, emptyState, esc, loading, nameCell, select, table, text } from '/js/modules/s3/ui.js';
import { escapeAttr } from '/js/utils.js';

/** Files shown at first, and with each "Pokaż więcej". */
const PAGE = 50;
/** The most one answer brings. */
const MOST = 1000;
const RESULT = { match: ['ok', 'sent.match'], mismatch: ['err', 'sent.refused'], missing: ['err', 'sent.refused'], repeated: ['neutral', 'sent.repeated'], checking: ['info', 'sent.checking'] };
const resultText = (outcome) => T(RESULT[outcome][1]);

/** Why it ended so, in words; nothing for a file that came as it was sent. */
export function whyText(t) {
  if (t.outcome === 'mismatch') return T('sent.why_mismatch');
  if (t.outcome === 'missing') return T('sent.why_missing');
  return t.outcome === 'repeated' ? T('sent.why_repeated', { name: t.storedAs || t.key }) : '';
}

const COLUMNS = ['r_file', 'r_result', 'r_why', 'r_time', 'r_size', 'r_sender', 'r_source', 'r_algorithm', 'r_claimed', 'r_computed', 'r_part'];
/** What the server counted. For a file that came as it was sent the journal keeps the sum once: both sides have the same. */
const counted = (t) => (t.outcome === 'match' ? t.claimed : t.computed);
/** The report: a line of names, and a line for every file. */
export const reportHead = () => csvLine(COLUMNS.map((c) => T(`sent.${c}`)));
export const reportLine = (t) => csvLine([t.key, resultText(t.outcome), whyText(t), new Date(Number(t.atMs)).toISOString(), t.size, t.byName || t.by, t.sourceId, t.algorithm, t.claimed, counted(t), t.part]);

export function sentSection(ctx, view, first) {
  const { name } = first;
  const readings = createReadings();
  let config = null;
  const asked = { text: '', refused: false };
  /** `{ transfers, checking, next }` of everything shown. */
  let got = null;
  let reporting = false;
  const at = (role) => ctx.body.querySelector(`[data-role="${role}"]`);
  const every = () => config.transfer.checksumRequired;

  const ask = (limit, before = null) => ctx.api.sent(name, { text: asked.text || null, refused: asked.refused, before, limit });

  // ---- the list ----

  const skeleton = () => `${text(T('sent.what'))}
    <div data-role="refused-only"></div>
    <div class="s3p-bar"><tf-searchbox data-role="name" value="${escapeAttr(asked.text)}" placeholder="${escapeAttr(T('sent.search'))}"></tf-searchbox>
      <div class="s3p-pick">${select('which', '', [['', T('sent.all')], ['refused', T('sent.only_refused')]], asked.refused ? 'refused' : '', { aria: T('sent.which') })}</div>
      <span class="s3p-space"></span><span data-role="reported" aria-live="polite"></span>${btn(T('sent.report'), { icon: 'download', act: 'report' })}</div>
    <div data-role="list">${loading()}</div>
    <div class="s3p-pager" data-role="rest"></div>`;

  function row(t) {
    // What is in the bucket opens; a refused file is not there to be opened.
    const key = t.outcome === 'match' ? t.key : t.storedAs;
    const sender = t.byName ? T('sent.by', { name: t.byName }) : '';
    const sub = [whyText(t), sender].filter(Boolean).join(', ');
    return {
      name: key ? nameCell(t.key, sub, ctx.href({ bucket: name, key, version: t.versionId })) : `<div class="s3p-cell"><b>${esc(t.key)}</b><span>${esc(sub)}</span></div>`,
      result: chip(RESULT[t.outcome][0], resultText(t.outcome), { dot: true }),
      time: esc(t.atMs == null ? T('sent.now') : fmtWhen(Number(t.atMs))),
    };
  }

  function draw() {
    // Without the requirement a good file leaves no line: that is said, with the way to change it.
    patchHtml(at('refused-only'), every() ? '' : `<div class="s3p-bar">${text(T('sent.refused_so_far'))}<span class="s3p-space"></span>${btn(T('sent.require'), { act: 'require' })}</div>`);
    const rows = [...got.checking.map((f) => ({ ...f, outcome: 'checking' })), ...got.transfers];
    // Whether the list would show good files too.
    const whole = every() && !asked.refused;
    patchHtml(at('list'), rows.length
      ? table('files', [['name', T('sent.col_file')], ['result', T('sent.col_result'), { width: '180px' }], ['time', T('sent.col_time'), { width: '200px' }]])
      : asked.text ? emptyState('search', got.next ? T('find.not_yet') : T('common.nothing_found'), '')
        : emptyState('check', T(whole ? 'sent.none' : 'sent.none_refused'), whole ? T('sent.none_text') : ''));
    if (rows.length) setRowsIfChanged(at('files'), rows.map(row));
    // The server reads a long list in parts, so a page may have nothing and still not be the last one.
    patchHtml(at('rest'), got.next ? btn(T(rows.length ? 'find.next' : 'find.go_on'), { act: 'more', size: 'sm' }) : '');
  }

  const show = (work) => readings.read(work, (next) => { got = next; ctx.notice(''); draw(); });

  /** As many as are on the screen, the newest first. */
  const again = async () => {
    config = await ctx.api.config(name);
    return ask(Math.min(MOST, Math.max(PAGE, got?.transfers.length || 0)));
  };

  async function attempt(work) {
    try { await show(work); } catch (err) { if (got) { if (!ctx.lost(err)) ctx.refused(err); } else ctx.failed(err); }
  }

  // ---- the report ----

  async function report() {
    if (reporting) return;
    reporting = true;
    const button = ctx.body.querySelector('[data-act="report"]');
    button.setAttribute('disabled', '');
    const lines = [reportHead()];
    try {
      for (let before = null; ;) {
        const part = await ask(MOST, before);
        for (const t of part.transfers) lines.push(reportLine(t));
        if (!readings.open) return;
        before = part.next;
        if (!before) break;
        patchHtml(at('reported'), esc(T('sent.reporting', { n: lines.length - 1 })));
      }
      saveText(`${T('sent.report_name')}-${name}-${isoDay(Date.now())}.csv`, lines);
    } catch (err) {
      ctx.refused(err);
    } finally {
      reporting = false;
      if (readings.open) {
        patchHtml(at('reported'), '');
        button.removeAttribute('disabled');
      }
    }
  }

  const acts = {
    report,
    more: () => attempt(async () => {
      const part = await ask(PAGE, got.next);
      return { ...part, checking: got.checking, transfers: [...got.transfers, ...part.transfers] };
    }),
    require: () => openChecks(ctx, name, config, { require: true, saved: () => attempt(again) }),
  };
  const onClick = (e) => {
    const b = e.target.closest?.('[data-act]');
    if (b && got && !b.hasAttribute('disabled')) acts[b.dataset.act]?.();
  };

  return {
    async start() {
      ctx.body.addEventListener('click', onClick);
      ctx.draw('sent', skeleton);
      at('name').addEventListener('search', (e) => { asked.text = (e.detail.value || '').trim(); attempt(again); });
      at('which').addEventListener('change', () => { asked.refused = at('which').value === 'refused'; attempt(again); });
      await attempt(again);
    },
    /** What is on the screen, read anew; a long list that somebody walks through stays as it is. */
    async refresh() {
      if (got && got.transfers.length <= MOST) await attempt(again);
    },
    stop() { readings.stop(); ctx.body.removeEventListener('click', onClick); },
  };
}
