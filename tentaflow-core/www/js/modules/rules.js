// =============================================================================
// Plik: modules/rules.js
// Opis: Ekran "Reguly" - trzy miejsca, w ktorych system zmienia tekst:
//       korekty STT (co uslyszal silnik), reguly czytania TTS (co przeczyta
//       glos) i filtr PII (co zamienia blok "Filtr PII" we flow lub procesie:
//       tylko tekst pasujacy do wlasnych wzorcow, w miejscu, w ktorym blok
//       stoi). Dane osob i nazwiska rozpoznaje osobny blok "Ochrona danych".
//       Kazda zakladka to lista regul i tester obok. Testery i podglad w oknie
//       edycji ida przez RulesBody::PreviewRequest, czyli przez ten sam silnik
//       co transkrypcja, synteza i blok flow - tester pokazuje rzeczywistosc.
// =============================================================================

import { ApiBinary } from '/js/protocol/api-binary-shim.js';
import { byId, escapeHtml, escapeAttr, toast, formatRelative, fmtMs } from '/js/utils.js';
import { I18n } from '/js/i18n.js';
import { confirmDialog, showModalWindow } from '/js/lib/confirm-dialog.js';
import { openMicSource, floatToWav, rmsOf } from '/js/lib/mic-capture.js';
import { getNodeName } from '/js/modules/flows-builder/node-i18n.js';
import { Router } from '/js/router.js';
import '/js/components/tf-alert.js';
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

const T = (key, params) => I18n.t(`rules.${key}`, params);

const WIRE_SET = { stt: 'Stt', tts: 'Tts', pii: 'Pii' };
const TAB_ICON = { stt: 'mic', tts: 'speaker', pii: 'filter' };
// The way of the text around the rules of a tab. The voice path is fixed; where
// the PII filter stands, before the model or after it, is up to the flow.
const VOICE_PIPE = [
  ['mic', 'pipe_mic', null],
  [null, 'pipe_stt', null],
  ['sparkles', 'pipe_stt_rules', 'stt'],
  ['bot', 'pipe_model', null],
  ['type', 'pipe_tts_rules', 'tts'],
  ['speaker', 'pipe_voice', null],
];
const FLOW_PIPE = [
  [null, 'pipe_block_before', null],
  ['filter', 'pipe_pii', 'pii'],
  [null, 'pipe_block_after', null],
];
const MODES = {
  stt: ['words', 'fragment', 'regex'],
  tts: ['words', 'fragment', 'after_number', 'regex'],
};
const TTS_TYPES = ['abbreviation', 'phonetic', 'regex_remove'];
const PII_CATEGORIES = ['name', 'national_id', 'tax_id', 'email', 'phone', 'address', 'custom'];
// 16 kHz mono 16-bit is 32 KB/s; 25 s keeps one request under the 1 MiB
// binary WebSocket frame limit.
const MAX_AUDIO_SEC = 25;
const PREVIEW_DEBOUNCE_MS = 250;

const state = {
  tab: 'stt',
  rules: { stt: [], tts: [], pii: [] },
  query: '',
  language: 'all',
  activity: 'all',
  ttsType: 'all',
  models: { stt: [], tts: [] },
  stt: { model: '', language: 'pl', busy: false, raw: '', segments: null, meta: null, selection: '' },
  tts: { text: '', model: '', voice: '', segments: null },
  pii: { text: '', segments: null },
  recorder: null,
  disposed: false,
};

// --- wire <-> screen ---------------------------------------------------------

function wireRule(tab, r) {
  if (tab === 'stt') {
    return {
      id: r.id || '', heard: r.heard, replacement: r.replacement, match_mode: r.matchMode,
      case_insensitive: !!r.caseInsensitive, language: r.language, description: r.description || '',
      priority: Number(r.priority) || 0, is_active: !!r.isActive,
      use_count: Number(r.useCount) || 0, last_used_at: r.lastUsedAt ?? null,
    };
  }
  if (tab === 'tts') {
    return {
      id: r.id || '', pattern: r.pattern, replacement: r.replacement, rule_type: r.ruleType,
      match_mode: r.matchMode, case_insensitive: !!r.caseInsensitive, language: r.language,
      description: r.description || '', priority: Number(r.priority) || 0, is_active: !!r.isActive,
    };
  }
  return {
    id: r.id || '', name: r.name, category: r.category, pattern: r.pattern,
    replacement: r.replacement, description: r.description || '',
    priority: Number(r.priority) || 0, is_active: !!r.isActive,
  };
}

function newRule(tab, seed = {}) {
  if (tab === 'stt') {
    return {
      id: '', heard: '', replacement: '', matchMode: 'words', caseInsensitive: true,
      language: 'pl', description: '', priority: 0, isActive: true, useCount: 0, lastUsedAt: null, ...seed,
    };
  }
  if (tab === 'tts') {
    return {
      id: '', pattern: '', replacement: '', ruleType: 'phonetic', matchMode: 'words',
      caseInsensitive: false, language: 'pl', description: '', priority: 50, isActive: true, ...seed,
    };
  }
  return {
    id: '', name: '', category: 'custom', pattern: '', replacement: '', description: '',
    priority: 50, isActive: true, ...seed,
  };
}

function ruleLabel(tab, r) {
  if (tab === 'stt') return r.heard;
  if (tab === 'tts') return r.pattern;
  return r.name;
}

function findRule(tab, id) {
  return state.rules[tab].find((r) => String(r.id) === String(id));
}

async function call(kind, payload, options) {
  try {
    return await ApiBinary.action(kind, payload, options);
  } catch (err) {
    toast(T('error', { message: err.message }), 'error');
    throw err;
  }
}

// --- rendering helpers ----------------------------------------------------

function modeLabel(mode) {
  return T(`mode_${mode}`);
}

function languageLabel(lang) {
  if (lang === '*') return T('lang_any');
  return lang;
}

function categoryLabel(cat) {
  return PII_CATEGORIES.includes(cat) ? T(`cat_${cat}`) : cat;
}

function fromTo(from, to) {
  const target = to === '' ? `<span class="rules-empty-target">${escapeHtml(T('read_nothing'))}</span>` : `<code class="rules-tok">${escapeHtml(to)}</code>`;
  return `<span class="rules-from-to"><code class="rules-tok" title="${escapeAttr(from)}">${escapeHtml(from)}</code>`
    + `<span class="rules-to"><svg class="icon rules-arrow"><use href="#i-arrow-right"/></svg>${target}</span></span>`;
}

function cellWithSub(main, sub) {
  return `<div class="tf-table__cell-title">${main}</div>`
    + (sub ? `<div class="tf-table__cell-sub">${escapeHtml(sub)}</div>` : '');
}

function modeChip(mode) {
  const tone = mode === 'regex' ? 'primary' : 'neutral';
  return `<tf-chip variant="tag" tone="${tone}" size="sm">${escapeHtml(modeLabel(mode))}</tf-chip>`;
}

/// The rewrite of a tester: deleted and inserted text for STT/TTS, a mark
/// with the rule's name for PII. `draftId` highlights the edited rule.
function segmentsHtml(tab, segments, draftId = null) {
  return (segments || []).map((s) => {
    if (s.ruleId == null) return escapeHtml(s.text);
    const draft = draftId != null && s.ruleId === draftId ? ' rules-draft' : '';
    if (tab === 'pii') {
      const rule = findRule('pii', s.ruleId);
      const title = `${rule ? rule.name : T('draft_rule')}: ${s.original}`;
      return `<mark class="rules-pii${draft}" title="${escapeAttr(title)}">${escapeHtml(s.text)}</mark>`;
    }
    const ins = s.text.trim() === '' ? '' : `<ins class="rules-ins${draft}">${escapeHtml(s.text)}</ins>`;
    return `<del class="rules-del${draft}">${escapeHtml(s.original)}</del>${ins}`;
  }).join('');
}

function hitsHtml(tab, segments) {
  const counts = new Map();
  for (const s of segments || []) {
    if (s.ruleId == null) continue;
    const entry = counts.get(s.ruleId) || { count: 0, original: s.original, text: s.text };
    entry.count += 1;
    counts.set(s.ruleId, entry);
  }
  if (counts.size === 0) {
    return `<div class="rules-hits-empty">${escapeHtml(T(tab === 'pii' ? 'no_hits_pii' : 'no_hits'))}</div>`;
  }
  const chips = [...counts.entries()].map(([id, e]) => {
    const rule = findRule(tab, id);
    const label = tab === 'pii'
      ? `${rule ? rule.name : T('draft_rule')} ×${e.count}`
      : `${e.original.trim()} → ${e.text.trim() || T('read_nothing')}`;
    return `<tf-chip variant="tag" tone="success" size="sm" icon="check">${escapeHtml(label)}</tf-chip>`;
  });
  return `<div class="rules-hits">${chips.join('')}</div>`;
}

// --- screen -----------------------------------------------------------------

const RulesScreen = {
  get title() { return T('title'); },
  render() {
    return `
      <div class="rules-root">
        <div class="page-header">
          <div>
            <h1><svg class="icon"><use href="#i-rules"/></svg>${escapeHtml(T('title'))}</h1>
            <div class="sub">${escapeHtml(T('subtitle'))}</div>
          </div>
        </div>
        <tf-tabs variant="underline" scroll-align="center" scroll-arrows value="${state.tab}" id="rules-tabs" class="rules-tabs">
          ${['stt', 'tts', 'pii'].map((tab) => `<tf-tab id="${tab}" icon="${TAB_ICON[tab]}">${escapeHtml(T(`tab_${tab}`))}</tf-tab>`).join('')}
        </tf-tabs>
        <div class="rules-pipe" id="rules-pipe" role="group" aria-label="${escapeAttr(T('pipe_aria'))}"></div>
        <div class="rules-grid">
          <section class="rules-list" id="rules-list"></section>
          <aside class="rules-tester" id="rules-tester"></aside>
        </div>
      </div>`;
  },
  async mount() {
    state.disposed = false;
    byId('rules-tabs').addEventListener('change', (e) => {
      stopRecording(false);
      state.tab = e.detail.value;
      state.query = '';
      state.language = 'all';
      state.activity = 'all';
      state.ttsType = 'all';
      drawTab();
    });
    drawPipe();
    await Promise.all([loadRules(), loadModels()]);
    if (state.disposed) return;
    drawTab();
  },
  unmount() {
    state.disposed = true;
    stopRecording(false);
  },
};

async function loadRules() {
  const body = await call('rulesListRequest', {});
  state.rules = { stt: body.stt || [], tts: body.tts || [], pii: body.pii || [] };
  updateCounts();
}

async function loadModels() {
  let all = [];
  try {
    all = (await ApiBinary.list('modelListRequest', { arrayKey: 'models' })) || [];
  } catch {
    all = [];
  }
  const of = (category) => all
    .filter((m) => (m.category || '').toLowerCase() === category)
    .map((m) => m.modelName || m.id)
    .filter(Boolean);
  state.models = { stt: of('stt'), tts: of('tts') };
  if (!state.models.stt.includes(state.stt.model)) state.stt.model = state.models.stt[0] || '';
  if (!state.models.tts.includes(state.tts.model)) state.tts.model = state.models.tts[0] || '';
}

function updateCounts() {
  const tabs = byId('rules-tabs');
  if (!tabs) return;
  for (const tab of ['stt', 'tts', 'pii']) {
    tabs.querySelector(`tf-tab#${tab}`)?.setAttribute('count', String(state.rules[tab].length));
  }
}

function drawPipe() {
  const host = byId('rules-pipe');
  if (!host) return;
  const steps = state.tab === 'pii' ? FLOW_PIPE : VOICE_PIPE;
  host.innerHTML = steps.map(([icon, key, tab], i) => {
    const cls = tab ? `rules-step rules-step--rule${tab === state.tab ? ' is-on' : ''}` : 'rules-step';
    const glyph = icon ? `<svg class="icon"><use href="#i-${icon}"/></svg>` : '';
    const arrow = i > 0 ? '<span class="rules-pipe-arrow"><svg class="icon"><use href="#i-arrow-right"/></svg></span>' : '';
    return `<span class="rules-stage">${arrow}<span class="${cls}">${glyph}${escapeHtml(T(key))}</span></span>`;
  }).join('');
}

function drawTab() {
  drawPipe();
  drawList();
  drawTester();
}

// --- list -------------------------------------------------------------------

function filteredRules() {
  const q = state.query.trim().toLowerCase();
  return state.rules[state.tab].filter((r) => {
    if (state.activity === 'on' && !r.isActive) return false;
    if (state.activity === 'off' && r.isActive) return false;
    if (state.tab !== 'pii' && state.language !== 'all' && r.language !== state.language && r.language !== '*') return false;
    if (state.tab === 'tts' && state.ttsType !== 'all' && r.ruleType !== state.ttsType) return false;
    if (!q) return true;
    const hay = state.tab === 'stt'
      ? [r.heard, r.replacement, r.description]
      : state.tab === 'tts'
        ? [r.pattern, r.replacement, r.description]
        : [r.name, r.pattern, r.replacement, r.description, categoryLabel(r.category)];
    return hay.some((v) => (v || '').toLowerCase().includes(q));
  });
}

function toolbarHtml() {
  const tab = state.tab;
  const langSelect = tab === 'pii' ? '' : `
    <tf-select id="rules-f-lang" value="${state.language}">
      <option value="all">${escapeHtml(T('lang_all'))}</option>
      <option value="pl">${escapeHtml(T('lang_pl'))}</option>
      <option value="en">${escapeHtml(T('lang_en'))}</option>
    </tf-select>`;
  const typeSelect = tab !== 'tts' ? '' : `
    <tf-select id="rules-f-type" value="${state.ttsType}">
      <option value="all">${escapeHtml(T('type_all'))}</option>
      ${TTS_TYPES.map((t) => `<option value="${t}">${escapeHtml(T(`type_${t}`))}</option>`).join('')}
    </tf-select>`;
  return `
    <div class="tf-toolbar rules-toolbar">
      <tf-searchbox id="rules-search" placeholder="${escapeAttr(T(`search_${tab}`))}" value="${escapeAttr(state.query)}"></tf-searchbox>
      ${typeSelect}
      ${langSelect}
      <tf-select id="rules-f-state" value="${state.activity}">
        <option value="all">${escapeHtml(T('state_all'))}</option>
        <option value="on">${escapeHtml(T('state_on'))}</option>
        <option value="off">${escapeHtml(T('state_off'))}</option>
      </tf-select>
      <tf-button variant="primary" icon="plus" id="rules-add">${escapeHtml(T(`add_${tab}`))}</tf-button>
    </div>`;
}

function columnsHtml() {
  if (state.tab === 'stt') {
    return `
      <tf-column key="rule" label="${escapeAttr(T('col_heard'))}" renderer="html" fill></tf-column>
      <tf-column key="mode" label="${escapeAttr(T('col_match'))}" renderer="html" hide-below="900"></tf-column>
      <tf-column key="language" label="${escapeAttr(T('col_language'))}" hide-below="1024"></tf-column>
      <tf-column key="used" label="${escapeAttr(T('col_last_used'))}" renderer="html" hide-below="720"></tf-column>
      <tf-column key="active" label="${escapeAttr(T('col_active'))}" renderer="node"></tf-column>`;
  }
  if (state.tab === 'tts') {
    return `
      <tf-column key="rule" label="${escapeAttr(T('col_tts_rule'))}" renderer="html" fill></tf-column>
      <tf-column key="type" label="${escapeAttr(T('col_type'))}" renderer="html" hide-below="1024"></tf-column>
      <tf-column key="mode" label="${escapeAttr(T('col_match'))}" renderer="html" hide-below="900"></tf-column>
      <tf-column key="priority" label="${escapeAttr(T('col_priority'))}" renderer="num" hide-below="1180"></tf-column>
      <tf-column key="active" label="${escapeAttr(T('col_active'))}" renderer="node"></tf-column>`;
  }
  return `
    <tf-column key="name" label="${escapeAttr(T('col_name'))}" renderer="html"></tf-column>
    <tf-column key="rule" label="${escapeAttr(T('col_pii_rule'))}" renderer="html" fill></tf-column>
    <tf-column key="priority" label="${escapeAttr(T('col_priority'))}" renderer="num" hide-below="1024"></tf-column>
    <tf-column key="active" label="${escapeAttr(T('col_active'))}" renderer="node"></tf-column>`;
}

// The switch of a rule is the same element in every redraw, so the one just used keeps the focus.
const toggles = new WeakMap();

function activeToggle(rule) {
  const kept = toggles.get(rule);
  if (kept) return kept;
  const toggle = document.createElement('tf-toggle');
  toggles.set(rule, toggle);
  toggle.setAttribute('size', 'sm');
  toggle.toggleAttribute('checked', !!rule.isActive);
  toggle.setAttribute('aria-label', `${T('col_active')}: ${ruleLabel(state.tab, rule)}`);
  toggle.addEventListener('click', (e) => e.stopPropagation());
  toggle.addEventListener('change', async (e) => {
    const tab = state.tab;
    const next = { ...rule, isActive: !!e.detail.checked };
    try {
      await call('rulesSaveRequest', { set: WIRE_SET[tab], rule: wireRule(tab, next) });
      rule.isActive = next.isActive;
      if (state.tab !== tab) return;
      redrawRows();
      refreshTesterOutput();
    } catch {
      toggle.toggleAttribute('checked', !!rule.isActive);
    }
  });
  return toggle;
}

function rowOf(rule) {
  const tab = state.tab;
  const row = { id: rule.id, label: ruleLabel(tab, rule), active: activeToggle(rule), _class: rule.isActive ? '' : 'rules-row--off' };
  if (tab === 'stt') {
    const used = rule.lastUsedAt ? formatRelative(Date.parse(rule.lastUsedAt) / 1000) : T('never_used');
    const count = Number(rule.useCount) || 0;
    row.rule = cellWithSub(fromTo(rule.heard, rule.replacement), rule.description);
    row.mode = modeChip(rule.matchMode);
    row.language = languageLabel(rule.language);
    row.used = cellWithSub(escapeHtml(used), count ? T('use_count', { count }) : '');
  } else if (tab === 'tts') {
    const sub = rule.description || (rule.matchMode === 'after_number' ? T('mode_after_number_hint') : '');
    row.rule = cellWithSub(fromTo(rule.pattern, rule.replacement), sub);
    row.type = `<tf-chip variant="tag" tone="neutral" size="sm">${escapeHtml(TTS_TYPES.includes(rule.ruleType) ? T(`type_${rule.ruleType}`) : rule.ruleType)}</tf-chip>`;
    row.mode = modeChip(rule.matchMode);
    row.priority = rule.priority;
  } else {
    row.name = cellWithSub(`<span class="tf-table__cell-title--strong">${escapeHtml(rule.name)}</span>`, categoryLabel(rule.category));
    row.rule = cellWithSub(fromTo(rule.pattern, rule.replacement), rule.description);
    row.priority = rule.priority;
  }
  return row;
}

function footerHtml(list) {
  const tab = state.tab;
  const all = state.rules[tab];
  const active = all.filter((r) => r.isActive).length;
  const count = T(tab === 'stt' ? 'footer_stt_count' : 'footer_rules_count', { count: all.length });
  const shown = list.length !== all.length ? `<span>${escapeHtml(T('footer_shown', { count: list.length }))}</span>` : '';
  return `
    <div class="rules-footer">
      <div class="rules-footer-counts">
        <span><b>${escapeHtml(count)}</b></span>
        <span>${escapeHtml(T('footer_active', { count: active }))}</span>
        ${shown}
      </div>
      <span>${escapeHtml(T(`footer_${tab}_note`, { block: getNodeName('pii_filter') }))}</span>
    </div>`;
}

/// What the filter does not do, said before its rules: a list of patterns looks
/// like protection of personal data, which only the other block gives.
function piiAboutHtml() {
  return `
    <tf-alert tone="info" inline-actions class="rules-about" title="${escapeAttr(T('pii_about_title'))}" message="${escapeAttr(T('pii_about', { block: getNodeName('data_protection') }))}">
      <div slot="actions"><tf-button variant="secondary" size="sm" icon="flow" id="rules-open-flows">${escapeHtml(T('pii_open_flows'))}</tf-button></div>
    </tf-alert>`;
}

function drawList() {
  const host = byId('rules-list');
  if (!host) return;
  const tab = state.tab;
  const list = filteredRules();
  const empty = state.rules[tab].length === 0 ? T(`empty_${tab}`) : T('empty_filtered');
  host.innerHTML = `
    ${tab === 'pii' ? piiAboutHtml() : ''}
    ${toolbarHtml()}
    <div class="card rules-card">
      <tf-table variant="flush" id="rules-table" class="rules-table" empty-message="${escapeAttr(empty)}">${columnsHtml()}</tf-table>
      ${footerHtml(list)}
    </div>`;
  const table = byId('rules-table');
  table.rows = list.map(rowOf);
  table.rowActions = (row, _idx, currentRow) => {
    const wrap = document.createElement('span');
    wrap.className = 'tf-table__row-actions';
    const button = (act, icon) => `
      <tf-button variant="ghost" size="sm" icon="${icon}" data-act="${act}" title="${escapeAttr(T(act))}" aria-label="${escapeAttr(`${T(act)}: ${row.label}`)}"></tf-button>`;
    wrap.innerHTML = button('edit', 'edit') + button('delete', 'trash');
    wrap.addEventListener('click', (e) => {
      e.stopPropagation();
      const act = e.target.closest('[data-act]')?.dataset.act;
      const rule = findRule(state.tab, currentRow().id);
      if (!rule) return;
      if (act === 'edit') openEditor(state.tab, rule);
      if (act === 'delete') deleteRule(state.tab, rule);
    });
    return wrap;
  };
  table.addEventListener('row-click', (e) => {
    const rule = findRule(state.tab, e.detail?.row?.id);
    if (rule) openEditor(state.tab, rule);
  });

  byId('rules-search').addEventListener('search', (e) => {
    state.query = e.detail.value || '';
    redrawRows();
  });
  byId('rules-f-state').addEventListener('change', (e) => { state.activity = e.detail.value; redrawRows(); });
  byId('rules-f-lang')?.addEventListener('change', (e) => { state.language = e.detail.value; redrawRows(); });
  byId('rules-f-type')?.addEventListener('change', (e) => { state.ttsType = e.detail.value; redrawRows(); });
  byId('rules-add').addEventListener('click', () => openEditor(state.tab, null));
  byId('rules-open-flows')?.addEventListener('click', () => Router.navigate('flows'));
}

function redrawRows() {
  const table = byId('rules-table');
  if (!table) return;
  const list = filteredRules();
  table.rows = list.map(rowOf);
  const footer = byId('rules-list')?.querySelector('.rules-footer');
  if (footer) footer.outerHTML = footerHtml(list);
}

async function deleteRule(tab, rule) {
  const ok = await confirmDialog({
    title: T('delete_title'),
    lead: T('delete_lead', { name: ruleLabel(tab, rule) }),
    confirmLabel: T('delete'),
    confirmIcon: 'trash',
    variant: 'danger',
  });
  if (!ok) return;
  await call('rulesDeleteRequest', { set: WIRE_SET[tab], id: rule.id });
  toast(T('deleted'), 'success');
  await loadRules();
  if (state.tab === tab) {
    drawList();
    refreshTesterOutput();
  }
}

// --- testers ------------------------------------------------------------------

function modelOptions(models, selected) {
  if (!models.length) return `<option value="">${escapeHtml(T('no_model'))}</option>`;
  return models.map((m) => `<option value="${escapeAttr(m)}" ${m === selected ? 'selected' : ''}>${escapeHtml(m)}</option>`).join('');
}

function drawTester() {
  const host = byId('rules-tester');
  if (!host) return;
  if (state.tab === 'stt') drawSttTester(host);
  else if (state.tab === 'tts') drawTtsTester(host);
  else drawPiiTester(host);
}

function refreshTesterOutput() {
  if (state.tab === 'stt' && state.stt.raw) previewStt();
  if (state.tab === 'tts') previewText('tts');
  if (state.tab === 'pii') previewText('pii');
}

function drawSttTester(host) {
  const s = state.stt;
  host.innerHTML = `
    <div class="card rules-tester-card">
      <h3 class="rules-tester-title"><svg class="icon"><use href="#i-mic"/></svg>${escapeHtml(T('tester_stt_title'))}</h3>
      <div class="rules-tester-row">
        <tf-select id="rules-stt-model" aria-label="${escapeAttr(T('stt_model'))}" ${state.models.stt.length ? '' : 'disabled'}>${modelOptions(state.models.stt, s.model)}</tf-select>
        <tf-select id="rules-stt-lang" class="rules-lang-select" value="${s.language}" aria-label="${escapeAttr(T('col_language'))}">
          <option value="pl">${escapeHtml(T('lang_pl'))}</option>
          <option value="en">${escapeHtml(T('lang_en'))}</option>
          <option value="*">${escapeHtml(T('lang_auto'))}</option>
        </tf-select>
      </div>
      <div class="rules-wave" id="rules-wave" aria-hidden="true">${'<i></i>'.repeat(15)}</div>
      <tf-button variant="primary" icon="mic" class="rules-mic" id="rules-mic" title="${escapeAttr(T('record_start'))}" aria-label="${escapeAttr(T('record_start'))}" ${state.models.stt.length ? '' : 'disabled'}></tf-button>
      <div class="rules-mic-hint" id="rules-mic-hint">${escapeHtml(T('record_hint_idle'))}</div>
      <div class="rules-upload">
        <tf-file-input id="rules-stt-file" accept="audio/*" variant="icon" icon="upload" label="${escapeAttr(T('upload_file'))}" ${state.models.stt.length ? '' : 'disabled'}></tf-file-input>
        <span>${escapeHtml(T('upload_file'))}</span>
      </div>
      <div id="rules-stt-out"></div>
    </div>`;
  byId('rules-stt-model').addEventListener('change', (e) => { s.model = e.detail.value; });
  byId('rules-stt-lang').addEventListener('change', (e) => {
    s.language = e.detail.value;
    if (s.raw) previewStt();
  });
  byId('rules-mic').addEventListener('click', () => {
    if (state.recorder) stopRecording(true);
    else startRecording();
  });
  byId('rules-stt-file').addEventListener('change', (e) => {
    const file = e.detail?.files?.[0];
    e.target.clear?.();
    if (file) transcribeFile(file);
  });
  drawSttOutput();
}

function drawSttOutput() {
  const out = byId('rules-stt-out');
  if (!out) return;
  const s = state.stt;
  if (s.busy) {
    out.innerHTML = `<div class="rules-busy"><div class="view-loader-spinner"></div>${escapeHtml(T('transcribing'))}</div>`;
    return;
  }
  if (!s.segments) {
    out.innerHTML = state.models.stt.length ? '' : `<div class="rules-note rules-note--warn">${escapeHtml(T('no_stt_model'))}</div>`;
    return;
  }
  const meta = s.meta || {};
  const metaParts = [];
  if (meta.audioMs) metaParts.push(T('meta_audio', { value: fmtMs(meta.audioMs) }));
  if (meta.sttMs != null) metaParts.push(T('meta_stt', { value: fmtMs(meta.sttMs) }));
  if (meta.rulesUs != null) metaParts.push(T('meta_rules', { value: `${(meta.rulesUs / 1000).toFixed(2)} ms` }));
  out.innerHTML = `
    <div class="rules-out">
      <div class="rules-out-label">${escapeHtml(T('raw_label'))}</div>
      <div class="rules-out-text rules-selectable" id="rules-stt-raw">${escapeHtml(s.raw || '-')}</div>
      <div class="rules-sel-bar" id="rules-sel-bar" ${s.selection ? '' : 'hidden'}>
        <span id="rules-sel-text">${escapeHtml(T('selected', { text: s.selection }))}</span>
        <tf-button variant="primary" size="sm" icon="plus" id="rules-sel-add">${escapeHtml(T('add_stt'))}</tf-button>
      </div>
      <div class="rules-sel-hint" ${s.selection ? 'hidden' : ''}>${escapeHtml(T('select_hint'))}</div>
    </div>
    <div class="rules-out rules-out--final">
      <div class="rules-out-label"><svg class="icon"><use href="#i-sparkles"/></svg>${escapeHtml(T('corrected_label'))}</div>
      <div class="rules-out-text">${segmentsHtml('stt', s.segments) || '-'}</div>
      ${hitsHtml('stt', s.segments)}
      ${metaParts.length ? `<div class="rules-meta">${metaParts.map((p) => `<span>${escapeHtml(p)}</span>`).join('')}</div>` : ''}
    </div>`;
  byId('rules-stt-raw').addEventListener('mouseup', onRawSelection);
  byId('rules-stt-raw').addEventListener('keyup', onRawSelection);
  byId('rules-sel-add').addEventListener('click', () => {
    openEditor('stt', null, { heard: s.selection });
  });
}

function onRawSelection() {
  const raw = byId('rules-stt-raw');
  const sel = window.getSelection();
  let text = '';
  if (sel && sel.rangeCount && raw && raw.contains(sel.anchorNode) && raw.contains(sel.focusNode)) {
    text = sel.toString().replace(/\s+/g, ' ').trim();
  }
  state.stt.selection = text;
  const bar = byId('rules-sel-bar');
  const hint = byId('rules-stt-out')?.querySelector('.rules-sel-hint');
  if (bar) {
    bar.hidden = !text;
    byId('rules-sel-text').textContent = T('selected', { text });
  }
  if (hint) hint.hidden = !!text;
}

async function startRecording() {
  const s = state.stt;
  if (!s.model) { toast(T('no_stt_model'), 'error'); return; }
  const chunks = [];
  let total = 0;
  let source;
  try {
    source = await openMicSource({
      onFrame: (frame) => {
        chunks.push(frame);
        total += frame.length;
        drawLevel(rmsOf(frame));
        if (state.recorder && total / state.recorder.rate >= MAX_AUDIO_SEC) stopRecording(true);
      },
    });
  } catch (err) {
    toast(T('mic_denied', { message: err.message }), 'error');
    return;
  }
  const started = Date.now();
  state.recorder = {
    source, chunks, rate: source.frameSampleRate, started,
    timer: setInterval(() => {
      const hint = byId('rules-mic-hint');
      const sec = Math.floor((Date.now() - started) / 1000);
      if (hint) hint.textContent = T('record_hint_rec', { time: `0:${String(sec).padStart(2, '0')}` });
    }, 250),
    total: () => total,
  };
  const mic = byId('rules-mic');
  mic?.classList.add('is-recording');
  mic?.setAttribute('title', T('record_stop'));
  mic?.setAttribute('aria-label', T('record_stop'));
  mic?.setAttribute('icon', 'stop');
  byId('rules-wave')?.classList.add('is-live');
  const hint = byId('rules-mic-hint');
  if (hint) hint.textContent = T('record_hint_rec', { time: '0:00' });
}

function drawLevel(rms) {
  const wave = byId('rules-wave');
  if (!wave) return;
  const bars = wave.children;
  const level = Math.min(1, rms * 12);
  for (let i = 0; i < bars.length; i += 1) {
    const shape = 0.35 + 0.65 * Math.abs(Math.sin((Date.now() / 140) + i * 0.9));
    bars[i].style.height = `${Math.max(3, Math.round(30 * level * shape))}px`;
  }
}

function stopRecording(send) {
  const rec = state.recorder;
  if (!rec) return;
  state.recorder = null;
  clearInterval(rec.timer);
  rec.source.close();
  if (state.disposed || !byId('rules-mic')) return;
  const mic = byId('rules-mic');
  mic.classList.remove('is-recording');
  mic.setAttribute('title', T('record_start'));
  mic.setAttribute('aria-label', T('record_start'));
  mic.setAttribute('icon', 'mic');
  const wave = byId('rules-wave');
  wave?.classList.remove('is-live');
  for (const bar of wave?.children || []) bar.style.height = '';
  const hint = byId('rules-mic-hint');
  if (hint) hint.textContent = T('record_hint_idle');
  if (!send) return;
  const samples = new Float32Array(rec.total());
  let at = 0;
  for (const c of rec.chunks) { samples.set(c, at); at += c.length; }
  if (samples.length < rec.rate * 0.3) { toast(T('too_short'), 'error'); return; }
  transcribe(floatToWav(samples, rec.rate), 'recording.wav');
}

async function transcribeFile(file) {
  let ctx;
  try {
    const Ctx = window.AudioContext || window.webkitAudioContext;
    ctx = new Ctx();
    const decoded = await ctx.decodeAudioData(await file.arrayBuffer());
    const length = Math.min(decoded.length, Math.floor(decoded.sampleRate * MAX_AUDIO_SEC));
    const mono = new Float32Array(length);
    for (let ch = 0; ch < decoded.numberOfChannels; ch += 1) {
      const data = decoded.getChannelData(ch);
      for (let i = 0; i < length; i += 1) mono[i] += data[i] / decoded.numberOfChannels;
    }
    if (decoded.length > length) toast(T('file_trimmed', { seconds: MAX_AUDIO_SEC }), 'info');
    transcribe(floatToWav(mono, decoded.sampleRate), file.name.replace(/\.[^.]+$/, '') + '.wav');
  } catch (err) {
    toast(T('file_unreadable', { message: err.message }), 'error');
  } finally {
    try { ctx?.close(); } catch { /* ignore */ }
  }
}

async function transcribe(wav, filename) {
  const s = state.stt;
  s.busy = true;
  s.selection = '';
  drawSttOutput();
  try {
    const body = await call('rulesSttTestRequest', {
      audio: wav, filename, model: s.model, language: s.language === '*' ? null : s.language,
    }, { timeoutMs: 120000 });
    s.raw = body.raw || '';
    s.segments = body.segments || [];
    s.meta = { audioMs: body.audioMs, sttMs: body.sttMs, rulesUs: body.rulesUs, language: body.language };
  } catch {
    s.segments = s.segments || null;
  } finally {
    s.busy = false;
    if (!state.disposed) drawSttOutput();
  }
}

async function previewStt() {
  const s = state.stt;
  const language = s.meta?.language || (s.language === '*' ? null : s.language);
  const body = await call('rulesPreviewRequest', { set: 'Stt', text: s.raw, language });
  s.segments = body.segments || [];
  if (state.tab === 'stt') drawSttOutput();
}

function drawTtsTester(host) {
  const s = state.tts;
  if (!s.text) s.text = T('tts_sample');
  host.innerHTML = `
    <div class="card rules-tester-card">
      <h3 class="rules-tester-title"><svg class="icon"><use href="#i-speaker"/></svg>${escapeHtml(T('tester_tts_title'))}</h3>
      <tf-textarea id="rules-tts-text" label="${escapeAttr(T('text_label'))}" rows="3" autogrow value="${escapeAttr(s.text)}"></tf-textarea>
      <div class="rules-out rules-out--final">
        <div class="rules-out-label"><svg class="icon"><use href="#i-type"/></svg>${escapeHtml(T('tts_out_label'))}</div>
        <div class="rules-out-text" id="rules-tts-out">-</div>
        <div id="rules-tts-hits"></div>
      </div>
      <div class="rules-tester-row rules-tester-row--play">
        <tf-select id="rules-tts-model" aria-label="${escapeAttr(T('tts_model'))}" ${state.models.tts.length ? '' : 'disabled'}>${modelOptions(state.models.tts, s.model)}</tf-select>
        <tf-input id="rules-tts-voice" class="rules-voice" placeholder="${escapeAttr(T('voice_placeholder'))}" aria-label="${escapeAttr(T('voice'))}" value="${escapeAttr(s.voice)}"></tf-input>
      </div>
      <tf-button variant="primary" icon="play" id="rules-tts-play" full-width ${state.models.tts.length ? '' : 'disabled'}>${escapeHtml(T('play'))}</tf-button>
      <div class="rules-note"><svg class="icon"><use href="#i-info"/></svg><span>${escapeHtml(T('tts_note'))}</span></div>
    </div>`;
  let timer = null;
  byId('rules-tts-text').addEventListener('input', (e) => {
    s.text = e.target.value || '';
    clearTimeout(timer);
    timer = setTimeout(() => previewText('tts'), PREVIEW_DEBOUNCE_MS);
  });
  byId('rules-tts-model').addEventListener('change', (e) => { s.model = e.detail.value; });
  byId('rules-tts-voice').addEventListener('input', (e) => { s.voice = e.target.value || ''; });
  byId('rules-tts-play').addEventListener('click', speak);
  previewText('tts');
}

let speaking = null;

async function speak() {
  const s = state.tts;
  if (!s.text.trim() || !s.model) return;
  const button = byId('rules-tts-play');
  button?.setAttribute('disabled', '');
  try {
    const body = await call('rulesSpeakRequest', { text: s.text, model: s.model, voice: s.voice.trim() }, { timeoutMs: 120000 });
    if (!body?.bytes?.length) return;
    speaking?.pause();
    const url = URL.createObjectURL(new Blob([body.bytes], { type: `audio/${body.format || 'wav'}` }));
    const audio = new Audio(url);
    speaking = audio;
    audio.addEventListener('ended', () => URL.revokeObjectURL(url));
    await audio.play();
  } catch {
    // call() already reported it
  } finally {
    button?.removeAttribute('disabled');
  }
}

function drawPiiTester(host) {
  const s = state.pii;
  if (!s.text) s.text = T('pii_sample');
  host.innerHTML = `
    <div class="card rules-tester-card">
      <h3 class="rules-tester-title"><svg class="icon"><use href="#i-filter"/></svg>${escapeHtml(T('tester_pii_title'))}</h3>
      <tf-textarea id="rules-pii-text" label="${escapeAttr(T('text_label'))}" rows="3" autogrow value="${escapeAttr(s.text)}"></tf-textarea>
      <div class="rules-out rules-out--final">
        <div class="rules-out-label"><svg class="icon"><use href="#i-filter"/></svg>${escapeHtml(T('pii_out_label'))}</div>
        <div class="rules-out-text" id="rules-pii-out">-</div>
        <div id="rules-pii-hits"></div>
      </div>
      <div class="rules-note"><svg class="icon"><use href="#i-info"/></svg><span>${escapeHtml(T('pii_note', { block: getNodeName('pii_filter') }))}</span></div>
    </div>`;
  let timer = null;
  byId('rules-pii-text').addEventListener('input', (e) => {
    s.text = e.target.value || '';
    clearTimeout(timer);
    timer = setTimeout(() => previewText('pii'), PREVIEW_DEBOUNCE_MS);
  });
  previewText('pii');
}

async function previewText(tab) {
  const s = state[tab];
  const text = s.text;
  if (!text.trim()) {
    s.segments = [];
  } else {
    const body = await call('rulesPreviewRequest', { set: WIRE_SET[tab], text, language: null });
    if (s.text !== text) return;
    s.segments = body.segments || [];
  }
  if (state.tab !== tab) return;
  const out = byId(`rules-${tab}-out`);
  const hits = byId(`rules-${tab}-hits`);
  if (out) out.innerHTML = segmentsHtml(tab, s.segments) || '-';
  if (hits) hits.innerHTML = hitsHtml(tab, s.segments);
}

// --- editor window --------------------------------------------------------------

function fieldsHtml(tab, r) {
  const lang = (id) => `
    <tf-select id="${id}" label="${escapeAttr(T('f_language'))}" value="${escapeAttr(r.language)}">
      <option value="pl">${escapeHtml(T('lang_pl'))}</option>
      <option value="en">${escapeHtml(T('lang_en'))}</option>
      <option value="*">${escapeHtml(T('lang_any'))}</option>
    </tf-select>`;
  const mode = (modes) => `
    <div class="rules-field">
      <tf-segmented id="rf-mode" value="${escapeAttr(r.matchMode)}" size="sm" label="${escapeAttr(T('f_match'))}">
        ${modes.map((m) => `<option value="${m}">${escapeHtml(modeLabel(m))}</option>`).join('')}
      </tf-segmented>
      <div class="rules-field-hint" id="rf-mode-hint">${escapeHtml(T(`mode_${r.matchMode}_hint`))}</div>
    </div>`;
  const common = `
    <div class="rules-form-row">
      <tf-input id="rf-priority" type="number" label="${escapeAttr(T('f_priority'))}" hint="${escapeAttr(T('f_priority_hint'))}" value="${escapeAttr(String(r.priority))}"></tf-input>
      <tf-input id="rf-description" label="${escapeAttr(T('f_description'))}" value="${escapeAttr(r.description || '')}"></tf-input>
    </div>
    <tf-checkbox id="rf-active" label="${escapeAttr(T('f_active'))}" ${r.isActive ? 'checked' : ''}></tf-checkbox>`;
  if (tab === 'stt') {
    return `
      <div class="rules-form-row">
        <tf-input id="rf-a" label="${escapeAttr(T('f_heard'))}" hint="${escapeAttr(T('f_heard_hint'))}" value="${escapeAttr(r.heard)}"></tf-input>
        <tf-input id="rf-b" label="${escapeAttr(T('f_correct'))}" hint="${escapeAttr(T('f_correct_hint'))}" value="${escapeAttr(r.replacement)}"></tf-input>
      </div>
      ${mode(MODES.stt)}
      <div class="rules-form-row rules-form-row--center">
        <tf-checkbox id="rf-case" label="${escapeAttr(T('f_case'))}" ${r.caseInsensitive ? 'checked' : ''}></tf-checkbox>
        ${lang('rf-lang')}
      </div>
      ${common}`;
  }
  if (tab === 'tts') {
    return `
      <div class="rules-form-row">
        <tf-input id="rf-a" label="${escapeAttr(T('f_pattern'))}" hint="${escapeAttr(T('f_pattern_hint'))}" value="${escapeAttr(r.pattern)}"></tf-input>
        <tf-input id="rf-b" label="${escapeAttr(T('f_read_as'))}" hint="${escapeAttr(T('f_read_as_hint'))}" value="${escapeAttr(r.replacement)}"></tf-input>
      </div>
      <div class="rules-form-row">
        <tf-select id="rf-type" label="${escapeAttr(T('f_type'))}" value="${escapeAttr(r.ruleType)}">
          ${TTS_TYPES.map((t) => `<option value="${t}">${escapeHtml(T(`type_${t}`))}</option>`).join('')}
        </tf-select>
        ${lang('rf-lang')}
      </div>
      ${mode(MODES.tts)}
      <tf-checkbox id="rf-case" label="${escapeAttr(T('f_case'))}" ${r.caseInsensitive ? 'checked' : ''}></tf-checkbox>
      ${common}`;
  }
  return `
    <div class="rules-form-row">
      <tf-input id="rf-name" label="${escapeAttr(T('f_name'))}" value="${escapeAttr(r.name)}"></tf-input>
      <tf-select id="rf-category" label="${escapeAttr(T('f_category'))}" value="${escapeAttr(PII_CATEGORIES.includes(r.category) ? r.category : 'custom')}">
        ${PII_CATEGORIES.map((c) => `<option value="${c}">${escapeHtml(T(`cat_${c}`))}</option>`).join('')}
      </tf-select>
    </div>
    <tf-input id="rf-a" class="rules-mono-input" label="${escapeAttr(T('f_regex'))}" value="${escapeAttr(r.pattern)}"></tf-input>
    <tf-input id="rf-b" label="${escapeAttr(T('f_replace'))}" hint="${escapeAttr(T('f_replace_hint'))}" value="${escapeAttr(r.replacement)}"></tf-input>
    ${common}`;
}

function readForm(win, tab, base) {
  const v = (id) => win.querySelector(`#${id}`)?.value ?? '';
  const checked = (id) => win.querySelector(`#${id}`)?.hasAttribute('checked') ?? false;
  const priority = parseInt(v('rf-priority'), 10);
  const rule = { ...base, description: v('rf-description').trim(), priority: Number.isFinite(priority) ? priority : 0, isActive: checked('rf-active') };
  if (tab === 'stt') {
    return { ...rule, heard: v('rf-a'), replacement: v('rf-b'), matchMode: v('rf-mode') || 'words', caseInsensitive: checked('rf-case'), language: v('rf-lang') || 'pl' };
  }
  if (tab === 'tts') {
    return { ...rule, pattern: v('rf-a'), replacement: v('rf-b'), ruleType: v('rf-type') || 'phonetic', matchMode: v('rf-mode') || 'words', caseInsensitive: checked('rf-case'), language: v('rf-lang') || 'pl' };
  }
  return { ...rule, name: v('rf-name').trim(), category: v('rf-category') || 'custom', pattern: v('rf-a'), replacement: v('rf-b') };
}

function previewSource(tab) {
  if (tab === 'stt') return state.stt.raw || '';
  return state[tab].text || T(`${tab}_sample`);
}

function openEditor(tab, existing, seed = {}) {
  const base = existing ? { ...existing } : newRule(tab, seed);
  const editing = !!existing;
  const win = document.createElement('tf-window');
  win.setAttribute('title', T(`${editing ? 'dlg_edit' : 'dlg_new'}_${tab}`));
  win.setAttribute('width', '600');
  win.setAttribute('icon', TAB_ICON[tab]);
  const sample = previewSource(tab);
  const previewLabel = tab === 'stt' ? T('f_preview_last') : T('f_preview');
  win.innerHTML = `
    <div class="rules-form">
      ${fieldsHtml(tab, base)}
      <div class="rules-out rules-out--final rules-form-preview">
        <div class="rules-out-label"><svg class="icon"><use href="#i-eye"/></svg>${escapeHtml(previewLabel)}</div>
        <div class="rules-out-text" id="rf-preview">${sample ? '-' : escapeHtml(T('f_preview_none'))}</div>
        <div class="rules-form-error" id="rf-error" hidden></div>
      </div>
    </div>
    <div slot="footer" class="rules-form-footer">
      ${editing ? `<tf-button variant="ghost" tone="critical" icon="trash" id="rf-delete">${escapeHtml(T('delete'))}</tf-button>` : ''}
      <span class="tf-toolbar-spacer"></span>
      <tf-button variant="ghost" id="rf-cancel">${escapeHtml(T('cancel'))}</tf-button>
      <tf-button variant="primary" icon="check" id="rf-save">${escapeHtml(T(tab === 'stt' ? 'save_stt' : 'save'))}</tf-button>
    </div>`;
  const settle = showModalWindow(win, false, () => {});
  const draftId = base.id || 'draft';
  let timer = null;
  let seq = 0;
  const preview = async () => {
    if (!sample) return;
    const rule = readForm(win, tab, base);
    const mine = ++seq;
    let body;
    try {
      body = await ApiBinary.action('rulesPreviewRequest', {
        set: WIRE_SET[tab], text: sample, language: null, draft: wireRule(tab, rule),
      });
    } catch (err) {
      body = { segments: null, error: err.message };
    }
    if (mine !== seq || !win.isConnected) return;
    const out = win.querySelector('#rf-preview');
    const error = win.querySelector('#rf-error');
    if (body.error) {
      error.hidden = false;
      error.textContent = body.error;
    } else {
      error.hidden = true;
    }
    if (body.segments) out.innerHTML = segmentsHtml(tab, body.segments, draftId) || '-';
  };
  const schedule = () => {
    clearTimeout(timer);
    timer = setTimeout(preview, PREVIEW_DEBOUNCE_MS);
  };
  win.addEventListener('input', schedule);
  win.addEventListener('change', (e) => {
    if (e.target.id === 'rf-mode') {
      const hint = win.querySelector('#rf-mode-hint');
      if (hint) hint.textContent = T(`mode_${e.detail.value}_hint`);
    }
    schedule();
  });
  win.querySelector('#rf-cancel').addEventListener('click', () => settle(false));
  win.querySelector('#rf-delete')?.addEventListener('click', async () => {
    settle(false);
    await deleteRule(tab, existing);
  });
  win.querySelector('#rf-save').addEventListener('click', async () => {
    const rule = readForm(win, tab, base);
    try {
      await call('rulesSaveRequest', { set: WIRE_SET[tab], rule: wireRule(tab, rule) });
    } catch {
      return;
    }
    settle(true);
    toast(T('saved'), 'success');
    await loadRules();
    if (state.tab === tab && !state.disposed) {
      drawList();
      refreshTesterOutput();
    }
  });
  preview();
  requestAnimationFrame(() => win.querySelector('#rf-a, #rf-name')?.focus?.());
}

export default RulesScreen;
