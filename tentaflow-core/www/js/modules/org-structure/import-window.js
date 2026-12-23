// =============================================================================
// File: modules/org-structure/import-window.js
// Description: A structure file (CSV or XLSX) taken into the draft. The server
//   reads the file as a dry run and answers with the rows it needs a decision
//   on, the structure the file would leave and the operations that lead there;
//   the operations become the draft, so nothing is saved until the
//   administrator saves the draft like any other edit. The report is always
//   the one of the current file, mode and decisions.
// =============================================================================

import { I18n } from '/js/i18n.js';
import { escapeAttr, escapeHtml } from '/js/utils.js';
import { downloadText } from '/js/lib/download.js';
import '/js/components/tf-file-input.js';
import '/js/components/tf-segmented.js';
import { diffStructures } from '/js/modules/org-structure/diff.js';
import { changesHtml, emptyHtml, rowHtml } from '/js/modules/org-structure/draft-windows.js';
import { dayOf, roleFor } from '/js/modules/org-structure/edit-ops.js';
import { opsFromWire } from '/js/modules/org-structure/history-model.js';
import { button, icon } from '/js/lib/workspace.js';
import { et } from '/js/modules/org-structure/texts.js';
import { block, openForm } from '/js/modules/org-structure/windows.js';
import { writeErrorText } from '/js/modules/org-structure/write.js';

/**
 * The dashboard socket carries a frame of at most 1 MiB and the file travels inside one request, so a bigger
 * file is refused before it is sent - with the server's own `file_too_large` sentence.
 */
const MAX_FILE_BYTES = 900 * 1024;
const TABS = ['errors', '+', '~', '-'];

const it = (key, params) => I18n.t(`org_structure.import.${key}`, params);

// A key this build has no sentence for reads as a generic sentence that names the code, never as a blank line.
function known(key, params, fallbackKey) {
  const text = it(key, params);
  return text && text !== `org_structure.import.${key}` ? text : it(fallbackKey, params);
}

/** `csv` or `xlsx` by the file name's extension; null for anything else. */
function formatOf(name) {
  const extension = /\.([a-z0-9]+)$/i.exec(name)?.[1].toLowerCase();
  return extension === 'csv' || extension === 'xlsx' ? extension : null;
}

const issueTitle = (issue) => (issue.kind === 'rejected' && issue.code
  ? writeErrorText({ code: issue.code })
  : known(`issue_${issue.kind}`, { value: issue.value ?? '', kind: issue.kind }, 'issue_unknown'));

/** "88-89", "131, 134" or "47": the rows an issue is about, as the spreadsheet numbers them. */
function rowsOf(issue) {
  const rows = [...new Set([...(issue.rows ?? []), issue.row].filter(Boolean))].sort((a, b) => a - b);
  const consecutive = rows.length > 1 && rows.every((n, i) => i === 0 || n === rows[i - 1] + 1);
  return { count: rows.length, rows: consecutive ? `${rows[0]}-${rows[rows.length - 1]}` : rows.join(', ') };
}

/** The unit types the file adds; the preview names them only by the id its units carry, a warning gives the name. */
function typesAdded(report) {
  return (report.warnings ?? []).filter((x) => x.kind === 'unit_type_created').flatMap((x) => {
    const unitId = report.rows.find((row) => row.row === x.row)?.unitId;
    const id = report.preview.units.find((u) => u.unitId === unitId)?.typeId;
    return id ? [{ id, name: x.value }] : [];
  });
}

/** The decisions the server accepts for one error, the likely one first. */
function decisionsFor(issue) {
  if (!issue.row || issue.kind === 'resolution_not_applicable') return [];
  const out = [];
  if (issue.kind === 'unknown_person' && issue.suggestion) out.push('use_suggested_login');
  if (issue.kind === 'unknown_person' || issue.kind === 'ambiguous_person') out.push('leave_vacant');
  return [...out, 'skip_row'];
}

function issueHtml(issue, report) {
  const { count, rows } = rowsOf(issue);
  const row = report.rows?.find((x) => x.row === issue.row);
  const note = [
    [row?.unitCode, row?.positionCode].filter(Boolean).join(' · '),
    issue.column ? known(`col_${issue.column}`, {}, 'col_unknown') : '',
    issue.value ? it('in_file', { value: issue.value }) : '',
    issue.suggestion && issue.kind !== 'unknown_person' ? it('suggestion', { value: issue.suggestion }) : '',
  ].filter(Boolean).join(' · ');
  const actions = decisionsFor(issue).map((action, i) => button('decide', it(`act_${action}`, { login: issue.suggestionLabel ?? issue.suggestion }), {
    id: `${issue.row}:${action}`, variant: i ? 'ghost' : 'secondary',
  }));
  const title = count ? it('row_problem', { count, rows, text: issueTitle(issue) }) : issueTitle(issue);
  return rowHtml('-', 'alert', title, escapeHtml(note), `<span class="os-acts">${actions.join('')}</span>`);
}

/** Opens the window; the file is compared with the structure as it is saved, on the day of the draft. */
export function importWindow(app, anchor = null) {
  const base = app.draft ? app.base : app.liveStructure;
  const day = app.draft?.day ?? app.today;
  let file = null;
  let report = null;
  let failure = '';
  let changes = [];
  let resolutions = [];
  let mode = 'upsert';
  let tab = 'errors';
  let asked = 0;

  const drop = document.createElement('tf-file-input');
  for (const [name, value] of Object.entries({ class: 'os-drop', accept: '.csv,.xlsx', icon: 'upload', label: it('drop'), hint: it('drop_hint') })) drop.setAttribute(name, value);
  const how = document.createElement('tf-segmented');
  how.setAttribute('aria-label', it('mode'));
  how.innerHTML = `<option value="upsert">${escapeHtml(it('mode_upsert'))}</option><option value="replace">${escapeHtml(it('mode_replace'))}</option>`;
  how.setAttribute('value', mode);
  const result = block('', 'os-imp');
  const note = app.draft?.ops.length ? block(`${icon('alert')}<span>${escapeHtml(it('replaces_draft'))}</span>`, 'os-note is-warn') : null;

  const errors = () => report?.errors ?? [];
  const listed = () => (tab === 'errors' ? errors() : changes.filter((x) => x.op === tab));

  // A plan happens on its day whatever the file says; otherwise the days of the file are kept.
  const earlier = () => !app.plan && opsFromWire(report.ops).some((op) => dayOf(op) && dayOf(op) < report.asOf);

  const draw = () => {
    if (failure) {
      result.innerHTML = `<div class="os-changes">${rowHtml('-', 'alert', failure, '')}</div>`;
      return;
    }
    if (!report) {
      result.innerHTML = '';
      return;
    }
    const count = (id) => (id === 'errors' ? errors().length : changes.filter((x) => x.op === id).length);
    const words = { errors: 'to_decide', '+': 'added', '~': 'changed', '-': 'removed' };
    const kpis = TABS.map((id) => `<tf-button variant="ghost" role="tab" data-tab="${escapeAttr(id)}" aria-selected="${id === tab}"${id === 'errors' && count(id) ? ' data-tone="bad"' : ''}>`
      + `<b>${count(id)}</b>${escapeHtml(it(words[id], { count: count(id) }))}</tf-button>`).join('');
    const list = listed();
    const warnings = tab === 'errors' ? report.warnings ?? [] : [];
    const body = tab === 'errors'
      ? (list.length ? `<div class="os-changes">${list.map((x) => issueHtml(x, report)).join('')}</div>`
        : emptyHtml('check-circle', it(changes.length ? 'can_load' : 'nothing_changes'), [earlier() ? it('own_days') : '', resolutions.length ? it('decisions', { count: resolutions.length }) : ''].filter(Boolean).join(' ')))
      : changesHtml(list);
    result.innerHTML = `<div class="os-kpis" role="tablist" aria-label="${escapeAttr(it('result'))}">${kpis}</div>${body}${warnings.length
      ? `<ul class="os-list">${warnings.map((x) => {
        const { count: n, rows } = rowsOf(x);
        return `<li>${escapeHtml(n ? it('row_problem', { count: n, rows, text: issueTitle(x) }) : `${issueTitle(x)}${x.value ? `: ${x.value}` : ''}`)}</li>`;
      }).join('')}</ul>` : ''}`;
  };

  /** Reads the file again with the current mode and decisions; an answer overtaken by a newer question is dropped. */
  async function read() {
    if (!file) return;
    asked += 1;
    const own = asked;
    failure = '';
    result.setAttribute('aria-busy', 'true');
    try {
      const answer = (await app.send('orgImportDryRunRequest', { format: file.format, bytes: file.bytes, mode, asOf: day, resolutions })).report;
      if (own !== asked) return;
      if (answer.fileError) {
        const { code, field } = answer.fileError;
        report = null;
        failure = known(`file_error_${code}`, { column: field ? known(`col_${field}`, {}, 'col_unknown') : '', code }, 'file_error_unknown');
      } else {
        report = answer;
        changes = report.preview ? diffStructures(base, app.structureFrom(report.preview, [...base.types.values(), ...typesAdded(report)]), et) : [];
        drop.setAttribute('label', it('file_meta', { name: file.name, count: report.counts.rows }));
      }
    } catch (err) {
      if (own !== asked) return;
      report = null;
      failure = it('request_failed', { message: err.message || '' });
    }
    result.removeAttribute('aria-busy');
    draw();
    result.dispatchEvent(new Event('change', { bubbles: true }));
  }

  async function pick(picked) {
    if (!picked) return;
    const format = formatOf(picked.name);
    asked += 1;
    file = null;
    report = null;
    resolutions = [];
    tab = 'errors';
    drop.setAttribute('label', picked.name);
    failure = !format ? it('file_bad_type') : picked.size > MAX_FILE_BYTES ? it('file_error_file_too_large') : '';
    if (!failure) {
      file = { name: picked.name, format, bytes: new Uint8Array(await picked.arrayBuffer()) };
      await read();
      return;
    }
    draw();
    result.dispatchEvent(new Event('change', { bubbles: true }));
  }

  drop.addEventListener('change', (e) => { pick(e.detail?.files?.[0]); });
  how.addEventListener('change', (e) => {
    mode = e.detail.value;
    read();
  });
  result.addEventListener('click', (e) => {
    const target = e.target.closest('tf-button');
    if (!target) return;
    e.stopPropagation();
    if (target.dataset.tab) {
      tab = target.dataset.tab;
      draw();
      return;
    }
    const [number, action] = target.dataset.id.split(':');
    const row = Number(number);
    // The login the administrator saw goes with the decision: a later run must not swap in another one.
    const login = action === 'use_suggested_login' ? errors().find((x) => x.row === row)?.suggestion : null;
    resolutions = [...resolutions.filter((x) => x.row !== row), { row, action, login }];
    read();
  });

  return openForm({
    title: it('title'), icon: 'upload', size: 'lg', anchor, submitLabel: it('load'), sections: [note, drop, how, result],
    canSubmit: () => Boolean(report) && !errors().length && changes.length > 0,
    extras: [{ id: 'template', icon: 'download', label: it('template_get'), run: () => downloadText(`${it('template_file')}.csv`, `\ufeff${it('template')}\n`, 'text/csv') }],
    submit: async () => {
      const ops = opsFromWire(report.ops).map((op) => ({
        ...op,
        ...(op.kind === 'positionCreate' ? { roleId: roleFor(base, op.name) } : {}),
        ...(dayOf(op) !== report.asOf ? { ownDay: dayOf(op) } : {}),
      }));
      await app.change(it('done', { count: changes.length }), () => ops, { strict: true, fresh: true });
      app.go('chart');
      app.screen.fit();
    },
  });
}
