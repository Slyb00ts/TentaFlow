// ===== File: modules/documents.js - the "Dokumenty" screen: purposes, templates, brand kit, generated files =====
//
// What files the agents, flows and apps produce look like. A purpose (report,
// minutes, offer...) lists the formats it may produce; DOCX and PPTX take an
// uploaded template, XLSX and PDF take their whole look from the brand kit.
// The purpose detail is a page of this screen (deep-linked in the hash), not a
// modal, so a link to "the PPTX template of the offer" survives a reload.
// Every request goes over the binary protocol (DocumentsBody).

import { ApiBinary } from '/js/protocol/api-binary-shim.js';
import { Router } from '/js/router.js';
import { byId, escapeHtml, escapeAttr, toast } from '/js/utils.js';
import { I18n } from '/js/i18n.js';
import { groupName } from '/js/lib/ready-roles.js';
import { confirmDialog, showModalWindow } from '/js/lib/confirm-dialog.js';
import { downloadGenerated, openGeneratedPdf, formatTag, formatSize } from '/js/lib/generated-documents.js';
import '/js/components/tf-tabs.js';
import '/js/components/tf-table.js';
import '/js/components/tf-searchbox.js';
import '/js/components/tf-select.js';
import '/js/components/tf-button.js';
import '/js/components/tf-toggle.js';
import '/js/components/tf-input.js';
import '/js/components/tf-textarea.js';
import '/js/components/tf-checkbox.js';
import '/js/components/tf-segmented.js';
import '/js/components/tf-chip.js';
import '/js/components/tf-file-input.js';
import '/js/components/tf-window.js';
import '/js/components/tf-empty-state.js';
import '/js/components/tf-alert.js';
import '/js/components/tf-color-input.js';
import '/js/components/tf-multiselect.js';
import '/js/components/tf-progress-bar.js';
import '/js/components/tf-spinner.js';

const T = (key, params) => I18n.t(`documents.${key}`, params);

const TABS = ['templates', 'brand', 'generated'];
const FORMATS = ['docx', 'pptx', 'xlsx', 'pdf'];
const TEMPLATE_FORMATS = new Set(['docx', 'pptx']);
const TEMPLATE_ACCEPT = { docx: '.dotx,.docx', pptx: '.potx,.pptx' };
const FORMAT_TONE = { docx: 'info', pdf: 'critical', pptx: 'warning', xlsx: 'success' };
const FORMAT_ICON = { docx: 'file-text', pptx: 'desktop', xlsx: 'table', pdf: 'file' };
const ROLES = ['title', 'section', 'content', 'two_columns', 'chart', 'table', 'closing'];
const BOX_KINDS = new Set(['title', 'body', 'subtitle', 'picture', 'chart', 'table', 'other']);
// Check keys the screen has a name for; any other key the backend adds later
// is shown under a generic label with its detail rather than dropped.
const KNOWN_CHECKS = new Set([
  'package', 'title_style', 'heading_styles', 'body_styles', 'table_style', 'header_footer',
  'cover_placeholders', 'theme', 'toc', 'caption_style', 'quote_style',
  'slide_size', 'layouts', 'theme_fonts', 'existing_slides',
]);
const BUNDLED_FONTS = ['Source Sans 3', 'DejaVu Sans'];
const LOCALES = ['pl', 'en', 'de', 'es', 'fr'];
const CURRENCIES = ['PLN', 'EUR', 'USD', 'GBP', 'CHF'];
const KIT_COLORS = ['primary', 'accent', 'text', 'table_fill', 'negative'];
const LOGO_SLOTS = ['logo_light', 'logo_dark'];
const MAX_SERIES = 12;
// The backend's own bounds (BrandKit::validate); the stepper keeps to them.
const MARGIN_MIN = 5;
const MARGIN_MAX = 60;
// A 1 MiB chunk plus its CBOR envelope exceeds the 1 MiB binary frame limit.
const CHUNK = 512 * 1024;
const MAX_FILE_BYTES = 40 * 1024 * 1024;
const PAGE_SIZE = 50;
const PREVIEW_DEBOUNCE_MS = 600;
const RENDER_TIMEOUT_MS = 180000;

const state = {
  disposed: false,
  tab: 'templates',
  purposes: [],
  groups: [],
  isAdmin: false,
  query: '',
  formatFilter: 'all',
  // Brand kit in wire (snake_case) form: `kit` is what the server holds,
  // `draft` what the admin edits. `draftBase` is the saved kit the draft
  // started from, so a remount keeps unsaved edits unless the kit changed.
  kit: null,
  draft: null,
  draftBase: '',
  issues: [],
  brandPreview: { seq: 0, key: '', url: null, error: '', timer: null },
  // Purpose detail page; null on the tabbed list.
  detail: null,
  generated: { all: null, page: 1, rows: [], total: 0 },
};

// --- small helpers -------------------------------------------------------------

async function call(kind, payload, options) {
  try {
    return await ApiBinary.action(kind, payload, options);
  } catch (err) {
    toast(T('error', { message: err.message }), 'error');
    throw err;
  }
}

function lang() {
  return I18n.getLanguage();
}

/// SQLite writes `YYYY-MM-DD HH:MM:SS` in UTC; anything else is ISO already.
function parseTs(value) {
  if (!value) return null;
  const text = String(value);
  const iso = /^\d{4}-\d{2}-\d{2} \d{2}:\d{2}(:\d{2})?$/.test(text) ? `${text.replace(' ', 'T')}Z` : text;
  const ms = Date.parse(iso);
  return Number.isFinite(ms) ? ms : null;
}

function fmtWhen(value) {
  const ms = parseTs(value);
  if (ms == null) return '-';
  return new Intl.DateTimeFormat(lang(), { dateStyle: 'medium', timeStyle: 'short' }).format(ms);
}

function icon(id, cls = '') {
  return `<svg class="icon${cls ? ` ${cls}` : ''}"><use href="#i-${id}"/></svg>`;
}

function formatName(format) {
  return T(`format_${format}`);
}

function roleLabel(role) {
  return ROLES.includes(role) ? T(`role_${role}`) : role;
}

function clone(value) {
  return JSON.parse(JSON.stringify(value));
}

function findPurpose(id) {
  return state.purposes.find((p) => String(p.id) === String(id)) || null;
}

/// The template a purpose uses for `format` (the list carries the newest
/// version of each format only).
function activeTemplate(purpose, format) {
  return (purpose?.templates || []).find((t) => t.format === format) || null;
}

function groupNames(ids) {
  if (!ids || ids.length === 0) return T('everyone');
  return ids.map((id) => groupName(state.groups.find((g) => g.id === id) ?? { id, name: id })).join(', ');
}

/// Uploads a file in chunks under one upload id; the caller commits it.
async function uploadStaged(file, onProgress) {
  if (file.size > MAX_FILE_BYTES) {
    toast(T('file_too_large', { name: file.name, mb: MAX_FILE_BYTES / 1024 / 1024 }), 'error');
    return null;
  }
  const uploadId = crypto.randomUUID();
  const totalChunks = Math.max(1, Math.ceil(file.size / CHUNK));
  try {
    for (let seq = 0; seq < totalChunks; seq += 1) {
      const bytes = new Uint8Array(await file.slice(seq * CHUNK, (seq + 1) * CHUNK).arrayBuffer());
      await ApiBinary.action('documentsUploadChunkRequest', { uploadId, seq, totalChunks, bytes });
      onProgress((seq + 1) / totalChunks);
    }
  } catch (err) {
    toast(T('upload_failed', { name: file.name, message: err.message }), 'error');
    return null;
  }
  return uploadId;
}

/// Puts an upload progress bar into `slot`; answers the progress callback and
/// a function that removes the bar.
function progressInto(slot, name) {
  if (!slot) return { update: () => {}, done: () => {} };
  slot.innerHTML = `<tf-progress-bar size="sm" value="0" label="${escapeAttr(T('uploading', { name }))}"></tf-progress-bar>`;
  const bar = slot.firstElementChild;
  return {
    update: (fraction) => bar.setAttribute('value', String(Math.round(fraction * 100))),
    done: () => { if (slot.isConnected) slot.innerHTML = ''; },
  };
}

// --- brand kit in wire form ------------------------------------------------------

function fontToWire(f) {
  return { family: f.family, bold: !!f.bold, italic: !!f.italic, sha256: f.sha256, file_name: f.fileName ?? f.file_name };
}

function logoToWire(l) {
  if (!l) return null;
  return { sha256: l.sha256, file_name: l.fileName ?? l.file_name, kind: l.kind };
}

function kitToWire(k) {
  const c = k.colors || {};
  return {
    company_name: k.companyName || '',
    colors: {
      primary: c.primary || '',
      accent: c.accent || '',
      text: c.text || '',
      table_fill: c.tableFill || '',
      negative: c.negative || '',
      series: [...(c.series || [])],
    },
    heading_font: k.headingFont || '',
    body_font: k.bodyFont || '',
    fonts: (k.fonts || []).map(fontToWire),
    fonts_license_confirmed: !!k.fontsLicenseConfirmed,
    logo_light: logoToWire(k.logoLight),
    logo_dark: logoToWire(k.logoDark),
    footer_text: k.footerText || '',
    confidential_text: k.confidentialText || '',
    locale: k.locale || 'pl',
    date_style: k.dateStyle === 'long' ? 'long' : 'numeric',
    currency: k.currency || 'PLN',
    page_size: k.pageSize === 'letter' ? 'letter' : 'a4',
    margin_mm: Number(k.marginMm) || 0,
  };
}

function kitDirty() {
  return !!state.draft && !!state.kit && JSON.stringify(state.draft) !== JSON.stringify(state.kit);
}

function issuesFor(field) {
  return state.issues.filter((i) => i.field === field || i.field.startsWith(`${field}[`) || i.field.startsWith(`${field}.`));
}

function issueHtml(field) {
  const list = issuesFor(field);
  if (!list.length) return '';
  return `<div class="doc-field-error">${list.map((i) => escapeHtml(i.message)).join('<br>')}</div>`;
}

function issueLabel(field) {
  const color = /^colors\.(\w+)/.exec(field);
  if (color) return color[1] === 'series' ? T('series') : T(`color_${color[1]}`);
  const known = {
    company_name: 'company_name', footer_text: 'footer_text', confidential_text: 'confidential_text',
    locale: 'locale', currency: 'currency', margin_mm: 'margin', fonts: 'fonts_title',
    fonts_license_confirmed: 'license_field', logo_light: 'logo_light', logo_dark: 'logo_dark',
  };
  return known[field] ? T(known[field]) : field;
}

// --- loading -----------------------------------------------------------------------

async function loadPurposes() {
  const body = await call('documentsPurposesListRequest', {});
  state.purposes = body.purposes || [];
  state.groups = body.groups || [];
  state.isAdmin = !!body.isAdmin;
}

async function loadKit() {
  const body = await call('documentsBrandKitGetRequest', {});
  state.kit = kitToWire(body.kit || {});
  const base = JSON.stringify(state.kit);
  if (!state.draft || state.draftBase !== base) {
    state.draft = clone(state.kit);
    state.draftBase = base;
    state.issues = [];
  }
}

async function loadGenerated() {
  const g = state.generated;
  if (g.all == null) g.all = state.isAdmin;
  const body = await call('documentsGeneratedListRequest', {
    all: g.all, offset: (g.page - 1) * PAGE_SIZE, limit: PAGE_SIZE,
  });
  g.rows = body.documents || [];
  g.total = Number(body.total) || 0;
}

async function loadTemplates() {
  const d = state.detail;
  if (!d) return;
  const purposeId = d.purposeId;
  const body = await call('documentsTemplatesListRequest', { purposeId });
  if (state.detail?.purposeId !== purposeId) return;
  state.detail.templates = body.templates || [];
}

// --- screen -----------------------------------------------------------------------

function tabParams() {
  return state.tab === 'templates' ? null : { tab: state.tab };
}

const DocumentsScreen = {
  get title() { return T('title'); },
  render() {
    return `<div id="doc-root"><div class="doc-busy doc-busy--page"><tf-spinner size="md"></tf-spinner></div></div>`;
  },
  async mount(params = {}) {
    state.disposed = false;
    state.tab = TABS.includes(params.tab) ? params.tab : 'templates';
    dropDetail();
    await Promise.all([loadPurposes().catch(() => {}), loadKit().catch(() => {})]);
    if (state.disposed) return;
    await loadGenerated().catch(() => {});
    if (state.disposed) return;
    if (params.purpose) openPurpose(params.purpose, params.format, false);
    else drawList();
  },
  // Unsaved brand kit edits exist nowhere else; moving inside this screen
  // keeps them, leaving it asks first.
  async canUnmount(nextId) {
    if (nextId === 'documents' || !kitDirty()) return true;
    const ok = await confirmDialog({
      title: T('discard_title'),
      lead: T('discard_lead'),
      confirmLabel: T('discard'),
      variant: 'danger',
    });
    if (ok) {
      state.draft = clone(state.kit);
      state.issues = [];
    }
    return ok;
  },
  unmount() {
    state.disposed = true;
    clearTimeout(state.brandPreview.timer);
  },
};

// --- tabbed list --------------------------------------------------------------------

/// Leaves the purpose page; its preview image URL dies with it.
function dropDetail() {
  if (state.detail?.previewUrl) URL.revokeObjectURL(state.detail.previewUrl);
  state.detail = null;
}

function drawList() {
  const root = byId('doc-root');
  if (!root) return;
  dropDetail();
  root.innerHTML = `
    <div class="page-header">
      <div>
        <h1>${icon('file-text')}${escapeHtml(T('title'))}</h1>
        <div class="sub">${escapeHtml(T('subtitle'))}</div>
      </div>
      <div class="actions" id="doc-actions"></div>
    </div>
    <tf-tabs variant="underline" value="${state.tab}" id="doc-tabs" class="doc-tabs">
      <tf-tab id="templates" icon="layers" count="${state.purposes.length}">${escapeHtml(T('tab_templates'))}</tf-tab>
      <tf-tab id="brand" icon="palette" ${kitDirty() ? 'dirty' : ''}>${escapeHtml(T('tab_brand'))}</tf-tab>
      <tf-tab id="generated" icon="history" count="${state.generated.total}">${escapeHtml(T('tab_generated'))}</tf-tab>
    </tf-tabs>
    <div id="doc-body"></div>`;
  byId('doc-tabs').addEventListener('change', (e) => switchTab(e.detail.value));
  drawTab();
}

function switchTab(tab) {
  if (!TABS.includes(tab)) return;
  state.tab = tab;
  const tabs = byId('doc-tabs');
  if (tabs && tabs.getAttribute('value') !== tab) tabs.setAttribute('value', tab);
  Router.replaceParams(tabParams());
  drawTab();
}

function drawTab() {
  const actions = byId('doc-actions');
  if (actions) actions.innerHTML = '';
  if (state.tab === 'brand') drawBrand();
  else if (state.tab === 'generated') drawGenerated();
  else drawTemplates();
}

/// A tf-tab rebuilds its button on every write of an observed attribute, even
/// an identical one, and this runs on every keystroke of the brand kit form.
function setTabAttr(tab, name, value) {
  if (!tab) return;
  if (value === null) {
    if (tab.hasAttribute(name)) tab.removeAttribute(name);
  } else if (tab.getAttribute(name) !== value) {
    tab.setAttribute(name, value);
  }
}

function updateTabCounts() {
  const tabs = byId('doc-tabs');
  if (!tabs) return;
  setTabAttr(tabs.querySelector('tf-tab#templates'), 'count', String(state.purposes.length));
  setTabAttr(tabs.querySelector('tf-tab#generated'), 'count', String(state.generated.total));
  setTabAttr(tabs.querySelector('tf-tab#brand'), 'dirty', kitDirty() ? '' : null);
}

// --- Szablony tab ----------------------------------------------------------------------

function brandStripHtml() {
  const k = state.kit;
  if (!k) return '';
  const name = k.company_name || k.logo_light?.file_name || T('brand_no_name');
  const swatches = KIT_COLORS.map((c) => `<span class="doc-swatch" style="background:${escapeAttr(k.colors[c])}" title="${escapeAttr(`${T(`color_${c}`)} ${k.colors[c]}`)}"></span>`).join('');
  const fonts = k.heading_font === k.body_font ? k.heading_font : `${k.heading_font} · ${k.body_font}`;
  return `
    <div class="doc-brand-strip">
      <div class="doc-strip-logo" style="color:${escapeAttr(k.colors.primary)}">${escapeHtml(name)}</div>
      <div class="doc-strip-item">
        <div class="doc-strip-label">${escapeHtml(T('strip_colors'))}</div>
        <div class="doc-swatches">${swatches}</div>
      </div>
      <span class="doc-strip-sep"></span>
      <div class="doc-strip-item">
        <div class="doc-strip-label">${escapeHtml(T('strip_fonts'))}</div>
        <div class="doc-strip-value">${escapeHtml(fonts)}</div>
      </div>
      <span class="doc-strip-sep"></span>
      <div class="doc-strip-item doc-strip-item--grow">
        <div class="doc-strip-label">${escapeHtml(T('strip_footer'))}</div>
        <div class="doc-strip-value">${escapeHtml(k.footer_text || '-')}</div>
      </div>
      <tf-button variant="secondary" size="sm" icon="palette" id="doc-edit-brand">${escapeHtml(T('edit_brand'))}</tf-button>
    </div>`;
}

function drawTemplates() {
  const body = byId('doc-body');
  if (!body) return;
  body.innerHTML = `
    ${brandStripHtml()}
    <div class="tf-toolbar doc-toolbar">
      <tf-searchbox id="doc-search" placeholder="${escapeAttr(T('search'))}" value="${escapeAttr(state.query)}"></tf-searchbox>
      <tf-select id="doc-f-format" value="${state.formatFilter}" aria-label="${escapeAttr(T('filter_format'))}">
        <option value="all">${escapeHtml(T('formats_all'))}</option>
        ${FORMATS.map((f) => `<option value="${f}">${escapeHtml(formatName(f))}</option>`).join('')}
      </tf-select>
      <span class="tf-toolbar-spacer"></span>
      <tf-button variant="primary" icon="plus" id="doc-new">${escapeHtml(T('new_purpose'))}</tf-button>
    </div>
    <div class="doc-purposes" id="doc-purposes"></div>
    <tf-alert tone="info" class="doc-note" message="${escapeAttr(T('sync_note'))}"></tf-alert>`;
  byId('doc-edit-brand')?.addEventListener('click', () => switchTab('brand'));
  byId('doc-search').addEventListener('search', (e) => {
    state.query = e.detail.value || '';
    drawPurposes();
  });
  byId('doc-f-format').addEventListener('change', (e) => {
    state.formatFilter = e.detail.value;
    drawPurposes();
  });
  byId('doc-new').addEventListener('click', () => openPurposeEditor(null));
  const grid = byId('doc-purposes');
  const open = (target) => {
    const card = target.closest('[data-purpose]');
    if (!card) return;
    if (card.dataset.purpose === '') openPurposeEditor(null);
    else openPurpose(card.dataset.purpose);
  };
  grid.addEventListener('click', (e) => open(e.target));
  grid.addEventListener('keydown', (e) => {
    if (e.key !== 'Enter' && e.key !== ' ') return;
    e.preventDefault();
    open(e.target);
  });
  drawPurposes();
}

function filteredPurposes() {
  const q = state.query.trim().toLowerCase();
  return state.purposes.filter((p) => {
    if (state.formatFilter !== 'all' && !p.formats.includes(state.formatFilter)) return false;
    if (!q) return true;
    return [p.name, p.description, p.skillName].some((v) => (v || '').toLowerCase().includes(q));
  });
}

/// One format of a purpose card: a template in use, the brand kit look, a
/// template format still without a file, or a format the purpose does not make.
function formatChipHtml(purpose, format) {
  const label = format.toUpperCase();
  if (!purpose.formats.includes(format)) {
    return `<tf-chip variant="tag" size="sm" tone="muted" class="doc-fmt doc-fmt--off" title="${escapeAttr(T('fmt_not_allowed'))}" label="${label}"></tf-chip>`;
  }
  const tpl = activeTemplate(purpose, format);
  if (tpl) {
    return `<tf-chip variant="tag" size="sm" tone="${FORMAT_TONE[format]}" icon="check" class="doc-fmt" title="${escapeAttr(T('fmt_template', { version: tpl.version }))}" label="${label}"></tf-chip>`;
  }
  if (!TEMPLATE_FORMATS.has(format)) {
    return `<tf-chip variant="tag" size="sm" tone="${FORMAT_TONE[format]}" icon="palette" class="doc-fmt" title="${escapeAttr(T('from_brand'))}" label="${label}"></tf-chip>`;
  }
  return `<tf-chip variant="tag" size="sm" tone="neutral" class="doc-fmt" title="${escapeAttr(T('fmt_no_template'))}" label="${label}"></tf-chip>`;
}

function purposeIcon(purpose) {
  const main = FORMATS.find((f) => activeTemplate(purpose, f)) || purpose.formats[0] || 'docx';
  return FORMAT_ICON[main] || 'file-text';
}

function purposeCardHtml(p) {
  const order = [...FORMATS].sort((a, b) => Number(!p.formats.includes(a)) - Number(!p.formats.includes(b)));
  const count = Number(p.documentCount) || 0;
  const meta = [
    p.skillName ? `<span>${icon('sparkle')}${escapeHtml(T('skill_meta', { name: p.skillName }))}</span>` : '',
    `<span>${icon('users')}${escapeHtml(groupNames(p.groupIds))}</span>`,
    `<span>${icon('history')}${escapeHtml(T('doc_count', { count }))}</span>`,
  ].join('');
  return `
    <div class="card doc-purpose${p.enabled ? '' : ' doc-purpose--off'}" data-purpose="${escapeAttr(p.id)}" role="button" tabindex="0">
      <div class="doc-purpose-top">
        <span class="doc-purpose-ico">${icon(purposeIcon(p))}</span>
        <div class="doc-purpose-text">
          <h3>${escapeHtml(p.name)}${p.enabled ? '' : ` <tf-chip variant="tag" size="sm" tone="muted" label="${escapeAttr(T('disabled'))}"></tf-chip>`}</h3>
          <div class="doc-purpose-desc">${escapeHtml(p.description || '')}</div>
        </div>
      </div>
      <div class="doc-formats">${order.map((f) => formatChipHtml(p, f)).join('')}</div>
      <div class="doc-purpose-meta">${meta}</div>
    </div>`;
}

function drawPurposes() {
  const grid = byId('doc-purposes');
  if (!grid) return;
  const list = filteredPurposes();
  const filtering = state.query.trim() !== '' || state.formatFilter !== 'all';
  const cards = list.map(purposeCardHtml).join('');
  const empty = filtering && list.length === 0
    ? `<div class="doc-empty-filter">${escapeHtml(T('no_match'))}</div>`
    : '';
  const add = `
    <div class="doc-purpose doc-purpose--add" data-purpose="" role="button" tabindex="0">
      ${icon('plus')}
      <div class="doc-purpose-add-title">${escapeHtml(T('new_purpose'))}</div>
      <div class="doc-purpose-add-sub">${escapeHtml(T('new_purpose_hint'))}</div>
    </div>`;
  grid.innerHTML = cards + empty + add;
}

// --- purpose detail ---------------------------------------------------------------

function formatsOf(purpose) {
  return FORMATS.filter((f) => purpose.formats.includes(f));
}

async function openPurpose(id, format = null, push = true) {
  const purpose = findPurpose(id);
  if (!purpose) {
    toast(T('purpose_missing'), 'error');
    Router.replaceParams(tabParams());
    drawList();
    return;
  }
  const formats = formatsOf(purpose);
  const fmt = formats.includes(format) ? format : formats[0];
  dropDetail();
  state.detail = {
    purposeId: purpose.id,
    format: fmt,
    templates: [],
    loading: true,
    report: null,
    reportFor: '',
    reportError: '',
    layoutDraft: {},
    previewUrl: null,
    previewError: '',
    sampling: false,
  };
  const params = { purpose: purpose.id, format: fmt };
  if (push) Router.pushParams(params);
  else Router.replaceParams(params);
  const d = state.detail;
  drawDetail();
  await loadTemplates().catch(() => {});
  if (state.disposed || state.detail !== d) return;
  d.loading = false;
  resetLayoutDraft();
  drawDetailMain();
  inspectActive();
  loadDetailPreview();
}

function backToList() {
  if (state.tab !== 'templates') state.tab = 'templates';
  Router.replaceParams(null);
  drawList();
}

function detailPurpose() {
  return state.detail ? findPurpose(state.detail.purposeId) : null;
}

/// Versions of the detail's current format, newest first.
function formatTemplates() {
  const d = state.detail;
  return (d?.templates || []).filter((t) => t.format === d.format);
}

function currentTemplate() {
  return formatTemplates()[0] || null;
}

function resetLayoutDraft() {
  const tpl = currentTemplate();
  state.detail.layoutDraft = tpl?.format === 'pptx' ? { ...(tpl.layoutMap || {}) } : {};
}

function formatTabHtml(purpose, format) {
  let tone = 'ok';
  let sub = T('tab_from_brand');
  if (TEMPLATE_FORMATS.has(format)) {
    const tpl = activeTemplate(purpose, format);
    if (!tpl) tone = 'muted';
    else if (!tpl.available) { tone = 'warn'; sub = T('tab_version_unavailable', { version: tpl.version }); }
    else sub = T('tab_version', { version: tpl.version });
  }
  return `<tf-tab id="${format}" dot tone="${tone}" sub="${escapeAttr(sub)}">${escapeHtml(formatName(format))}</tf-tab>`;
}

function drawDetail() {
  const root = byId('doc-root');
  const purpose = detailPurpose();
  if (!root || !purpose) return;
  const d = state.detail;
  const sub = [purpose.description, T('available_for', { groups: groupNames(purpose.groupIds) })].filter(Boolean).join(' · ');
  root.innerHTML = `
    <tf-button variant="ghost" size="sm" icon="arrow-left" id="doc-back" class="doc-back">${escapeHtml(T('back'))}</tf-button>
    <div class="page-header">
      <div>
        <h1>${icon(purposeIcon(purpose))}${escapeHtml(purpose.name)}${purpose.enabled ? '' : ` <tf-chip variant="tag" size="sm" tone="muted" label="${escapeAttr(T('disabled'))}"></tf-chip>`}</h1>
        <div class="sub">${escapeHtml(sub)}</div>
      </div>
      <div class="actions">
        <tf-button variant="secondary" icon="edit" id="doc-edit-purpose">${escapeHtml(T('edit_purpose'))}</tf-button>
      </div>
    </div>
    <tf-tabs variant="soft" value="${d.format}" id="doc-fmt-tabs" class="doc-fmt-tabs">
      ${formatsOf(purpose).map((f) => formatTabHtml(purpose, f)).join('')}
    </tf-tabs>
    <div class="doc-detail">
      <div class="doc-detail-main" id="doc-detail-main"></div>
      <aside class="doc-detail-side" id="doc-detail-side"></aside>
    </div>
    <tf-file-input class="doc-hidden-file" id="doc-tpl-file" accept="${TEMPLATE_ACCEPT[d.format] || ''}"></tf-file-input>`;
  byId('doc-back').addEventListener('click', backToList);
  // The main column is redrawn in place, so its clicks are delegated once here.
  byId('doc-detail-main').addEventListener('click', onDetailClick);
  byId('doc-edit-purpose').addEventListener('click', () => openPurposeEditor(detailPurpose()));
  byId('doc-fmt-tabs').addEventListener('change', (e) => {
    const format = e.detail.value;
    if (!state.detail || format === state.detail.format) return;
    state.detail.format = format;
    state.detail.report = null;
    state.detail.reportFor = '';
    state.detail.reportError = '';
    byId('doc-tpl-file')?.setAttribute('accept', TEMPLATE_ACCEPT[format] || '');
    Router.replaceParams({ purpose: state.detail.purposeId, format });
    resetLayoutDraft();
    drawDetailMain();
    drawDetailSide();
    inspectActive();
    loadDetailPreview();
  });
  byId('doc-tpl-file').addEventListener('change', (e) => {
    const file = e.detail?.files?.[0];
    e.target.clear?.();
    if (file) uploadTemplate(file);
  });
  drawDetailMain();
  drawDetailSide();
}

function refreshFormatTabs() {
  const tabs = byId('doc-fmt-tabs');
  const purpose = detailPurpose();
  if (!tabs || !purpose) return;
  for (const f of formatsOf(purpose)) {
    const tab = tabs.querySelector(`tf-tab#${f}`);
    if (!tab) continue;
    const probe = document.createElement('div');
    probe.innerHTML = formatTabHtml(purpose, f);
    const fresh = probe.firstElementChild;
    for (const attr of ['tone', 'sub']) setTabAttr(tab, attr, fresh.getAttribute(attr));
  }
}

function instructionsCardHtml(purpose) {
  return `
    <section class="card doc-card">
      <div class="doc-card-head">
        <h3>${icon('book')}${escapeHtml(T('instructions_title'))}</h3>
        <span class="doc-card-aside">${escapeHtml(T('instructions_aside'))}</span>
      </div>
      <div class="doc-instructions${purpose.instructions ? '' : ' doc-instructions--empty'}">${escapeHtml(purpose.instructions || T('no_instructions'))}</div>
      ${purpose.skillName ? `<div class="doc-skill">${icon('sparkle')}<span>${escapeHtml(T('skill_meta', { name: purpose.skillName }))}</span></div>` : ''}
    </section>`;
}

function fileRowHtml(tpl) {
  const parts = [
    T('version_n', { version: tpl.version }),
    formatSize(tpl.sizeBytes, lang()),
    T('uploaded_at', { when: fmtWhen(tpl.uploadedAt) }),
  ];
  return `
    <div class="doc-file">
      <span class="doc-file-icon doc-file-icon--${tpl.format}">${icon(FORMAT_ICON[tpl.format])}</span>
      <div class="doc-file-info">
        <div class="doc-file-name">${escapeHtml(tpl.fileName)}</div>
        <div class="doc-file-sub">${escapeHtml(parts.join(' · '))}</div>
      </div>
      <tf-button variant="secondary" size="sm" icon="upload" data-act="upload">${escapeHtml(T('upload_new_version'))}</tf-button>
    </div>`;
}

function versionsHtml(list) {
  if (list.length === 0) return '';
  const rows = list.map((t, i) => `
    <div class="doc-version">
      <span class="doc-version-num">v${escapeHtml(String(t.version))}</span>
      <div class="doc-version-info">
        <div class="doc-version-name">${escapeHtml(t.fileName)}</div>
        <div class="doc-version-sub">${escapeHtml(`${formatSize(t.sizeBytes, lang())} · ${fmtWhen(t.uploadedAt)}`)}</div>
      </div>
      ${i === 0 ? `<tf-chip variant="tag" size="sm" tone="success" label="${escapeAttr(T('in_use'))}"></tf-chip>` : ''}
      ${t.available ? '' : `<tf-chip variant="tag" size="sm" tone="warning" label="${escapeAttr(T('not_on_node'))}"></tf-chip>`}
      <tf-button variant="ghost" size="sm" icon="trash" data-del-template="${escapeAttr(t.id)}" title="${escapeAttr(T('delete_version'))}" aria-label="${escapeAttr(T('delete_version'))}"></tf-button>
    </div>`).join('');
  return `<div class="doc-subhead">${escapeHtml(T('versions_title'))}</div><div class="doc-versions">${rows}</div>`;
}

function checkLabel(key) {
  if (key.startsWith('role_') && ROLES.includes(key.slice(5))) return T('check_role', { role: roleLabel(key.slice(5)) });
  return KNOWN_CHECKS.has(key) ? T(`check_${key}`) : T('check_other', { key });
}

function checkHint(key) {
  if (key.startsWith('role_') && ROLES.includes(key.slice(5))) return T('check_role_hint');
  return KNOWN_CHECKS.has(key) ? T(`check_${key}_hint`) : '';
}

function reportCardHtml() {
  const d = state.detail;
  let inner;
  let aside = '';
  if (d.reportError) {
    inner = `<tf-alert tone="warning" message="${escapeAttr(d.reportError)}"></tf-alert>`;
  } else if (!d.report) {
    inner = `<div class="doc-busy"><tf-spinner size="sm"></tf-spinner>${escapeHtml(T('inspecting'))}</div>`;
  } else {
    const checks = d.report.checks || [];
    aside = T('checks_count', { ok: checks.filter((c) => c.ok).length, count: checks.length });
    inner = `<div class="doc-checks">${checks.map((c) => {
      const hint = checkHint(c.key);
      return `
        <div class="doc-check">
          ${icon(c.ok ? 'check' : 'alert', c.ok ? 'doc-check-ok' : 'doc-check-warn')}
          <div class="doc-check-what">
            <div>${escapeHtml(checkLabel(c.key))}</div>
            ${hint ? `<div class="doc-check-hint">${escapeHtml(hint)}</div>` : ''}
          </div>
          ${c.detail ? `<code class="doc-code" title="${escapeAttr(c.detail)}">${escapeHtml(c.detail)}</code>` : ''}
        </div>`;
    }).join('')}</div>`;
  }
  return `
    <section class="card doc-card">
      <div class="doc-card-head">
        <h3>${icon('check')}${escapeHtml(T('report_title'))}</h3>
        <span class="doc-card-aside">${escapeHtml(aside)}</span>
      </div>
      ${inner}
    </section>`;
}

function clampShare(v) {
  const n = Number(v);
  return Number.isFinite(n) ? Math.min(1, Math.max(0, n)) : 0;
}

function slideHtml(layout, ratio) {
  const boxes = (layout?.boxes || []).map((b) => {
    const kind = BOX_KINDS.has(b.kind) ? b.kind : 'other';
    const style = `left:${clampShare(b.x) * 100}%;top:${clampShare(b.y) * 100}%;width:${clampShare(b.w) * 100}%;height:${clampShare(b.h) * 100}%`;
    return `<span class="doc-box doc-box--${kind}" style="${style}">${escapeHtml(T(`box_${kind}`))}</span>`;
  }).join('');
  const empty = layout ? '' : `<span class="doc-slide-empty">${escapeHtml(T('no_layout'))}</span>`;
  return `<div class="doc-slide" style="aspect-ratio:${ratio}">${boxes}${empty}</div>`;
}

function resolvedPart(role) {
  const d = state.detail;
  return d.layoutDraft[role] || d.report?.autoMap?.[role] || '';
}

function roleCardHtml(role) {
  const report = state.detail.report;
  const ratio = Number(report.slideRatio) > 0 ? Number(report.slideRatio) : 16 / 9;
  const part = resolvedPart(role);
  const layout = (report.layouts || []).find((l) => l.part === part) || null;
  const auto = (report.layouts || []).find((l) => l.part === report.autoMap?.[role]);
  const first = auto ? T('layout_auto', { name: auto.name }) : T('layout_pick');
  const options = (report.layouts || [])
    .map((l) => `<option value="${escapeAttr(l.part)}">${escapeHtml(l.name || l.part)}</option>`).join('');
  return `
    <div class="doc-role">
      ${slideHtml(layout, ratio)}
      <div class="doc-role-foot">
        <tf-chip variant="tag" size="sm" tone="${layout ? 'warning' : 'muted'}" label="${escapeAttr(roleLabel(role))}"></tf-chip>
        <tf-select data-role="${role}" value="${escapeAttr(state.detail.layoutDraft[role] || '')}" aria-label="${escapeAttr(T('layout_for', { role: roleLabel(role) }))}">
          <option value="">${escapeHtml(first)}</option>
          ${options}
        </tf-select>
      </div>
      ${layout ? '' : `<div class="doc-role-warn">${icon('alert')}${escapeHtml(T('role_missing'))}</div>`}
    </div>`;
}

function normalizedMap(map) {
  return Object.fromEntries(Object.entries(map || {}).filter(([, v]) => v).sort(([a], [b]) => a.localeCompare(b)));
}

function layoutDirty() {
  const tpl = currentTemplate();
  if (!tpl) return false;
  return JSON.stringify(normalizedMap(state.detail.layoutDraft)) !== JSON.stringify(normalizedMap(tpl.layoutMap));
}

function layoutCardHtml() {
  const report = state.detail.report;
  if (!report) return '';
  const mapped = ROLES.filter((r) => resolvedPart(r)).length;
  return `
    <section class="card doc-card" id="doc-layout-card">
      <div class="doc-card-head">
        <h3>${icon('layers')}${escapeHtml(T('layouts_title'))}</h3>
        <span class="doc-card-aside">${escapeHtml(T('layouts_aside', { mapped, count: ROLES.length }))}</span>
      </div>
      <div class="doc-roles">${ROLES.map(roleCardHtml).join('')}</div>
      <div class="doc-card-foot">
        <span class="doc-hint">${escapeHtml(T('layouts_hint'))}</span>
        <span class="tf-toolbar-spacer"></span>
        <tf-button variant="primary" icon="check" id="doc-layout-save" ${layoutDirty() ? '' : 'disabled'}>${escapeHtml(T('save_layout'))}</tf-button>
      </div>
    </section>`;
}

function bindLayoutCard() {
  const card = byId('doc-layout-card');
  if (!card) return;
  card.addEventListener('change', (e) => {
    const role = e.target.closest('tf-select[data-role]')?.dataset.role;
    if (!role || !state.detail) return;
    state.detail.layoutDraft[role] = e.detail.value || '';
    redrawLayoutCard();
  });
  byId('doc-layout-save')?.addEventListener('click', saveLayout);
}

function redrawLayoutCard() {
  const card = byId('doc-layout-card');
  if (!card) return;
  card.outerHTML = layoutCardHtml();
  bindLayoutCard();
}

function drawDetailMain() {
  const host = byId('doc-detail-main');
  const purpose = detailPurpose();
  if (!host || !purpose) return;
  const d = state.detail;
  if (!TEMPLATE_FORMATS.has(d.format)) {
    host.innerHTML = `
      <section class="card doc-card">
        <div class="doc-card-head"><h3>${icon('palette')}${escapeHtml(T('brand_look_title'))}</h3></div>
        <p class="doc-text">${escapeHtml(T(`brand_only_${d.format}`))}</p>
        <tf-button variant="secondary" icon="palette" id="doc-to-brand">${escapeHtml(T('edit_brand'))}</tf-button>
      </section>
      ${instructionsCardHtml(purpose)}`;
    byId('doc-to-brand').addEventListener('click', () => {
      state.tab = 'brand';
      Router.replaceParams(tabParams());
      drawList();
    });
    return;
  }
  if (d.loading) {
    host.innerHTML = `<section class="card doc-card"><div class="doc-busy"><tf-spinner size="sm"></tf-spinner>${escapeHtml(T('loading'))}</div></section>`;
    return;
  }
  const versions = formatTemplates();
  const tpl = versions[0] || null;
  const fileBlock = tpl
    ? `${fileRowHtml(tpl)}
       ${tpl.available ? '' : `<tf-alert tone="warning" message="${escapeAttr(T('template_unavailable'))}"></tf-alert>`}`
    : `<tf-empty-state icon="${FORMAT_ICON[d.format]}" title="${escapeAttr(T('no_template_title'))}" message="${escapeAttr(T(`no_template_${d.format}`))}">
         <tf-button variant="primary" icon="upload" data-act="upload">${escapeHtml(T('upload_template'))}</tf-button>
       </tf-empty-state>`;
  host.innerHTML = `
    <section class="card doc-card">
      <div class="doc-card-head">
        <h3>${icon('upload')}${escapeHtml(T('template_file'))}</h3>
        <span class="doc-card-aside">${escapeHtml(T(`template_accepts_${d.format}`))}</span>
      </div>
      ${fileBlock}
      <div class="doc-upload-slot" id="doc-tpl-progress"></div>
      ${versionsHtml(versions)}
    </section>
    ${tpl && tpl.available ? reportCardHtml() : ''}
    ${tpl && tpl.available && d.format === 'pptx' ? layoutCardHtml() : ''}
    ${instructionsCardHtml(purpose)}`;
  bindLayoutCard();
}

function onDetailClick(e) {
  const act = e.target.closest('[data-act]')?.dataset.act;
  if (act === 'upload') {
    byId('doc-tpl-file')?.open();
    return;
  }
  const del = e.target.closest('[data-del-template]')?.dataset.delTemplate;
  if (del) deleteTemplate(del);
}

async function inspectActive() {
  const d = state.detail;
  const tpl = currentTemplate();
  if (!d || !tpl || !tpl.available || !TEMPLATE_FORMATS.has(d.format)) return;
  // Set for a request in flight as well as for a finished one.
  if (d.reportFor === tpl.id) return;
  d.reportFor = tpl.id;
  d.report = null;
  d.reportError = '';
  let report = null;
  let error = '';
  try {
    report = (await ApiBinary.action('documentsTemplateInspectRequest', { templateId: tpl.id }, { timeoutMs: RENDER_TIMEOUT_MS })).report;
  } catch (err) {
    error = T('inspect_failed', { message: err.message });
  }
  if (state.disposed || state.detail !== d || d.reportFor !== tpl.id) return;
  d.report = report;
  d.reportError = error;
  drawDetailMain();
}

async function uploadTemplate(file) {
  const d = state.detail;
  if (!d || !TEMPLATE_FORMATS.has(d.format)) return;
  const { purposeId, format } = d;
  const ext = (file.name.split('.').pop() || '').toLowerCase();
  if (!TEMPLATE_ACCEPT[format].split(',').includes(`.${ext}`)) {
    toast(T(`template_accepts_${format}`), 'error');
    return;
  }
  const progress = progressInto(byId('doc-tpl-progress'), file.name);
  const uploadId = await uploadStaged(file, progress.update);
  if (!uploadId) { progress.done(); return; }
  let body;
  try {
    body = await call('documentsTemplateCommitRequest', { uploadId, purposeId, format, fileName: file.name }, { timeoutMs: RENDER_TIMEOUT_MS });
  } catch {
    progress.done();
    return;
  }
  progress.done();
  toast(T('template_uploaded', { version: body.template?.version ?? '' }), 'success');
  await Promise.all([loadPurposes().catch(() => {}), loadTemplates().catch(() => {})]);
  if (state.disposed || state.detail !== d) return;
  if (d.format === format && body.template) {
    d.reportFor = body.template.id;
    d.report = body.report || null;
    d.reportError = '';
  }
  resetLayoutDraft();
  refreshFormatTabs();
  drawDetailMain();
  inspectActive();
}

async function deleteTemplate(templateId) {
  const d = state.detail;
  const tpl = d?.templates.find((t) => t.id === templateId);
  if (!tpl) return;
  const ok = await confirmDialog({
    title: T('delete_version_title'),
    lead: T('delete_version_lead', { version: tpl.version, name: tpl.fileName }),
    confirmLabel: T('delete'),
    confirmIcon: 'trash',
    variant: 'danger',
  });
  if (!ok) return;
  try {
    await call('documentsTemplateDeleteRequest', { templateId });
  } catch {
    return;
  }
  toast(T('version_deleted'), 'success');
  await Promise.all([loadPurposes().catch(() => {}), loadTemplates().catch(() => {})]);
  if (state.disposed || state.detail !== d) return;
  resetLayoutDraft();
  refreshFormatTabs();
  drawDetailMain();
  inspectActive();
}

async function saveLayout() {
  const d = state.detail;
  const tpl = currentTemplate();
  if (!d || !tpl) return;
  const layoutMap = normalizedMap(d.layoutDraft);
  try {
    await call('documentsTemplateLayoutSaveRequest', { templateId: tpl.id, layoutMap });
  } catch {
    return;
  }
  toast(T('layout_saved'), 'success');
  await loadTemplates().catch(() => {});
  if (state.disposed || state.detail !== d) return;
  resetLayoutDraft();
  redrawLayoutCard();
}

// --- detail preview ---------------------------------------------------------------------

function drawDetailSide() {
  const host = byId('doc-detail-side');
  const d = state.detail;
  if (!host || !d) return;
  const paged = d.format === 'pdf' || d.format === 'docx';
  host.innerHTML = `
    <section class="card doc-card doc-preview">
      <div class="doc-card-head"><h3>${icon('eye')}${escapeHtml(T('preview_title'))}</h3></div>
      <tf-button variant="secondary" icon="download" id="doc-sample" full-width ${d.sampling ? 'disabled' : ''}>${escapeHtml(T(d.sampling ? 'sample_busy' : 'sample'))}</tf-button>
      <div class="doc-hint doc-sample-hint">${escapeHtml(T('sample_hint', { format: formatName(d.format) }))}</div>
      ${paged ? `
        <div class="doc-page-frame" id="doc-detail-frame">${previewFrameHtml(d.previewUrl, d.previewError)}</div>
        <div class="doc-hint">${escapeHtml(T(d.format === 'docx' ? 'preview_docx_note' : 'preview_pdf_note'))}</div>` : ''}
    </section>`;
  byId('doc-sample').addEventListener('click', downloadSample);
}

function previewFrameHtml(url, error) {
  if (error) return `<div class="doc-preview-error">${icon('alert')}<span>${escapeHtml(error)}</span></div>`;
  if (!url) return `<div class="doc-busy"><tf-spinner size="sm"></tf-spinner>${escapeHtml(T('preview_rendering'))}</div>`;
  return `<img class="doc-page-img" src="${escapeAttr(url)}" alt="${escapeAttr(T('preview_alt'))}">`;
}

async function loadDetailPreview() {
  const d = state.detail;
  if (!d || !(d.format === 'pdf' || d.format === 'docx') || d.previewUrl || !state.kit) {
    if (d && !state.kit && (d.format === 'pdf' || d.format === 'docx')) {
      d.previewError = T('preview_no_kit');
      const frame = byId('doc-detail-frame');
      if (frame) frame.innerHTML = previewFrameHtml(null, d.previewError);
    }
    return;
  }
  let url = null;
  let error = '';
  try {
    const body = await ApiBinary.action('documentsBrandPreviewRequest', { kit: state.kit, purposeId: d.purposeId }, { timeoutMs: RENDER_TIMEOUT_MS });
    url = URL.createObjectURL(new Blob([body.png], { type: 'image/png' }));
  } catch (err) {
    error = T('preview_failed', { message: err.message });
  }
  if (state.disposed || state.detail !== d) {
    if (url) URL.revokeObjectURL(url);
    return;
  }
  if (d.previewUrl) URL.revokeObjectURL(d.previewUrl);
  d.previewUrl = url;
  d.previewError = error;
  const frame = byId('doc-detail-frame');
  if (frame) frame.innerHTML = previewFrameHtml(url, error);
}

async function downloadSample() {
  const d = state.detail;
  if (!d || d.sampling) return;
  d.sampling = true;
  drawDetailSide();
  let doc = null;
  try {
    doc = (await call('documentsSampleRequest', { purposeId: d.purposeId, format: d.format }, { timeoutMs: RENDER_TIMEOUT_MS })).document;
  } catch {
    doc = null;
  }
  if (doc) {
    try {
      await downloadGenerated(doc);
    } catch (err) {
      toast(T('error', { message: err.message }), 'error');
    }
    loadGenerated().then(updateTabCounts).catch(() => {});
  }
  d.sampling = false;
  if (!state.disposed && state.detail === d) drawDetailSide();
}

// --- purpose editor ------------------------------------------------------------------

function purposeToWire(p) {
  return {
    id: p.id || '',
    name: p.name,
    description: p.description,
    instructions: p.instructions,
    skill_name: p.skillName ? p.skillName : null,
    formats: p.formats,
    group_ids: p.groupIds,
    enabled: !!p.enabled,
    sort_order: Number(p.sortOrder) || 0,
    document_count: Number(p.documentCount) || 0,
    templates: [],
    updated_at: p.updatedAt || '',
  };
}

function openPurposeEditor(existing) {
  const base = existing ? { ...existing } : {
    id: '', name: '', description: '', instructions: '', skillName: null, formats: ['docx', 'pdf'],
    groupIds: [], enabled: true, sortOrder: state.purposes.length, documentCount: 0, updatedAt: '',
  };
  const editing = !!existing;
  const win = document.createElement('tf-window');
  win.setAttribute('title', T(editing ? 'dlg_edit' : 'dlg_new'));
  win.setAttribute('width', '640');
  win.setAttribute('icon', 'file-text');
  win.innerHTML = `
    <div class="doc-form">
      <tf-input id="pf-name" label="${escapeAttr(T('f_name'))}" value="${escapeAttr(base.name)}" maxlength="120" required></tf-input>
      <tf-input id="pf-description" label="${escapeAttr(T('f_description'))}" hint="${escapeAttr(T('f_description_hint'))}" value="${escapeAttr(base.description)}" maxlength="1000"></tf-input>
      <tf-textarea id="pf-instructions" label="${escapeAttr(T('f_instructions'))}" hint="${escapeAttr(T('f_instructions_hint'))}" rows="6" autogrow maxlength="8000" value="${escapeAttr(base.instructions)}"></tf-textarea>
      <div class="doc-form-row">
        <tf-input id="pf-skill" label="${escapeAttr(T('f_skill'))}" hint="${escapeAttr(T('f_skill_hint'))}" value="${escapeAttr(base.skillName || '')}"></tf-input>
        <tf-input id="pf-order" type="number" label="${escapeAttr(T('f_sort_order'))}" hint="${escapeAttr(T('f_sort_order_hint'))}" value="${escapeAttr(String(base.sortOrder ?? 0))}"></tf-input>
      </div>
      <div class="doc-field">
        <div class="doc-field-label">${escapeHtml(T('f_formats'))}</div>
        <div class="doc-form-checks">
          ${FORMATS.map((f) => `<tf-checkbox data-format="${f}" label="${escapeAttr(formatName(f))}" description="${escapeAttr(T(TEMPLATE_FORMATS.has(f) ? 'f_format_template' : 'f_format_brand'))}" ${base.formats.includes(f) ? 'checked' : ''}></tf-checkbox>`).join('')}
        </div>
      </div>
      <tf-multiselect id="pf-groups" label="${escapeAttr(T('f_groups'))}" placeholder="${escapeAttr(T('everyone'))}" clearable></tf-multiselect>
      <div class="doc-hint">${escapeHtml(T('f_groups_hint'))}</div>
      <tf-toggle id="pf-enabled" label="${escapeAttr(T('f_enabled'))}" ${base.enabled ? 'checked' : ''}></tf-toggle>
    </div>
    <div slot="footer" class="doc-form-footer">
      ${editing ? `<tf-button variant="ghost" tone="critical" icon="trash" id="pf-delete">${escapeHtml(T('delete'))}</tf-button>` : ''}
      <span class="tf-toolbar-spacer"></span>
      <tf-button variant="ghost" id="pf-cancel">${escapeHtml(T('cancel'))}</tf-button>
      <tf-button variant="primary" icon="check" id="pf-save">${escapeHtml(T('save'))}</tf-button>
    </div>`;
  const settle = showModalWindow(win, false, () => {});
  const groups = win.querySelector('#pf-groups');
  groups.options = state.groups.map((g) => ({ value: g.id, label: groupName(g) }));
  groups.value = [...(base.groupIds || [])];
  win.querySelector('#pf-cancel').addEventListener('click', () => settle(false));
  win.querySelector('#pf-delete')?.addEventListener('click', async () => {
    settle(false);
    await deletePurpose(existing);
  });
  win.querySelector('#pf-save').addEventListener('click', async () => {
    const v = (id) => win.querySelector(`#${id}`)?.value ?? '';
    const formats = FORMATS.filter((f) => win.querySelector(`tf-checkbox[data-format="${f}"]`)?.hasAttribute('checked'));
    const name = v('pf-name').trim();
    if (!name) { toast(T('f_name_required'), 'error'); return; }
    if (!formats.length) { toast(T('f_formats_required'), 'error'); return; }
    const order = parseInt(v('pf-order'), 10);
    const purpose = {
      ...base,
      name,
      description: v('pf-description').trim(),
      instructions: v('pf-instructions').trim(),
      skillName: v('pf-skill').trim() || null,
      formats,
      groupIds: Array.isArray(groups.value) ? groups.value : [],
      enabled: win.querySelector('#pf-enabled')?.hasAttribute('checked') ?? true,
      sortOrder: Number.isFinite(order) ? order : 0,
    };
    let body;
    try {
      body = await call('documentsPurposeSaveRequest', { purpose: purposeToWire(purpose) });
    } catch {
      return;
    }
    settle(true);
    toast(T('purpose_saved'), 'success');
    await loadPurposes().catch(() => {});
    if (state.disposed) return;
    if (!editing) {
      openPurpose(body.id);
    } else if (state.detail?.purposeId === base.id) {
      const format = formatsOf(detailPurpose() || purpose).includes(state.detail.format) ? state.detail.format : null;
      openPurpose(base.id, format, false);
    } else {
      updateTabCounts();
      drawPurposes();
    }
  });
  requestAnimationFrame(() => win.querySelector('#pf-name')?.focus?.());
}

async function deletePurpose(purpose) {
  const ok = await confirmDialog({
    title: T('delete_purpose_title'),
    lead: T('delete_purpose_lead', { name: purpose.name }),
    confirmLabel: T('delete'),
    confirmIcon: 'trash',
    variant: 'danger',
  });
  if (!ok) return;
  try {
    await call('documentsPurposeDeleteRequest', { id: purpose.id });
  } catch {
    return;
  }
  toast(T('purpose_deleted'), 'success');
  await loadPurposes().catch(() => {});
  if (state.disposed) return;
  backToList();
}

// --- Brand kit tab ---------------------------------------------------------------------

function brandActionsHtml() {
  const dirty = kitDirty();
  return `
    ${dirty ? `<tf-button variant="ghost" icon="undo" id="doc-brand-undo">${escapeHtml(T('undo_changes'))}</tf-button>` : ''}
    <tf-button variant="primary" icon="check" id="doc-brand-save" ${dirty ? '' : 'disabled'}>${escapeHtml(T('save_changes'))}</tf-button>`;
}

function drawBrandActions() {
  const host = byId('doc-actions');
  if (!host || state.tab !== 'brand' || state.detail) return;
  host.innerHTML = brandActionsHtml();
  byId('doc-brand-save').addEventListener('click', saveKit);
  byId('doc-brand-undo')?.addEventListener('click', () => {
    state.draft = clone(state.kit);
    state.issues = [];
    drawBrand();
  });
}

function logoCardHtml(k) {
  const boxes = LOGO_SLOTS.map((slot) => {
    const logo = k[slot];
    const dark = slot === 'logo_dark';
    const art = logo ? logo.file_name : T('logo_none');
    return `
      <div class="doc-logo">
        <div class="doc-logo-art doc-logo-art--${dark ? 'dark' : 'light'}" style="${dark ? `background:${escapeAttr(k.colors.primary)}` : `color:${escapeAttr(k.colors.primary)}`}">${escapeHtml(art)}</div>
        <div class="doc-logo-cap">${escapeHtml(T(slot))}${logo ? ` · ${escapeHtml(String(logo.kind || '').toUpperCase())}` : ''}</div>
        <div class="doc-logo-actions">
          <tf-button variant="secondary" size="sm" icon="upload" data-logo-up="${slot}">${escapeHtml(T(logo ? 'change' : 'upload'))}</tf-button>
          ${logo ? `<tf-button variant="ghost" size="sm" icon="trash" data-logo-del="${slot}" title="${escapeAttr(T('remove'))}" aria-label="${escapeAttr(T('remove'))}"></tf-button>` : ''}
        </div>
        ${issueHtml(slot)}
      </div>`;
  }).join('');
  return `
    <section class="card doc-card" id="bk-logo-card">
      <div class="doc-card-head">
        <h3>${icon('image')}${escapeHtml(T('logo_title'))}</h3>
        <span class="doc-card-aside">${escapeHtml(T('logo_aside'))}</span>
      </div>
      <div class="doc-logos">${boxes}</div>
      <div class="doc-upload-slot" id="bk-logo-progress"></div>
      <tf-file-input class="doc-hidden-file" id="bk-logo-file" accept=".png,.svg,image/png,image/svg+xml"></tf-file-input>
    </section>`;
}

function colorsCardHtml(k) {
  const fields = KIT_COLORS.map((c) => `
    <div class="doc-color">
      <tf-color-input data-color="${c}" label="${escapeAttr(T(`color_${c}`))}" value="${escapeAttr(k.colors[c])}"></tf-color-input>
      ${issueHtml(`colors.${c}`)}
    </div>`).join('');
  const series = k.colors.series.map((c, i) => `
    <div class="doc-series-item">
      <tf-color-input data-series="${i}" value="${escapeAttr(c)}" aria-label="${escapeAttr(T('series_n', { n: i + 1 }))}"></tf-color-input>
      <tf-button variant="ghost" size="sm" icon="x" data-series-del="${i}" title="${escapeAttr(T('remove'))}" aria-label="${escapeAttr(T('remove'))}" ${k.colors.series.length <= 1 ? 'disabled' : ''}></tf-button>
    </div>`).join('');
  return `
    <section class="card doc-card" id="bk-colors-card">
      <div class="doc-card-head">
        <h3>${icon('color')}${escapeHtml(T('colors_title'))}</h3>
        <span class="doc-card-aside">${escapeHtml(T('colors_aside'))}</span>
      </div>
      <div class="doc-colors">${fields}</div>
      <div class="doc-subhead">${escapeHtml(T('series'))}</div>
      <div class="doc-series">
        ${series}
        ${k.colors.series.length < MAX_SERIES ? `<tf-button variant="ghost" size="sm" icon="plus" id="bk-series-add">${escapeHtml(T('series_add'))}</tf-button>` : ''}
      </div>
      <div class="doc-hint">${escapeHtml(T('series_hint', { max: MAX_SERIES }))}</div>
      ${issueHtml('colors.series')}
    </section>`;
}

function fontFamilies(k) {
  const list = [...BUNDLED_FONTS];
  for (const f of k.fonts) if (!list.includes(f.family)) list.push(f.family);
  for (const f of [k.heading_font, k.body_font]) if (f && !list.includes(f)) list.push(f);
  return list;
}

function fontStyle(f) {
  if (f.bold && f.italic) return T('style_bold_italic');
  if (f.bold) return T('style_bold');
  if (f.italic) return T('style_italic');
  return T('style_regular');
}

function fontsCardHtml(k) {
  const families = fontFamilies(k);
  const option = (selected) => families.map((f) => `<option value="${escapeAttr(f)}" ${f === selected ? 'selected' : ''}>${escapeHtml(f)}${BUNDLED_FONTS.includes(f) ? ` (${escapeHtml(T('font_bundled'))})` : ''}</option>`).join('');
  const rows = k.fonts.length
    ? k.fonts.map((f) => `
        <div class="doc-font">
          <span class="doc-font-aa${f.bold ? ' is-bold' : ''}${f.italic ? ' is-italic' : ''}">Aa</span>
          <div class="doc-font-info">
            <div class="doc-font-name">${escapeHtml(f.family)}</div>
            <div class="doc-font-sub">${escapeHtml(`${fontStyle(f)} · ${f.file_name}`)}</div>
          </div>
          <tf-button variant="ghost" size="sm" icon="trash" data-font-del="${escapeAttr(f.sha256)}" title="${escapeAttr(T('remove'))}" aria-label="${escapeAttr(T('remove'))}"></tf-button>
        </div>`).join('')
    : `<div class="doc-hint">${escapeHtml(T('fonts_bundled_only', { fonts: BUNDLED_FONTS.join(', ') }))}</div>`;
  return `
    <section class="card doc-card" id="bk-fonts-card">
      <div class="doc-card-head">
        <h3>${icon('type')}${escapeHtml(T('fonts_title'))}</h3>
        <span class="doc-card-aside">${escapeHtml(T('fonts_aside'))}</span>
      </div>
      <div class="doc-form-row">
        <tf-select id="bk-heading-font" label="${escapeAttr(T('heading_font'))}" value="${escapeAttr(k.heading_font)}">${option(k.heading_font)}</tf-select>
        <tf-select id="bk-body-font" label="${escapeAttr(T('body_font'))}" value="${escapeAttr(k.body_font)}">${option(k.body_font)}</tf-select>
      </div>
      <div class="doc-subhead">${escapeHtml(T('fonts_uploaded'))}</div>
      <div class="doc-fonts">${rows}</div>
      ${issueHtml('fonts')}
      <div class="doc-upload-row">
        <tf-button variant="secondary" size="sm" icon="upload" id="bk-font-upload">${escapeHtml(T('font_upload'))}</tf-button>
        <tf-file-input class="doc-hidden-file" id="bk-font-file" accept=".ttf,.otf,font/ttf,font/otf" multiple></tf-file-input>
      </div>
      <div class="doc-upload-slot" id="bk-font-progress"></div>
      ${k.fonts.length ? `
        <tf-alert tone="warning" class="doc-license-note" message="${escapeAttr(T('license_note'))}"></tf-alert>
        <tf-checkbox id="bk-license" label="${escapeAttr(T('license_confirm'))}" ${k.fonts_license_confirmed ? 'checked' : ''}></tf-checkbox>
        ${issueHtml('fonts_license_confirmed')}` : ''}
    </section>`;
}

function dateExample(locale, style) {
  const opts = style === 'long'
    ? { day: 'numeric', month: 'long', year: 'numeric' }
    : { day: '2-digit', month: '2-digit', year: 'numeric' };
  try {
    return new Intl.DateTimeFormat(locale, opts).format(new Date());
  } catch {
    return style;
  }
}

function textsCardHtml(k) {
  const currencies = CURRENCIES.includes(k.currency) ? CURRENCIES : [...CURRENCIES, k.currency];
  const err = (field) => {
    const list = issuesFor(field);
    return list.length ? ` error="${escapeAttr(list.map((i) => i.message).join('; '))}"` : '';
  };
  return `
    <section class="card doc-card" id="bk-texts-card">
      <div class="doc-card-head"><h3>${icon('edit')}${escapeHtml(T('texts_title'))}</h3></div>
      <div class="doc-form">
        <tf-input id="bk-company" label="${escapeAttr(T('company_name'))}" hint="${escapeAttr(T('company_name_hint'))}" value="${escapeAttr(k.company_name)}"${err('company_name')}></tf-input>
        <tf-input id="bk-footer" label="${escapeAttr(T('footer_text'))}" hint="${escapeAttr(T('footer_text_hint'))}" value="${escapeAttr(k.footer_text)}"${err('footer_text')}></tf-input>
        <tf-input id="bk-confidential" label="${escapeAttr(T('confidential_text'))}" hint="${escapeAttr(T('confidential_text_hint'))}" value="${escapeAttr(k.confidential_text)}"${err('confidential_text')}></tf-input>
        <div class="doc-form-row">
          <tf-select id="bk-locale" label="${escapeAttr(T('locale'))}" hint="${escapeAttr(T('locale_hint'))}" value="${escapeAttr(k.locale)}">
            ${LOCALES.map((l) => `<option value="${l}">${escapeHtml(I18n.t(`lang.${l}`))}</option>`).join('')}
          </tf-select>
          <tf-select id="bk-currency" label="${escapeAttr(T('currency'))}" value="${escapeAttr(k.currency)}">
            ${currencies.map((c) => `<option value="${escapeAttr(c)}">${escapeHtml(c)}</option>`).join('')}
          </tf-select>
        </div>
        ${issueHtml('locale')}${issueHtml('currency')}
        <div class="doc-form-row">
          <tf-segmented id="bk-date" size="sm" label="${escapeAttr(T('date_style'))}" value="${k.date_style}">
            <option value="numeric">${escapeHtml(dateExample(k.locale, 'numeric'))}</option>
            <option value="long">${escapeHtml(dateExample(k.locale, 'long'))}</option>
          </tf-segmented>
          <tf-segmented id="bk-page" size="sm" label="${escapeAttr(T('page_size'))}" value="${k.page_size}">
            <option value="a4">A4</option>
            <option value="letter">Letter</option>
          </tf-segmented>
        </div>
        <tf-input id="bk-margin" class="doc-margin" type="number" stepper min="${MARGIN_MIN}" max="${MARGIN_MAX}" step="1" suffix="mm" label="${escapeAttr(T('margin'))}" value="${escapeAttr(String(k.margin_mm))}"${err('margin_mm')}></tf-input>
      </div>
    </section>`;
}

function issuesAlertHtml() {
  if (!state.issues.length) return '';
  const lines = state.issues.map((i) => `${issueLabel(i.field)}: ${i.message}`).join('; ');
  return `<tf-alert tone="danger" class="doc-issues" title="${escapeAttr(T('issues_title'))}" message="${escapeAttr(lines)}"></tf-alert>`;
}

function drawBrand() {
  const body = byId('doc-body');
  if (!body) return;
  if (!state.draft) {
    body.innerHTML = `<tf-empty-state icon="palette" title="${escapeAttr(T('kit_unavailable'))}" message="${escapeAttr(T('kit_unavailable_hint'))}"></tf-empty-state>`;
    return;
  }
  const k = state.draft;
  // The last page stays on screen while the draft's own one renders.
  const preview = state.brandPreview;
  const current = preview.key === JSON.stringify(k);
  body.innerHTML = `
    <div class="doc-brand">
      <div class="doc-brand-main">
        ${issuesAlertHtml()}
        ${logoCardHtml(k)}
        ${colorsCardHtml(k)}
        ${fontsCardHtml(k)}
        ${textsCardHtml(k)}
      </div>
      <aside class="doc-brand-side">
        <section class="card doc-card doc-preview">
          <div class="doc-card-head">
            <h3>${icon('eye')}${escapeHtml(T('brand_preview_title'))}</h3>
            <span class="doc-card-aside">${escapeHtml(T('brand_preview_aside'))}</span>
          </div>
          <div class="doc-page-frame" id="doc-brand-frame">${previewFrameHtml(preview.url, current ? preview.error : '')}</div>
          <div class="doc-hint">${escapeHtml(T('brand_preview_note'))}</div>
        </section>
        <tf-alert tone="info" class="doc-note" message="${escapeAttr(T('brand_sync_note'))}"></tf-alert>
      </aside>
    </div>`;
  drawBrandActions();
  bindBrand();
  if (!current) scheduleBrandPreview(0);
}

function bindBrand() {
  const k = state.draft;
  // Logo
  const logoFile = byId('bk-logo-file');
  let logoSlot = 'logo_light';
  byId('bk-logo-card').addEventListener('click', (e) => {
    const up = e.target.closest('[data-logo-up]')?.dataset.logoUp;
    if (up) { logoSlot = up; logoFile.open(); return; }
    const del = e.target.closest('[data-logo-del]')?.dataset.logoDel;
    if (del) { k[del] = null; draftChanged(true); }
  });
  logoFile.addEventListener('change', (e) => {
    const file = e.detail?.files?.[0];
    e.target.clear?.();
    if (file) uploadLogo(file, logoSlot);
  });
  // Colors
  const colors = byId('bk-colors-card');
  colors.addEventListener('change', (e) => {
    const input = e.target.closest('tf-color-input');
    if (!input || e.detail?.value == null) return;
    const value = String(e.detail.value).toUpperCase();
    if (input.dataset.color) k.colors[input.dataset.color] = value;
    else if (input.dataset.series != null) k.colors.series[Number(input.dataset.series)] = value;
    draftChanged(false);
  });
  colors.addEventListener('click', (e) => {
    const del = e.target.closest('[data-series-del]')?.dataset.seriesDel;
    if (del != null && k.colors.series.length > 1) {
      k.colors.series.splice(Number(del), 1);
      draftChanged(true);
    }
  });
  byId('bk-series-add')?.addEventListener('click', () => {
    if (k.colors.series.length >= MAX_SERIES) return;
    const next = [k.colors.primary, k.colors.accent, k.colors.negative, k.colors.text]
      .find((c) => !k.colors.series.includes(c)) || k.colors.primary;
    k.colors.series.push(next);
    draftChanged(true);
  });
  // Fonts
  byId('bk-heading-font').addEventListener('change', (e) => { k.heading_font = e.detail.value; draftChanged(false); });
  byId('bk-body-font').addEventListener('change', (e) => { k.body_font = e.detail.value; draftChanged(false); });
  byId('bk-fonts-card').addEventListener('click', (e) => {
    const sha = e.target.closest('[data-font-del]')?.dataset.fontDel;
    if (!sha) return;
    k.fonts = k.fonts.filter((f) => f.sha256 !== sha);
    if (!k.fonts.length) k.fonts_license_confirmed = false;
    draftChanged(true);
  });
  const fontFile = byId('bk-font-file');
  byId('bk-font-upload').addEventListener('click', () => fontFile.open());
  fontFile.addEventListener('change', (e) => {
    const files = [...(e.detail?.files || [])];
    e.target.clear?.();
    if (files.length) uploadFonts(files);
  });
  byId('bk-license')?.addEventListener('change', (e) => { k.fonts_license_confirmed = !!e.detail.checked; draftChanged(false); });
  // Texts and formats
  const text = (id, field) => byId(id).addEventListener('input', (e) => { k[field] = e.target.value ?? ''; draftChanged(false); });
  text('bk-company', 'company_name');
  text('bk-footer', 'footer_text');
  text('bk-confidential', 'confidential_text');
  byId('bk-locale').addEventListener('change', (e) => { k.locale = e.detail.value; draftChanged(true); });
  byId('bk-currency').addEventListener('change', (e) => { k.currency = e.detail.value; draftChanged(false); });
  byId('bk-date').addEventListener('change', (e) => { k.date_style = e.detail.value; draftChanged(false); });
  byId('bk-page').addEventListener('change', (e) => { k.page_size = e.detail.value; draftChanged(false); });
  byId('bk-margin').addEventListener('input', (e) => {
    const n = parseInt(e.target.value, 10);
    // margin_mm is unsigned on the wire; the server reports the range itself.
    if (!Number.isFinite(n) || n < 0) return;
    k.margin_mm = n;
    draftChanged(false);
  });
}

/// Every edit of the draft: the save button, the tab's unsaved dot and the
/// preview follow it; `redraw` when the edit changes what the form shows.
function draftChanged(redraw) {
  if (redraw) drawBrand();
  else drawBrandActions();
  updateTabCounts();
  scheduleBrandPreview(PREVIEW_DEBOUNCE_MS);
}

function scheduleBrandPreview(delay) {
  clearTimeout(state.brandPreview.timer);
  state.brandPreview.timer = setTimeout(renderBrandPreview, delay);
}

async function renderBrandPreview() {
  const p = state.brandPreview;
  if (state.disposed || !state.draft) return;
  const key = JSON.stringify(state.draft);
  if (p.key === key && (p.url || p.error)) return;
  const seq = ++p.seq;
  const frame = byId('doc-brand-frame');
  // The old page stays visible while the next one renders; only the first
  // render shows the spinner.
  if (frame && !p.url) frame.innerHTML = previewFrameHtml(null, '');
  frame?.classList.add('is-busy');
  let url = null;
  let error = '';
  try {
    const body = await ApiBinary.action('documentsBrandPreviewRequest', { kit: state.draft, purposeId: null }, { timeoutMs: RENDER_TIMEOUT_MS });
    url = URL.createObjectURL(new Blob([body.png], { type: 'image/png' }));
  } catch (err) {
    error = T('preview_failed', { message: err.message });
  }
  if (seq !== p.seq || state.disposed) {
    if (url) URL.revokeObjectURL(url);
    return;
  }
  if (url) {
    if (p.url) URL.revokeObjectURL(p.url);
    p.url = url;
  }
  p.key = key;
  p.error = error;
  const live = byId('doc-brand-frame');
  if (!live) return;
  live.classList.remove('is-busy');
  live.innerHTML = previewFrameHtml(url || p.url, error);
}

async function uploadLogo(file, slot) {
  const progress = progressInto(byId('bk-logo-progress'), file.name);
  const uploadId = await uploadStaged(file, progress.update);
  if (!uploadId) { progress.done(); return; }
  let body;
  try {
    body = await call('documentsBrandAssetCommitRequest', { uploadId, kind: 'Logo', fileName: file.name });
  } catch {
    progress.done();
    return;
  }
  progress.done();
  if (!body.logo || !state.draft) return;
  state.draft[slot] = logoToWire(body.logo);
  toast(T('asset_added'), 'info');
  if (!state.disposed && state.tab === 'brand' && !state.detail) draftChanged(true);
}

async function uploadFonts(files) {
  let added = 0;
  for (const file of files) {
    if (state.disposed) return;
    const progress = progressInto(byId('bk-font-progress'), file.name);
    const uploadId = await uploadStaged(file, progress.update);
    if (!uploadId) { progress.done(); continue; }
    let body;
    try {
      body = await call('documentsBrandAssetCommitRequest', { uploadId, kind: 'Font', fileName: file.name });
    } catch {
      progress.done();
      continue;
    }
    progress.done();
    if (!body.font || !state.draft) continue;
    const font = fontToWire(body.font);
    if (!state.draft.fonts.some((f) => f.sha256 === font.sha256)) state.draft.fonts.push(font);
    added += 1;
    if (!state.disposed && state.tab === 'brand' && !state.detail) draftChanged(true);
  }
  if (added) toast(T('asset_added'), 'info');
}

async function saveKit() {
  if (!kitDirty()) return;
  const button = byId('doc-brand-save');
  button?.setAttribute('disabled', '');
  let body;
  try {
    body = await call('documentsBrandKitSaveRequest', { kit: state.draft });
  } catch {
    button?.removeAttribute('disabled');
    return;
  }
  state.issues = body.issues || [];
  if (state.issues.length) {
    toast(T('issues_toast', { count: state.issues.length }), 'error');
    if (!state.disposed && state.tab === 'brand' && !state.detail) drawBrand();
    return;
  }
  toast(T('kit_saved'), 'success');
  // Re-read: the server trims texts and upper-cases the currency.
  state.draftBase = '';
  await loadKit().catch(() => {});
  if (state.disposed) return;
  if (state.tab === 'brand' && !state.detail) drawBrand();
  updateTabCounts();
}

// --- Wygenerowane tab ---------------------------------------------------------------------

function sourceChip(source) {
  const known = ['chat', 'flow', 'sample'];
  const label = known.includes(source) ? T(`source_${source}`) : source;
  return `<tf-chip variant="tag" size="sm" tone="${source === 'sample' ? 'muted' : 'neutral'}" label="${escapeAttr(label)}"></tf-chip>`;
}

function generatedRow(doc) {
  return {
    id: doc.id,
    title: `<div class="tf-table__cell-title">${escapeHtml(doc.title || doc.fileName)}</div><div class="tf-table__cell-sub">${escapeHtml(doc.fileName)}</div>`,
    format: formatTag(doc.format),
    purpose: doc.purposeName || '-',
    size: formatSize(doc.sizeBytes, lang()),
    created: fmtWhen(doc.createdAt),
    source: sourceChip(doc.source),
  };
}

function generatedFooterHtml() {
  const g = state.generated;
  const bytes = g.rows.reduce((sum, d) => sum + (Number(d.sizeBytes) || 0), 0);
  return `
    <div class="doc-table-footer" id="doc-gen-footer">
      <span><b>${escapeHtml(T('gen_total', { count: g.total }))}</b></span>
      <span>${escapeHtml(T(g.all ? 'gen_scope_all' : 'gen_scope_mine'))}</span>
      ${g.rows.length ? `<span>${escapeHtml(T('gen_page_size', { size: formatSize(bytes, lang()) }))}</span>` : ''}
      <span class="doc-table-footer-note">${escapeHtml(T('gen_note'))}</span>
    </div>`;
}

function drawGenerated() {
  const body = byId('doc-body');
  if (!body) return;
  const g = state.generated;
  body.innerHTML = `
    <div class="tf-toolbar doc-toolbar">
      ${state.isAdmin ? `<tf-toggle id="doc-gen-all" label="${escapeAttr(T('gen_all_users'))}" ${g.all ? 'checked' : ''}></tf-toggle>` : ''}
      <span class="tf-toolbar-spacer"></span>
      <tf-button variant="ghost" icon="refresh" id="doc-gen-refresh">${escapeHtml(T('refresh'))}</tf-button>
    </div>
    <div class="card doc-table-card">
      <tf-table variant="flush" id="doc-gen-table" page-size="${PAGE_SIZE}" total="${g.total}" page="${g.page}" empty-message="${escapeAttr(T('gen_empty'))}">
        <tf-column key="title" label="${escapeAttr(T('col_title'))}" renderer="html" fill></tf-column>
        <tf-column key="format" label="${escapeAttr(T('col_format'))}" renderer="html"></tf-column>
        <tf-column key="purpose" label="${escapeAttr(T('col_purpose'))}" hide-below="900"></tf-column>
        <tf-column key="size" label="${escapeAttr(T('col_size'))}" hide-below="720" nowrap></tf-column>
        <tf-column key="created" label="${escapeAttr(T('col_created'))}" nowrap></tf-column>
        <tf-column key="source" label="${escapeAttr(T('col_source'))}" renderer="html" hide-below="1024"></tf-column>
      </tf-table>
      ${generatedFooterHtml()}
    </div>`;
  const table = byId('doc-gen-table');
  table.rows = g.rows.map(generatedRow);
  table.rowActions = (_row, _idx, currentRow) => {
    const doc = g.rows.find((d) => d.id === currentRow().id);
    const wrap = document.createElement('span');
    wrap.innerHTML = `
      <tf-button variant="ghost" size="sm" icon="download" data-act="download" title="${escapeAttr(T('download'))}" aria-label="${escapeAttr(T('download'))}"></tf-button>
      ${doc?.format === 'pdf' ? `<tf-button variant="ghost" size="sm" icon="external-link" data-act="open" title="${escapeAttr(T('open_pdf'))}" aria-label="${escapeAttr(T('open_pdf'))}"></tf-button>` : ''}
      <tf-button variant="ghost" size="sm" icon="trash" data-act="delete" title="${escapeAttr(T('delete'))}" aria-label="${escapeAttr(T('delete'))}"></tf-button>`;
    wrap.addEventListener('click', (e) => {
      e.stopPropagation();
      const act = e.target.closest('[data-act]')?.dataset.act;
      const target = g.rows.find((d) => d.id === currentRow().id);
      if (!target) return;
      if (act === 'download') downloadGenerated(target).catch((err) => toast(T('error', { message: err.message }), 'error'));
      if (act === 'open') openGeneratedPdf(target).catch((err) => toast(T('error', { message: err.message }), 'error'));
      if (act === 'delete') deleteGenerated(target);
    });
    return wrap;
  };
  table.addEventListener('page-change', (e) => {
    g.page = Number(e.detail?.page) || 1;
    reloadGenerated();
  });
  byId('doc-gen-all')?.addEventListener('change', (e) => {
    g.all = !!e.detail.checked;
    g.page = 1;
    reloadGenerated();
  });
  byId('doc-gen-refresh').addEventListener('click', reloadGenerated);
}

async function reloadGenerated() {
  try {
    await loadGenerated();
  } catch {
    return;
  }
  if (state.disposed) return;
  const g = state.generated;
  // A delete can leave the last page empty; step back to one that has rows.
  const pages = Math.max(1, Math.ceil(g.total / PAGE_SIZE));
  if (g.page > pages) {
    g.page = pages;
    await loadGenerated().catch(() => {});
    if (state.disposed) return;
  }
  updateTabCounts();
  if (state.tab === 'generated' && !state.detail) drawGenerated();
}

async function deleteGenerated(doc) {
  const ok = await confirmDialog({
    title: T('gen_delete_title'),
    lead: T('gen_delete_lead', { name: doc.fileName }),
    confirmLabel: T('delete'),
    confirmIcon: 'trash',
    variant: 'danger',
  });
  if (!ok) return;
  try {
    await call('documentsGeneratedDeleteRequest', { id: doc.id });
  } catch {
    return;
  }
  toast(T('gen_deleted'), 'success');
  reloadGenerated();
}

export default DocumentsScreen;
