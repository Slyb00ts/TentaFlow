// ===== File: modules/tentabus/journal-bridge.js - what a message journal bridge adds to the wizard and to its page =====
//
// A journal bridge writes rows to PostgreSQL or to a SQLite file on each node:
// it has no routes of its own to edit (a topic is switched on from the topic's
// card) and a different set of settings. The connection to PostgreSQL uses the
// shared connection form; what is here is the choice of backend, the table and
// retention, the SQL script an external administrator runs, and the sections
// of the page that only a journal has.

import { escapeHtml, escapeAttr, toast } from '/js/utils.js';
import { I18n } from '/js/i18n.js';
import { patchHtml } from '/js/lib/dom-patch.js';
import { fmtCount } from '/js/modules/tentabus/format.js';
import { windowEl, openChangeWindow } from '/js/modules/tentabus/windows.js';
import * as M from '/js/modules/tentabus/bridge-model.js';
import { labelCells } from '/js/modules/tentabus/bridge-forms.js';
import '/js/components/tf-input.js';
import '/js/components/tf-button.js';
import '/js/components/tf-segmented.js';
import '/js/components/tf-alert.js';
import '/js/components/tf-choice-card.js';

const { TB } = M;
const sprite = (id) => `<svg class="icon" aria-hidden="true"><use href="#i-${id}"/></svg>`;
const chip = (tone, label) => `<span class="tf-chip tf-chip--outline ${tone}">${escapeHtml(label)}</span>`;

/** The place of a SQLite journal on every node: the file is named after the bridge id, which a new bridge does not have yet. */
export const journalFile = (bridgeId) => TB('journal.file_path', { id: bridgeId || TB('journal.file_id') });

export const isJournal = (detail) => detail?.config?.kind === 'message_log';

/** The sections of a journal bridge's page: a file journal has no connection to show. */
export function journalSections(detail) {
  const file = M.connectionDraftFromConfig(detail.config).backend === 'sqlite';
  return ['state', ...(file ? [] : ['connection']), 'table', 'topics', 'access', 'log', 'advanced'];
}

export function backendCardsHtml(draft) {
  return `
    <div class="wizard-section-sub">${escapeHtml(TB('journal.where'))}</div>
    <tf-choice-group data-role="backend" value="${escapeAttr(draft.backend)}" columns="2" aria-label="${escapeAttr(TB('journal.where'))}">
      <tf-choice-card value="postgres" icon="database" heading="PostgreSQL" description="${escapeAttr(TB('journal.backend_postgres'))}"></tf-choice-card>
      <tf-choice-card value="sqlite" icon="file-text" heading="${escapeAttr(TB('journal.backend_sqlite_title'))}" description="${escapeAttr(TB('journal.backend_sqlite'))}"></tf-choice-card>
    </tf-choice-group>`;
}

/** The fields of the table (PostgreSQL) or of the file (SQLite) with the retention. */
export function tableFieldsHtml(draft, bridgeId) {
  const sqlite = draft.backend === 'sqlite';
  const number = (field, label, hint, suffix) => `<tf-input data-field="${field}" type="number" inputmode="numeric" min="1" label="${escapeAttr(TB(label))}" hint="${escapeAttr(TB(hint))}" suffix="${escapeAttr(suffix)}" value="${escapeAttr(draft[field])}"></tf-input>`;
  if (sqlite) {
    return `<div class="stack">
      <div class="tb-vrows"><div class="tb-vrow"><div class="tb-vr-label">${escapeHtml(TB('journal.file_label'))}</div>
        <div><div class="tb-vr-value mono">${escapeHtml(journalFile(bridgeId))}</div><div class="tb-vr-hint">${escapeHtml(TB('journal.file_hint'))}</div></div></div></div>
      <div class="form-grid-2">
        ${number('retentionDays', 'journal.retention', 'journal.retention_hint', TB('journal.days_unit'))}
        ${number('maxFileMb', 'journal.max_file', 'journal.max_file_hint', 'MB')}
      </div>
      <tf-alert tone="info" title="${escapeAttr(TB('journal.nodes_title'))}" message="${escapeAttr(TB('journal.nodes_text'))}"></tf-alert>
    </div>`;
  }
  return `<div class="stack">
    <div class="wizard-section-sub">${escapeHtml(TB('journal.managed_title'))}</div>
    <tf-choice-group data-role="schemaMode" value="${escapeAttr(draft.schemaMode)}" columns="2" aria-label="${escapeAttr(TB('journal.managed_title'))}">
      <tf-choice-card value="managed" icon="settings" heading="${escapeAttr(TB('journal.managed'))}" description="${escapeAttr(TB('journal.managed_desc'))}"></tf-choice-card>
      <tf-choice-card value="external" icon="database" heading="${escapeAttr(TB('journal.external'))}" description="${escapeAttr(TB('journal.external_desc'))}"></tf-choice-card>
    </tf-choice-group>
    <div><tf-button variant="ghost" icon="file-text" data-role="script">${escapeHtml(TB('journal.script_show'))}</tf-button></div>
    <div class="form-grid-2">
      <tf-input data-field="table" label="${escapeAttr(TB('journal.table'))}" hint="${escapeAttr(TB('journal.table_hint'))}" value="${escapeAttr(draft.table)}" autocomplete="off" spellcheck="false"></tf-input>
      ${number('retentionDays', 'journal.retention', 'journal.retention_hint', TB('journal.days_unit'))}
    </div>
  </div>`;
}

/** Binds the fields to the draft. `onChange()` after every edit, `onScript()` for "Pokaż skrypt SQL". */
export function wireTableFields(root, draft, { onChange, onScript }) {
  root.querySelector('[data-role="schemaMode"]')?.addEventListener('change', (e) => { draft.schemaMode = e.detail.value; onChange(); });
  root.querySelector('[data-role="script"]')?.addEventListener('click', onScript);
  for (const name of ['table', 'retentionDays', 'maxFileMb']) {
    const el = root.querySelector(`[data-field="${name}"]`);
    if (!el) continue;
    const read = () => {
      draft[name] = String(el.value ?? '').trim();
      const code = M.connectionProblems(draft)[name];
      if (code) el.setAttribute('error', TB(`journal.err.${name}`));
      else el.removeAttribute('error');
      onChange();
    };
    el.addEventListener('input', read);
    el.addEventListener('change', read);
  }
}

/**
 * The SQL for the database administrator; nothing is run from here. Two scripts
 * for the same connection: the journal's table, and the tables of the shared
 * statistics history (`kind` = `journal` or `stats` says which one shows first).
 */
export function openScriptWindow({ call, instanceId, schema, table, role, describeError, kind = 'journal' }) {
  const win = windowEl({ title: TB('journal.script_title'), icon: 'database', width: 760 });
  win.innerHTML = `
    <div slot="body" class="stack">
      <tf-segmented data-role="which" value="${kind}" aria-label="${escapeAttr(TB('journal.script_which'))}"><option value="journal">${escapeHtml(TB('journal.script_journal'))}</option><option value="stats">${escapeHtml(TB('journal.script_stats'))}</option></tf-segmented>
      <div class="muted" data-role="lead"></div>
      <pre class="tb-stats-preview" data-role="script"></pre>
    </div>
    <div slot="footer">
      <span class="tb-foot-note">${escapeHtml(TB('journal.script_note'))}</span>
      <tf-button variant="secondary" icon="copy" data-act="copy" disabled>${escapeHtml(TB('journal.script_copy'))}</tf-button>
      <tf-button variant="primary" data-act="close">${escapeHtml(I18n.t('common.close'))}</tf-button>
    </div>`;
  document.body.appendChild(win);
  const pre = win.querySelector('[data-role="script"]');
  const copy = win.querySelector('[data-act="copy"]');
  let script = '';
  let turn = 0;
  const show = async (which) => {
    const mine = ++turn;
    script = '';
    copy.setAttribute('disabled', '');
    win.querySelector('[data-role="lead"]').textContent = TB(which === 'stats' ? 'journal.script_stats_lead' : 'journal.script_lead');
    pre.textContent = TB('journal.script_loading');
    const login = role || 'tentabus_log';
    try {
      const reply = which === 'stats'
        ? await call('busStatsExternalScriptRequest', { instanceId, schema, role: login })
        : await call('busLogExternalScriptRequest', { instanceId, schema, table, role: login });
      // A slower answer for the other script is dropped.
      if (mine !== turn) return;
      script = reply.script || '';
      pre.textContent = script;
      copy.removeAttribute('disabled');
    } catch (err) {
      if (mine === turn) pre.textContent = describeError(err);
    }
  };
  win.querySelector('[data-role="which"]').addEventListener('change', (e) => { if (e.detail?.value) show(e.detail.value); });
  win.addEventListener('click', async (e) => {
    const btn = e.target.closest('[data-act]');
    if (!btn || btn.hasAttribute('disabled')) return;
    if (btn.dataset.act === 'close') { win.close(); return; }
    try {
      await navigator.clipboard.writeText(script);
      toast(TB('journal.script_copied'), 'success');
    } catch { toast(TB('journal.script_copy_failed'), 'error'); }
  });
  show(kind);
  return win;
}

// ---------------------------------------------------------------------------
// The sections of the page
// ---------------------------------------------------------------------------

const row = (label, value, hint = '') => `<div class="tb-vrow"><div class="tb-vr-label">${escapeHtml(label)}</div>
  <div><div class="tb-vr-value">${value}</div>${hint ? `<div class="tb-vr-hint">${escapeHtml(hint)}</div>` : ''}</div></div>`;

const card = (icon, title, body, actions = '') => `
  <div class="section-card">
    <div class="section-card-head"><div class="title">${sprite(icon)} ${escapeHtml(title)}</div><div class="actions">${actions}</div></div>
    ${body}
  </div>`;

/** "Tabela i retencja" / "Plik i retencja". */
export function paintJournalTable(root, view) {
  const d = view.detail;
  const c = M.connectionDraftFromConfig(d.config);
  const sqlite = c.backend === 'sqlite';
  const rows = sqlite
    ? [
      row(TB('journal.file_label'), `<span class="mono">${escapeHtml(journalFile(d.bridgeId))}</span>`, TB('journal.file_hint')),
      row(TB('journal.retention'), escapeHtml(TB('journal.days', { count: fmtCount(Number(c.retentionDays)), n: Number(c.retentionDays) }))),
      row(TB('journal.max_file'), escapeHtml(`${fmtCount(Number(c.maxFileMb))} MB`)),
    ]
    : [
      row(TB('journal.table'), `<span class="mono">${escapeHtml(`${c.schema}.${c.table}`)}</span>`),
      row(TB('journal.managed_title'), escapeHtml(TB(`journal.${c.schemaMode}`)), TB(`journal.${c.schemaMode}_desc`)),
      row(TB('journal.retention'), escapeHtml(TB('journal.days', { count: fmtCount(Number(c.retentionDays)), n: Number(c.retentionDays) }))),
    ];
  const actions = [
    sqlite ? '' : `<tf-button variant="ghost" size="sm" icon="file-text" data-act="journal-script">${escapeHtml(TB('journal.script_show'))}</tf-button>`,
    view.canWrite ? `<tf-button variant="secondary" size="sm" icon="edit" data-act="journal-table">${escapeHtml(TB(sqlite ? 'journal.file_edit' : 'connection.edit'))}</tf-button>` : '',
  ].join('');
  patchHtml(root, card('database', TB(sqlite ? 'detail.section.file' : 'detail.section.table'), `<div class="tb-vrows">${rows.join('')}</div>`, actions));
}

/** "Topiki w dzienniku": what the bridge records now; switching it is on the topic's card. */
export function paintJournalTopics(root, view) {
  const d = view.detail;
  const routes = d.config.routes || [];
  const figures = view.figures || new Map();
  const listed = new Set(routes.map((r) => r.topic));
  const others = (view.allTopics || []).filter((t) => !listed.has(t));
  const rows = routes.map((r) => {
    const f = figures.get(r.routeId);
    const mode = M.journalModeText(r);
    return `<tr><td class="mono tb-cell-topic">${escapeHtml(r.topic)}</td><td>${chip({ metadata: 'neutral', content_masked: 'ok', content_full: 'warn' }[M.journalContentMode(r)], mode)}</td>
      <td class="num">${f ? escapeHtml(fmtCount(f.msgs)) : '-'}</td><td class="num">${f ? escapeHtml(fmtCount(f.lag)) : '-'}</td>
      <td class="tb-row-actions"><tf-button variant="secondary" size="sm" data-act="journal-topic" data-topic="${escapeAttr(r.topic)}">${escapeHtml(TB('journal.open_topic'))}</tf-button></td></tr>`;
  }).join('');
  patchHtml(root, `
    ${card('list', TB('journal.topics_title'), `<div class="muted">${escapeHtml(TB('journal.topics_lead'))}</div>
      ${routes.length ? `<table class="tb-table tb-table--cards"><thead><tr><th>${escapeHtml(TB('access.col_topic'))}</th><th>${escapeHtml(TB('journal.col_mode'))}</th><th class="num">${escapeHtml(TB('state.routes_msgs'))}</th><th class="num">${escapeHtml(TB('state.routes_lag'))}</th><th></th></tr></thead><tbody>${rows}</tbody></table>` : `<div class="muted">${escapeHtml(TB('journal.topics_none'))}</div>`}`)}
    ${others.length ? card('info', TB('journal.topics_without'), `<div class="muted">${escapeHtml(TB('journal.topics_without_text', { topics: others.join(', ') }))}</div>`) : ''}`);
  labelCells(root);
}

/** "Zmień" on the table section: the retention, the managing side and the table name (PostgreSQL), or the file limit. */
export function openJournalTableWindow({ api, detail, call, instanceId, describeError, onDone }) {
  const stored = M.connectionDraftFromConfig(detail.config);
  const draft = M.connectionDraftFromConfig(detail.config);
  const keys = ['schemaMode', 'table', 'retentionDays', 'maxFileMb'];
  const flat = (d) => Object.fromEntries(keys.map((k) => [k, d[k]]));
  return openChangeWindow({
    title: TB('journal.table_window', { name: detail.config.name }),
    icon: 'database',
    width: 640,
    cls: 'tb-change-window tb-bridge-window',
    fields: () => tableFieldsHtml(draft, detail.bridgeId),
    wire: (win, sync) => wireTableFields(win.querySelector('[slot="body"]'), draft, {
      onChange: sync,
      onScript: () => openScriptWindow({ call, instanceId, schema: draft.schema, table: draft.table, role: draft.username, describeError }),
    }),
    draft: () => flat(draft),
    current: flat(stored),
    problem: () => {
      const p = M.connectionProblems(draft);
      const first = keys.find((k) => p[k]);
      return first ? TB(`journal.err.${first}`) : null;
    },
    impact: () => [
      Number(draft.retentionDays) < Number(stored.retentionDays) ? TB('journal.impact_shorter') : TB('journal.impact'),
    ],
    describeError,
    save: async () => ({ bridge: await api.update(detail, { endpoint: M.buildEndpoint(draft, M.endpointOf(detail.config)) }, false) }),
    onSaved: onDone,
  });
}
