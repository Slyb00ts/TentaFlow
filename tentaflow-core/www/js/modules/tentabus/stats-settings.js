// ===== File: modules/tentabus/stats-settings.js - "Ustawienia statystyk": where the history is kept, for how long, and how the sending goes =====
//
// The settings hold for every node, and the shared database receives the rows of
// every organization: the server lets an instance administrator read them and
// only a platform administrator save them.

import { escapeHtml, escapeAttr, toast } from '/js/utils.js';
import { I18n } from '/js/i18n.js';
import { patchHtml, setRowsIfChanged } from '/js/lib/dom-patch.js';
import { T, fmtCount, fmtBytes } from '/js/modules/tentabus/format.js';
import { openChangeWindow } from '/js/modules/tentabus/windows.js';
import { missingNodeLine } from '/js/modules/tentabus/stats-model.js';
import { namesTaken, TC } from '/js/modules/tentabus/bridge-model.js';
import '/js/components/tf-choice-card.js';
import '/js/components/tf-select.js';
import '/js/components/tf-input.js';
import '/js/components/tf-toggle.js';
import '/js/components/tf-alert.js';
import '/js/components/tf-table.js';

const S = (key, params) => T(`stats.settings.${key}`, params);

export const MINUTE_HOURS = { min: 6, max: 168, def: 48 };
export const HOUR_DAYS = { min: 7, max: 400, def: 90 };
const DEFAULTS = { enabled: true, storage: 'sqlite', minute: MINUTE_HOURS.def, hour: HOUR_DAYS.def };

const clockTime = (ms) => (ms ? new Intl.DateTimeFormat(I18n.getLanguage(), { day: '2-digit', month: '2-digit', hour: '2-digit', minute: '2-digit', second: '2-digit', hour12: false }).format(new Date(ms)) : '-');

/** The stored settings as the fields of the window hold them. */
export function draftOf(settings) {
  return {
    enabled: Boolean(settings.enabled),
    storage: settings.storage === 'postgres' ? 'postgres' : 'sqlite',
    bridge: settings.pgBridge && !settings.pgBridge.elsewhere ? settings.pgBridge.bridgeId : '',
    minute: Number(settings.minuteRetentionHours),
    hour: Number(settings.hourRetentionDays),
  };
}

export const inRange = (value, range) => Number.isInteger(value) && value >= range.min && value <= range.max;

/** Why the draft cannot be saved, as a translation key; `null` when it can. */
export function draftProblem(draft, settings) {
  if (draft.storage !== 'postgres') return null;
  if (!draft.bridge) return settings.pgBridge?.elsewhere ? null : 'stats.alarm.pg_bridge_not_set';
  const chosen = (settings.candidates || []).find((c) => c.bridgeId === draft.bridge);
  if (!chosen) return 'stats.alarm.pg_bridge_missing';
  return chosen.problem ? `stats.alarm.${chosen.problem}` : null;
}

/** The request of a save; an unchanged connection is kept by not naming it. */
export function saveRequest(instanceId, draft, current) {
  return {
    instanceId,
    enabled: draft.enabled,
    storage: draft.storage,
    pgBridgeId: draft.bridge && draft.bridge !== current.bridge ? draft.bridge : null,
    minuteRetentionHours: draft.minute,
    hourRetentionDays: draft.hour,
  };
}

function refusalText(err, describeError) {
  // The change is stored; only reading it back failed, so it must not be said to have failed.
  if (/bus\.stats_settings_saved_unread/.test(String(err?.message || ''))) return S('saved_unread');
  const code = /bus\.stats_invalid_settings: (\w+)/.exec(String(err?.message || ''))?.[1];
  if (!code) return describeError(err);
  return code.startsWith('pg_') ? T(`stats.alarm.${code}`) : S(`invalid.${code}`);
}

function fieldsHtml(settings) {
  const off = settings.canEdit ? '' : 'disabled';
  return `
    <div>${escapeHtml(S('lead'))}</div>
    ${settings.canEdit ? '' : `<tf-alert tone="info" message="${escapeAttr(S('read_only'))}"></tf-alert>`}
    <tf-toggle data-role="enabled" label="${escapeAttr(S('enabled'))}" ${off}></tf-toggle>
    <div class="tb-stats-label">${escapeHtml(S('storage'))}</div>
    <tf-choice-group data-role="storage" columns="1" aria-label="${escapeAttr(S('storage'))}">
      <tf-choice-card value="sqlite" icon="file" heading="${escapeAttr(S('sqlite'))}" description="${escapeAttr(S('sqlite_text'))}" ${off}></tf-choice-card>
      <tf-choice-card value="postgres" icon="database" heading="${escapeAttr(S('postgres'))}" description="${escapeAttr(S('postgres_text'))}" ${off}></tf-choice-card>
    </tf-choice-group>
    <div class="stack" data-role="pg" hidden>
      <tf-select data-role="bridge" label="${escapeAttr(S('connection'))}" hint="${escapeAttr(S('connection_hint'))}" ${off}></tf-select>
      <div data-role="bridge-note"></div>
      <div class="tb-stats-script" data-role="script-box" hidden>
        <span class="tb-stats-note">${escapeHtml(S('script_hint'))}</span>
        <tf-button variant="ghost" size="sm" icon="file-text" data-role="script">${escapeHtml(S('script_show'))}</tf-button>
      </div>
      <div data-role="health"></div>
      <div class="tb-stats-box"><b>${escapeHtml(S('outage_title'))}</b> ${escapeHtml(S('outage_text'))}</div>
      <div data-role="nodes-box" class="stack" hidden>
        <div class="tb-stats-label">${escapeHtml(S('nodes_title'))}</div>
        <tf-table data-role="nodes">
          <tf-column key="node" label="${escapeAttr(S('col_node'))}"></tf-column>
          <tf-column key="sent" label="${escapeAttr(S('col_sent'))}"></tf-column>
          <tf-column key="backlog" label="${escapeAttr(S('col_backlog'))}" align="num"></tf-column>
          <tf-column key="state" label="${escapeAttr(S('col_state'))}" renderer="html"></tf-column>
        </tf-table>
      </div>
    </div>
    <div class="tb-stats-retention">
      <tf-input data-role="minute" type="number" min="${MINUTE_HOURS.min}" max="${MINUTE_HOURS.max}" label="${escapeAttr(S('minute'))}" suffix="${escapeAttr(S('hours_suffix'))}" ${off}></tf-input>
      <tf-input data-role="hour" type="number" min="${HOUR_DAYS.min}" max="${HOUR_DAYS.max}" label="${escapeAttr(S('hour'))}" suffix="${escapeAttr(S('days_suffix'))}" ${off}></tf-input>
    </div>
    ${settings.canEdit ? `<div><tf-button variant="ghost" size="sm" icon="rotate" data-role="defaults">${escapeHtml(S('defaults'))}</tf-button></div>` : ''}
    <div class="tb-stats-label">${escapeHtml(S('use_title'))}</div>
    <tf-table data-role="use">
      <tf-column key="period" label="${escapeAttr(S('use_period'))}"></tf-column>
      <tf-column key="from" label="${escapeAttr(S('use_from'))}"></tf-column>
      <tf-column key="note" label="${escapeAttr(S('use_note'))}" fill></tf-column>
    </tf-table>
    <div class="tb-stats-label">${escapeHtml(S('usage_title'))}</div>
    <tf-table data-role="usage">
      <tf-column key="kind" label="${escapeAttr(S('usage_kind'))}" fill></tf-column>
      <tf-column key="rows" label="${escapeAttr(S('usage_rows'))}" align="num"></tf-column>
    </tf-table>
    <div class="tb-stats-note">${escapeHtml(S('usage_file', { size: fmtBytes(settings.fileBytes) }))}</div>
    <div class="tb-stats-box">${escapeHtml(S('journal_note'))}</div>`;
}

const chip = (tone, label) => `<span class="tf-chip tf-chip--outline ${tone}">${escapeHtml(label)}</span>`;

function healthHtml(settings, ctx) {
  if (settings.storage !== 'postgres') return '';
  const nodes = settings.nodes || [];
  const problems = nodes.flatMap((n) => (n.alarms || []).map((a) => `${ctx.nodeName(n.nodeId, n.nodeLabel)}: ${ctx.alarmText(a)}`));
  for (const n of settings.nodesMissing || []) problems.push(missingNodeLine(n, n.nodeId ? ctx.nodeName(n.nodeId, n.nodeLabel) : '-', T));
  if (problems.length) return `<tf-alert tone="warning" title="${escapeAttr(S('health_bad'))}" message="${escapeAttr(problems.join(' '))}"></tf-alert>`;
  const backlog = nodes.reduce((sum, n) => sum + Number(n.backlogRows), 0);
  return `<tf-alert tone="success" title="${escapeAttr(S('health_ok'))}" message="${escapeAttr(S('health_ok_text', { count: fmtCount(backlog), n: backlog }))}"></tf-alert>`;
}

/** Reads the settings and opens the window; a refusal to read them is a toast. */
export async function openStatsSettings(ctx) {
  let settings;
  try {
    ({ settings } = await ctx.api('busStatsSettingsGetRequest', { instanceId: ctx.instanceId }));
  } catch (err) {
    toast(ctx.describeError(err), 'error');
    return null;
  }
  const current = draftOf(settings);
  let storage = current.storage;
  // TB-08 #2: a newly chosen connection is tested before a save, and a table of its schema that takes a name the
  // statistics need (TFS03 `stats_name_taken`) is said and holds the save. `bridgeId` = the connection asked about.
  let names = { bridgeId: '', checking: false, taken: null };
  const namesProblem = (draft) => {
    if (draft.storage !== 'postgres' || !draft.bridge || draft.bridge !== names.bridgeId) return null;
    if (names.checking) return TC('table_names.checking');
    return names.taken ? TC('table_names.stats_title') : null;
  };

  return openChangeWindow({
    title: S('title'),
    icon: 'settings',
    width: 760,
    cls: 'tb-stats-settings',
    current,
    fields: () => fieldsHtml(settings),
    wire: (win, sync) => {
      const q = (role) => win.querySelector(`[data-role="${role}"]`);
      const paintPg = () => {
        q('pg').hidden = storage !== 'postgres';
        const draft = q('bridge').value;
        const chosen = (settings.candidates || []).find((c) => c.bridgeId === draft);
        const notes = [];
        if (settings.pgBridge?.elsewhere && !draft) notes.push(S('elsewhere'));
        if (!(settings.candidates || []).length) notes.push(S('no_candidates'));
        if (chosen && !chosen.enabled) notes.push(T('stats.alarm.pg_bridge_disabled'));
        if (chosen) notes.push(S('tables', { schema: chosen.schema }));
        if (chosen && names.checking && names.bridgeId === draft) notes.push(TC('table_names.checking'));
        const taken = names.taken && names.bridgeId === draft
          ? `<tf-alert tone="warning" title="${escapeAttr(TC('table_names.stats_title'))}" message="${escapeAttr(TC('table_names.stats', names.taken))}"></tf-alert>`
          : '';
        patchHtml(q('bridge-note'), notes.map((text) => `<div class="tb-stats-note">${escapeHtml(text)}</div>`).join('') + taken);
        q('script-box').hidden = !chosen;
      };
      const fill = (values) => {
        q('enabled').toggleAttribute('checked', values.enabled);
        storage = values.storage;
        q('storage').value = values.storage;
        q('minute').value = String(values.minute);
        q('hour').value = String(values.hour);
      };
      const options = (settings.candidates || []).map((c) => ({ value: c.bridgeId, label: S('connection_option', { name: c.name, address: c.address, database: c.database }) }));
      q('bridge').setOptions([{ value: '', label: S('connection_none') }, ...options], current.bridge);
      fill(current);
      // The connection test of the chosen bridge, once per choice; an answer for a connection no longer chosen is dropped.
      const checkNames = async () => {
        const bridgeId = storage === 'postgres' ? q('bridge').value : '';
        if (bridgeId === names.bridgeId) return;
        names = { bridgeId, checking: Boolean(bridgeId) && bridgeId !== current.bridge, taken: null };
        if (!names.checking) return;
        let taken = null;
        try {
          taken = namesTaken(await ctx.api('busBridgeTestRequest', { instanceId: ctx.instanceId, bridgeId, draft: null, secrets: [] }));
        } catch {
          // A test that cannot run says nothing about the names: the statistics raise their own alarm if one is taken.
        }
        if (names.bridgeId !== bridgeId || !win.isConnected) return;
        names = { bridgeId, checking: false, taken };
        paintPg();
        sync();
      };
      q('storage').addEventListener('change', (e) => { storage = e.detail?.value || storage; checkNames(); paintPg(); sync(); });
      q('bridge').addEventListener('change', () => { checkNames(); paintPg(); sync(); });
      q('enabled').addEventListener('change', sync);
      for (const role of ['minute', 'hour']) {
        q(role).addEventListener('input', () => {
          const range = role === 'minute' ? MINUTE_HOURS : HOUR_DAYS;
          if (inRange(Number(q(role).value), range)) q(role).removeAttribute('error');
          else q(role).setAttribute('error', S('range', { min: fmtCount(range.min), max: fmtCount(range.max) }));
          sync();
        });
        q(role).setAttribute('hint', S(`${role}_hint`, { min: fmtCount((role === 'minute' ? MINUTE_HOURS : HOUR_DAYS).min), max: fmtCount((role === 'minute' ? MINUTE_HOURS : HOUR_DAYS).max), def: fmtCount((role === 'minute' ? MINUTE_HOURS : HOUR_DAYS).def) }));
      }
      q('script').addEventListener('click', () => { if (q('bridge').value) ctx.openScript(q('bridge').value); });
      q('defaults')?.addEventListener('click', () => {
        fill(DEFAULTS);
        for (const role of ['minute', 'hour']) q(role).removeAttribute('error');
        paintPg();
        sync();
      });
      patchHtml(q('health'), healthHtml(settings, ctx));
      q('nodes-box').hidden = !(settings.nodes || []).length;
      setRowsIfChanged(q('nodes'), (settings.nodes || []).map((n) => ({
        node: ctx.nodeName(n.nodeId, n.nodeLabel),
        sent: clockTime(n.shippedThroughMs),
        backlog: fmtCount(n.backlogRows),
        state: (n.alarms || []).length ? chip('err', S('node_alarm'))
          : !n.active ? chip('neutral', S('node_idle'))
            : n.backlogRows > 0 ? chip('warn', S('node_behind')) : chip('ok', S('node_current')),
      })));
      setRowsIfChanged(q('use'), ['short', 'long'].map((span) => ({
        period: S(`use_${span}_period`),
        from: S(`use_${span}_from`),
        note: S(`use_${span}_note`, { hours: fmtCount(current.minute) }),
      })));
      setRowsIfChanged(q('usage'), [
        { kind: S('usage_minute'), rows: fmtCount(settings.minuteRows) },
        { kind: S('usage_hour'), rows: fmtCount(settings.hourRows) },
      ]);
      paintPg();
    },
    draft: (win) => {
      const q = (role) => win.querySelector(`[data-role="${role}"]`);
      const minute = Number(q('minute').value);
      const hour = Number(q('hour').value);
      if (!inRange(minute, MINUTE_HOURS) || !inRange(hour, HOUR_DAYS)) return null;
      return { enabled: q('enabled').hasAttribute('checked'), storage, bridge: q('bridge').value || '', minute, hour };
    },
    problem: (draft) => {
      const key = draftProblem(draft, settings);
      return key ? T(key) : namesProblem(draft);
    },
    impact: (d) => {
      const lines = [];
      if (d.enabled !== current.enabled) lines.push(S(d.enabled ? 'impact_on' : 'impact_off'));
      if (d.storage !== current.storage) lines.push(S(d.storage === 'postgres' ? 'impact_to_postgres' : 'impact_to_sqlite'));
      else if (d.bridge !== current.bridge) lines.push(S('impact_bridge'));
      if (d.minute !== current.minute || d.hour !== current.hour) lines.push(S('impact_retention', { hours: fmtCount(d.minute), days: fmtCount(d.hour) }));
      lines.push(S('impact_audit'));
      return lines;
    },
    save: async (d) => {
      try {
        return await ctx.api('busStatsSettingsSetRequest', saveRequest(ctx.instanceId, d, current));
      } catch (err) {
        if (!/bus\.stats_settings_saved_unread/.test(String(err?.message || ''))) throw err;
        toast(refusalText(err, ctx.describeError), 'error');
        return null;
      }
    },
    describeError: (err) => refusalText(err, ctx.describeError),
    onSaved: (draft, result) => {
      if (result) toast(S('saved'), 'success');
      ctx.onSaved();
    },
  });
}
