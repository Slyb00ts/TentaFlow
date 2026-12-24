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
import { promptDialog } from '/js/lib/confirm-dialog.js';
import { downloadText } from '/js/lib/download.js';
import { createRefresher } from '/js/lib/refresh.js';
import { mountFiles } from '/js/modules/audit/files.js';
import { mountRecording } from '/js/modules/audit/recording.js';
import { mountRequests } from '/js/modules/audit/requests.js';
import { entryRowHtml, showEntry } from '/js/modules/audit/entry.js';
import '/js/components/tf-button.js';
import '/js/components/tf-tabs.js';

// Stale modulu
const PAGE_SIZE = 100;
const REFRESH_MS = 10_000;

// Stan
let entries = [];
let totalCount = 0;
let offset = 0;
const NO_FILTERS = { kind: 'main', severity: '', person: '', search: '', fromDate: '', toDate: '' };
let filters = { ...NO_FILTERS };
let refresher = null;
let unsubscribePush = null;
let shown = 'events'; // the tab in view: events, files or api
let opened = {}; // the tabs besides the first, once they were opened: { files, api }

function sprite(id) {
  return `<svg class="icon"><use href="#i-${id}"/></svg>`;
}

const AuditScreen = {
  get title() { return I18n.t('audit.title'); },

  /** `#/audit?person=anna&kind=refusals` opens the log narrowed to them. */
  render(params = {}) {
    filters = { ...NO_FILTERS, person: params.person ?? '', kind: params.kind ?? NO_FILTERS.kind };
    return `
      <div class="audit-screen">
      <div class="page-header">
        <div>
          <h1>${sprite('audit')} ${escapeHtml(I18n.t('audit.title'))}</h1>
          <div class="sub" id="audit-sub" data-on-tab="events">${escapeHtml(I18n.t('common.loading'))}</div>
          <div class="sub" id="audit-api-sub" data-on-tab="api" hidden></div>
        </div>
        <div class="actions" data-on-tab="events">
          <tf-button variant="ghost" icon="download" id="audit-export">
            ${escapeHtml(I18n.t('audit.export_csv'))}
          </tf-button>
          <tf-button data-write variant="ghost" icon="trash" id="audit-cleanup">
            ${escapeHtml(I18n.t('audit.cleanup'))}
          </tf-button>
        </div>
        <div class="actions" data-on-tab="api" hidden>
          <tf-button variant="ghost" icon="download" id="audit-api-export">${escapeHtml(I18n.t('audit.export_csv'))}</tf-button>
          <tf-button data-write variant="ghost" icon="settings" id="audit-api-keeping">${escapeHtml(I18n.t('audit.requests.keeping'))}</tf-button>
        </div>
      </div>

      <div id="audit-recording"></div>
      <tf-tabs variant="underline" value="events" id="audit-tabs">
        <tf-tab id="events" icon="audit">${escapeHtml(I18n.t('audit.tab_events'))}</tf-tab>
        <tf-tab id="files" icon="file">${escapeHtml(I18n.t('audit.tab_files'))}</tf-tab>
        <tf-tab id="api" icon="key">${escapeHtml(I18n.t('audit.tab_requests'))}</tf-tab>
      </tf-tabs>
      <div id="audit-files" data-on-tab="files" hidden></div>
      <div id="audit-api" data-on-tab="api" hidden></div>
      <div data-on-tab="events">
      <div class="card" style="padding: 14px; margin-bottom: 14px;">
        <div class="audit-filters">
          <tf-searchbox id="audit-f-search" placeholder="${escapeAttr(I18n.t('audit.filter_search'))}" debounce="300"></tf-searchbox>
          <tf-select id="audit-f-kind" value="${escapeAttr(filters.kind)}">
            <option value="main">${escapeHtml(I18n.t('audit.kind_main'))}</option>
            <option value="logins">${escapeHtml(I18n.t('audit.kind_logins'))}</option>
            <option value="refusals">${escapeHtml(I18n.t('audit.kind_refusals'))}</option>
            <option value="changes">${escapeHtml(I18n.t('audit.kind_changes'))}</option>
            <option value="">${escapeHtml(I18n.t('audit.kind_all'))}</option>
          </tf-select>
          <tf-input id="audit-f-person" value="${escapeAttr(filters.person)}" placeholder="${escapeAttr(I18n.t('audit.filter_person'))}"></tf-input>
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
        <div class="audit-row audit-head">
          <span>${escapeHtml(I18n.t('audit.timestamp'))}</span>
          <span>${escapeHtml(I18n.t('audit.severity'))}</span>
          <span>${escapeHtml(I18n.t('audit.event'))}</span>
          <span>${escapeHtml(I18n.t('audit.actor'))}</span>
          <span>${escapeHtml(I18n.t('audit.ip'))}</span>
        </div>
        <div id="audit-body"></div>
      </div>

      <div id="audit-pagination" style="display: flex; justify-content: center; align-items: center; gap: 12px; margin-top: 14px;"></div>
      </div>
      </div>
    `;
  },

  async mount() {
    attachFilterHandlers();
    byId('audit-export')?.addEventListener('click', onExport);
    byId('audit-cleanup')?.addEventListener('click', onCleanup);
    byId('audit-tabs')?.addEventListener('change', (e) => showTab(e.detail?.value));
    byId('audit-api-export')?.addEventListener('click', () => opened.api.exportCsv());
    const recording = mountRecording(byId('audit-recording'));
    byId('audit-api-keeping')?.addEventListener('click', () => opened.api.keeping());

    renderBody();
    renderPagination();
    await loadEntries();

    refresher = createRefresher({
      run: () => Promise.all([recording.refresh(), refreshShown()]),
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
    opened = {};
    shown = 'events';
  },
};

const refreshShown = () => (shown === 'events' ? loadEntries() : opened[shown].refresh());

function showTab(tab) {
  shown = tab;
  // A tab seen before still shows what it had then.
  if (tab === 'events' || opened[tab]) void refreshShown();
  for (const el of document.querySelectorAll('.audit-screen [data-on-tab]')) el.hidden = el.dataset.onTab !== tab;
  if (tab === 'files') opened.files ??= mountFiles(byId('audit-files'));
  if (tab === 'api') opened.api ??= mountRequests(byId('audit-api'), { says: (text) => { byId('audit-api-sub').textContent = text; } });
}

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
      if (el) el.setAttribute('value', id === 'audit-f-kind' ? NO_FILTERS.kind : '');
    }
    apply();
  });
}

function filtersAreEmpty() {
  return Object.keys(filters).every((name) => filters[name] === NO_FILTERS[name]);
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

function renderBody() {
  const host = byId('audit-body');
  if (!host) return;
  if (entries.length === 0) {
    host.innerHTML = `<div class="empty-state" style="padding: 36px;">
      <div class="empty-state-text">${escapeHtml(I18n.t('audit.no_entries'))}</div>
    </div>`;
    return;
  }
  host.innerHTML = entries.map(entryRowHtml).join('');

  host.querySelectorAll('.audit-row').forEach((el) => {
    el.addEventListener('click', () => {
      const idx = Number(el.dataset.idx);
      if (!Number.isNaN(idx) && entries[idx]) showEntry(entries[idx]);
    });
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

async function onExport() {
  try {
    const resp = await ApiBinary.one('auditLogExportRequest', buildFilterPayload());
    downloadText(`audit-${new Date().toISOString().slice(0, 10)}.csv`, resp.csv || '', 'text/csv');
    toast(I18n.t('audit.export_done', { rows: resp.rowCount ?? 0 }), 'success');
  } catch (err) {
    toast(`${I18n.t('common.error')}: ${err.message}`, 'error');
  }
}

async function onCleanup() {
  const raw = await promptDialog({
    title: I18n.t('audit.cleanup_confirm_title'),
    label: I18n.t('audit.cleanup_prompt'),
    type: 'number',
    initial: '90',
    confirmLabel: I18n.t('common.next'),
  });
  if (raw == null) return;
  const days = parseInt(raw, 10);
  if (Number.isNaN(days) || days < 1) {
    toast(I18n.t('common.invalid_input'), 'error');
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
