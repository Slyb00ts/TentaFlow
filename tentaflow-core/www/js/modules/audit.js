// =============================================================================
// Plik: modules/audit.js
// Opis: Ekran dziennika audytu (admin). Lista wpisow z filtrami (rodzaj,
//       osoba, waznosc, data, search - wszystkie liczy serwer), paginacja,
//       eksport CSV, cleanup starych. Slowa wpisu: audit/words.js.
//       Komunikacja wylacznie przez binary protocol (AuditLog*Request).
//       Live update laczy server-push AuditEvent (prepend nowych zdarzen)
//       z polling co 10s (fallback dla sync z baza po odlaczeniu WS).
//       Wpis przebiegu niesie `correlation_id` - okno szczegolow pokazuje go
//       jako wiersz i oferuje przejscie do ekranu Zdarzenia zawezonego do tej
//       korelacji (#/events?correlation=<id>).
// =============================================================================

import { ApiBinary } from '/js/protocol/api-binary-shim.js';
import { byId, escapeHtml, escapeAttr, toast, formatDate } from '/js/utils.js';
import { I18n } from '/js/i18n.js';
import { TfWindow } from '/js/components/tf-window.js';
import { Router } from '/js/router.js';
import { createRefresher } from '/js/lib/refresh.js';
import { changeOf, detailsOf, reasonOf, whatAbout, whatHappened, whoDidIt } from '/js/modules/audit/words.js';
import '/js/components/tf-button.js';

// Stale modulu
const PAGE_SIZE = 100;
const REFRESH_MS = 10_000;

// Stan
let entries = [];
let totalCount = 0;
let offset = 0;
const NO_FILTERS = { kind: '', severity: '', person: '', search: '', fromDate: '', toDate: '' };
let filters = { ...NO_FILTERS };
let refresher = null;
let unsubscribePush = null;

function sprite(id) {
  return `<svg class="icon"><use href="#i-${id}"/></svg>`;
}

const AuditScreen = {
  get title() { return I18n.t('audit.title'); },

  render() {
    return `
      <div class="page-header">
        <div>
          <h1>${sprite('audit')} ${escapeHtml(I18n.t('audit.title'))}</h1>
          <div class="sub" id="audit-sub">${escapeHtml(I18n.t('common.loading'))}</div>
        </div>
        <div class="actions">
          <tf-button variant="ghost" icon="download" id="audit-export">
            ${escapeHtml(I18n.t('audit.export_csv'))}
          </tf-button>
          <tf-button variant="ghost" icon="trash" id="audit-cleanup">
            ${escapeHtml(I18n.t('audit.cleanup'))}
          </tf-button>
        </div>
      </div>

      <div class="card" style="padding: 14px; margin-bottom: 14px;">
        <div class="audit-filters">
          <tf-searchbox id="audit-f-search" placeholder="${escapeAttr(I18n.t('audit.filter_search'))}" debounce="300"></tf-searchbox>
          <tf-select id="audit-f-kind" value="">
            <option value="">${escapeHtml(I18n.t('audit.kind_all'))}</option>
            <option value="logins">${escapeHtml(I18n.t('audit.kind_logins'))}</option>
            <option value="refusals">${escapeHtml(I18n.t('audit.kind_refusals'))}</option>
            <option value="changes">${escapeHtml(I18n.t('audit.kind_changes'))}</option>
          </tf-select>
          <tf-input id="audit-f-person" placeholder="${escapeAttr(I18n.t('audit.filter_person'))}"></tf-input>
          <tf-select id="audit-f-severity" value="">
            <option value="">${escapeHtml(I18n.t('audit.severity_all'))}</option>
            <option value="info">${escapeHtml(I18n.t('audit.sev_info'))}</option>
            <option value="warn">${escapeHtml(I18n.t('audit.sev_warn'))}</option>
            <option value="err">${escapeHtml(I18n.t('audit.sev_err'))}</option>
          </tf-select>
          <tf-input id="audit-f-from" type="datetime-local" placeholder="${escapeAttr(I18n.t('audit.filter_from'))}"></tf-input>
          <tf-input id="audit-f-to" type="datetime-local" placeholder="${escapeAttr(I18n.t('audit.filter_to'))}"></tf-input>
          <tf-button variant="ghost" id="audit-f-clear">${escapeHtml(I18n.t('audit.clear_filters'))}</tf-button>
        </div>
      </div>

      <div class="card" style="padding: 0; overflow: hidden;">
        <div class="audit-row audit-head" style="background: var(--bg-2); color: var(--text-3); font-weight: 700; text-transform: uppercase; letter-spacing: 0.06em; font-size: 10px;">
          <span>${escapeHtml(I18n.t('audit.timestamp'))}</span>
          <span>${escapeHtml(I18n.t('audit.severity'))}</span>
          <span>${escapeHtml(I18n.t('audit.event'))}</span>
          <span>${escapeHtml(I18n.t('audit.actor'))}</span>
          <span>${escapeHtml(I18n.t('audit.ip'))}</span>
        </div>
        <div id="audit-body"></div>
      </div>

      <div id="audit-pagination" style="display: flex; justify-content: center; align-items: center; gap: 12px; margin-top: 14px;"></div>
    `;
  },

  async mount() {
    attachFilterHandlers();
    byId('audit-export')?.addEventListener('click', onExport);
    byId('audit-cleanup')?.addEventListener('click', onCleanup);

    renderBody();
    renderPagination();
    await loadEntries();

    refresher = createRefresher({
      run: loadEntries,
      intervalMs: REFRESH_MS,
      hiddenIntervalMs: REFRESH_MS * 4,
    });
    refresher.start();

    try {
      const client = await ApiBinary.client();
      unsubscribePush = client.addUnsolicitedListener(({ body }) => {
        if (body?._variant === 'AuditEventBody' && offset === 0 && filtersAreEmpty()) {
          prependLiveEvent(body);
        }
      });
    } catch (_) {
      // brak server-push - polling i tak podnosi nowe zdarzenia.
    }
  },

  unmount() {
    if (refresher) { refresher.dispose(); refresher = null; }
    if (unsubscribePush) { unsubscribePush(); unsubscribePush = null; }
    entries = [];
    totalCount = 0;
    offset = 0;
    filters = { ...NO_FILTERS };
  },
};

function attachFilterHandlers() {
  const apply = () => { offset = 0; loadEntries(); };

  byId('audit-f-search')?.addEventListener('search', (e) => {
    filters.search = e.detail?.value ?? '';
    apply();
  });
  byId('audit-f-severity')?.addEventListener('change', (e) => {
    filters.severity = e.detail?.value ?? '';
    apply();
  });
  byId('audit-f-kind')?.addEventListener('change', (e) => {
    filters.kind = e.detail?.value ?? '';
    apply();
  });
  byId('audit-f-person')?.addEventListener('change', (e) => {
    filters.person = String(e.detail?.value ?? '').trim();
    apply();
  });
  byId('audit-f-from')?.addEventListener('change', (e) => {
    filters.fromDate = e.detail?.value ?? '';
    apply();
  });
  byId('audit-f-to')?.addEventListener('change', (e) => {
    filters.toDate = e.detail?.value ?? '';
    apply();
  });
  byId('audit-f-clear')?.addEventListener('click', () => {
    filters = { ...NO_FILTERS };
    for (const id of ['audit-f-search', 'audit-f-severity', 'audit-f-kind', 'audit-f-person', 'audit-f-from', 'audit-f-to']) {
      const el = byId(id);
      if (el) el.setAttribute('value', '');
    }
    apply();
  });
}

function filtersAreEmpty() {
  return Object.values(filters).every((value) => !value);
}

// Buduje payload dla binary requesta. Wartosci puste = null po stronie protokolu.
function buildFilterPayload() {
  return {
    kind: filters.kind || null,
    severity: filters.severity || null,
    person: filters.person || null,
    fromDate: filters.fromDate ? new Date(filters.fromDate).toISOString() : null,
    toDate: filters.toDate ? new Date(filters.toDate).toISOString() : null,
    search: filters.search || null,
  };
}

async function loadEntries() {
  try {
    const payload = { ...buildFilterPayload(), offset, limit: PAGE_SIZE };
    const resp = await ApiBinary.one('auditLogListRequest', payload);
    entries = resp.entries || [];
    totalCount = Number(resp.totalCount ?? entries.length);
    renderBody();
    renderPagination();
    updateSubtitle();
  } catch (err) {
    toast(`${I18n.t('common.error')}: ${err.message}`, 'error');
  }
}

function prependLiveEvent(ev) {
  entries.unshift({
    id: 0,
    timestamp: new Date(Number(ev.tsEpoch || 0) * 1000).toISOString(),
    action: ev.eventKind,
    userId: null,
    addonId: null,
    resource: ev.resourceId ?? null,
    details: ev.message ?? null,
    ipAddress: null,
    nodeId: null,
  });
  if (entries.length > PAGE_SIZE) entries.length = PAGE_SIZE;
  totalCount += 1;
  renderBody();
  renderPagination();
  updateSubtitle();
}

// Mapowanie nazwy akcji na severity chip. Wzorzec z wireframe + istniejacy
// stary kod (modules/audit/AuditBinary.js chipStatusForKind).
export function severityForAction(action) {
  const a = String(action || '').toLowerCase();
  if (a.includes('error') || a.includes('fail') || a.includes('deny') || a.includes('reject')) return 'err';
  if (a.includes('warn') || a.includes('rate') || a.includes('offline')) return 'warn';
  if (a.includes('success') || a.includes('ok') || a.includes('create') || a.includes('pair') || a.includes('rotation') || a.includes('accept')) return 'ok';
  return 'info';
}

const STORED_SEVERITY = { info: 'info', ok: 'ok', warning: 'warn', warn: 'warn', error: 'err', err: 'err', critical: 'err', fatal: 'err' };

/**
 * The chip of a row: the severity the row was stored with when it has one ("warning" is `warn`,
 * "error" and "critical" are `err`), otherwise the guess from the action's name.
 */
export function severityOf(entry) {
  const stored = STORED_SEVERITY[String(entry?.severity ?? '').trim().toLowerCase()];
  return stored ?? severityForAction(entry?.action);
}

function renderBody() {
  const host = byId('audit-body');
  if (!host) return;
  if (entries.length === 0) {
    host.innerHTML = `<div class="empty-state" style="padding: 36px;">
      <div class="empty-state-text">${escapeHtml(I18n.t('audit.no_entries'))}</div>
    </div>`;
    return;
  }
  host.innerHTML = entries.map((e, idx) => {
    const sev = severityOf(e);
    const about = whatAbout(e);
    return `
      <div class="audit-row" data-idx="${idx}" style="cursor: pointer;">
        <span class="ts">${escapeHtml(formatTimestamp(e.timestamp))}</span>
        <span class="audit-sev ${sev}">${escapeHtml(I18n.t('audit.sev_' + sev))}</span>
        <span><strong>${escapeHtml(whatHappened(e))}</strong>${about ? `<br><span class="audit-about">${escapeHtml(about)}</span>` : ''}</span>
        <span>${escapeHtml(whoDidIt(e))}</span>
        <span class="ts">${escapeHtml(e.ipAddress ?? '-')}</span>
      </div>`;
  }).join('');

  host.querySelectorAll('.audit-row').forEach((el) => {
    el.addEventListener('click', () => {
      const idx = Number(el.dataset.idx);
      if (!Number.isNaN(idx) && entries[idx]) openEntryDetail(entries[idx]);
    });
  });
}

function formatTimestamp(ts) {
  if (!ts) return '-';
  const d = new Date(ts.includes('T') ? ts : ts.replace(' ', 'T') + 'Z');
  if (Number.isNaN(d.getTime())) return ts;
  return d.toLocaleString(I18n.getLanguage(), {
    year: 'numeric', month: '2-digit', day: '2-digit',
    hour: '2-digit', minute: '2-digit', second: '2-digit',
  });
}

function renderPagination() {
  const pag = byId('audit-pagination');
  if (!pag) return;
  const pages = Math.max(1, Math.ceil(totalCount / PAGE_SIZE));
  const current = Math.floor(offset / PAGE_SIZE) + 1;
  pag.innerHTML = `
    <tf-button variant="ghost" size="sm" id="audit-prev" ${offset === 0 ? 'disabled' : ''}>
      ${escapeHtml(I18n.t('audit.prev'))}
    </tf-button>
    <span style="color: var(--text-3); font-size: 12px;">
      ${escapeHtml(I18n.t('audit.page_of', { page: current, pages }))}
    </span>
    <tf-button variant="ghost" size="sm" id="audit-next" ${offset + PAGE_SIZE >= totalCount ? 'disabled' : ''}>
      ${escapeHtml(I18n.t('audit.next'))}
    </tf-button>
  `;
  byId('audit-prev')?.addEventListener('click', () => {
    offset = Math.max(0, offset - PAGE_SIZE);
    loadEntries();
  });
  byId('audit-next')?.addEventListener('click', () => {
    if (offset + PAGE_SIZE < totalCount) {
      offset += PAGE_SIZE;
      loadEntries();
    }
  });
}

function updateSubtitle() {
  const sub = byId('audit-sub');
  if (sub) sub.textContent = I18n.t('audit.subtitle', { count: totalCount });
}

function openEntryDetail(entry) {
  // Written by events/audit_outbox.rs for flow-run rows only; an entry from
  // another writer has none and the row says so rather than inventing a link.
  const correlationId = entry.correlationId ?? null;
  const details = detailsOf(entry);
  const change = changeOf(details);
  const rows = [
    [I18n.t('audit.timestamp'), formatTimestamp(entry.timestamp)],
    [I18n.t('audit.event'), whatHappened(entry)],
    [I18n.t('audit.reason_label'), reasonOf(details)],
    [I18n.t('audit.change_from'), change?.from],
    [I18n.t('audit.change_to'), change?.to],
    [I18n.t('audit.repeats'), details.first_at && I18n.t('audit.repeats_between', {
      count: details.count, from: formatTimestamp(details.first_at), to: formatTimestamp(details.last_at),
    })],
    [I18n.t('audit.actor'), whoDidIt(entry)],
    [I18n.t('audit.with_key'), details.by],
    [I18n.t('audit.ip'), entry.ipAddress],
    [I18n.t('audit.addon'), entry.addonId],
    [I18n.t('audit.action'), entry.action],
    [I18n.t('audit.resource'), entry.resource],
    [I18n.t('audit.user'), entry.userId],
    [I18n.t('audit.node'), entry.nodeId],
    [I18n.t('audit.correlation'), correlationId],
  ].filter(([, value]) => value != null && value !== '');
  const html = `
    <div style="display: grid; grid-template-columns: 140px 1fr; gap: 8px 16px; font-size: 13px;">
      ${rows.map(([k, v]) => `
        <div style="color: var(--text-3);">${escapeHtml(String(k))}</div>
        <div style="font-family: 'SF Mono', monospace; word-break: break-all;">${escapeHtml(String(v))}</div>
      `).join('')}
    </div>
    ${correlationId ? `<div style="margin-top: 12px;" id="audit-detail-actions">
      <tf-button variant="secondary" size="sm" icon="clock-glance" id="audit-open-events">
        ${escapeHtml(I18n.t('audit.open_events'))}
      </tf-button>
    </div>` : ''}
    ${entry.details ? `<div style="margin-top: 14px;">
      <div style="color: var(--text-3); font-size: 12px; margin-bottom: 6px;">${escapeHtml(I18n.t('audit.details'))}</div>
      <pre style="background: var(--bg-2); padding: 10px; border-radius: 6px; overflow: auto; max-height: 320px; font-size: 12px; white-space: pre-wrap; word-break: break-all;">${escapeHtml(tryPrettyJson(entry.details))}</pre>
    </div>` : ''}
  `;
  // TfWindow.open takes `body` and accepts a Node; building the node here is
  // what lets the deep link be a real tf-button. The value column escapes every
  // string, so an interactive control can never come out of a stored value.
  const bodyEl = document.createElement('div');
  bodyEl.innerHTML = html;
  bodyEl.querySelector('#audit-open-events')?.addEventListener('click', () => {
    Router.navigate('events', { correlation: correlationId });
  });

  TfWindow.open({
    title: I18n.t('audit.detail_title', { id: entry.id }),
    body: bodyEl,
    width: 640,
  });
}

function tryPrettyJson(s) {
  try {
    const parsed = JSON.parse(s);
    return JSON.stringify(parsed, null, 2);
  } catch {
    return String(s);
  }
}

async function onExport() {
  try {
    const resp = await ApiBinary.one('auditLogExportRequest', buildFilterPayload());
    const csv = resp.csv || '';
    const blob = new Blob([csv], { type: 'text/csv;charset=utf-8;' });
    const url = URL.createObjectURL(blob);
    const a = document.createElement('a');
    const stamp = new Date().toISOString().slice(0, 10).replace(/-/g, '');
    a.href = url;
    a.download = `audit-${stamp}.csv`;
    document.body.appendChild(a);
    a.click();
    document.body.removeChild(a);
    URL.revokeObjectURL(url);
    toast(I18n.t('audit.export_done', { rows: resp.rowCount ?? 0 }), 'success');
  } catch (err) {
    toast(`${I18n.t('common.error')}: ${err.message}`, 'error');
  }
}

async function onCleanup() {
  const raw = window.prompt(I18n.t('audit.cleanup_prompt'), '90');
  if (raw == null) return;
  const days = parseInt(raw, 10);
  if (Number.isNaN(days) || days < 1) {
    toast(I18n.t('common.invalid_input') || 'invalid', 'error');
    return;
  }
  const ok = await TfWindow.confirm({
    title: I18n.t('audit.cleanup_confirm_title'),
    message: I18n.t('audit.cleanup_confirm_msg', { days }),
    confirmLabel: I18n.t('audit.cleanup'),
    cancelLabel: I18n.t('common.cancel'),
    danger: true,
  });
  if (!ok) return;
  try {
    const resp = await ApiBinary.one('auditLogCleanupRequest', { keepDays: days });
    toast(I18n.t('audit.cleanup_done', { count: resp.deletedCount ?? 0 }), 'success');
    offset = 0;
    await loadEntries();
  } catch (err) {
    toast(`${I18n.t('common.error')}: ${err.message}`, 'error');
  }
}

export default AuditScreen;
