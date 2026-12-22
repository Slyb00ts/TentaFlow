// ===== File: modules/tentabus/topic-journal.js - a topic's "Dziennik w bazie": which journal bridge records it and what it keeps =====
//
// A journal bridge has one route per topic; the card keeps a topic in one
// journal at a time (choosing another one moves it). Content is stored either
// after masking - offered only when the bridge's key has a read rule that
// conceals something (the server's own check, `LogSources`) - or whole, without
// masking, after the administrator types the topic's name.

import { escapeHtml, escapeAttr } from '/js/utils.js';
import { patchHtml, setText, setAttr } from '/js/lib/dom-patch.js';
import { T, fmtRetention, fmtDayTime } from '/js/modules/tentabus/format.js';
import { stateLabel, stateTone } from '/js/modules/tentabus/bridge-model.js';
import '/js/components/tf-toggle.js';
import '/js/components/tf-select.js';
import '/js/components/tf-input.js';
import '/js/components/tf-button.js';
import '/js/components/tf-chip.js';
import '/js/components/tf-alert.js';
import '/js/components/tf-choice-card.js';
import '/js/components/tf-empty-state.js';
import '/js/components/tf-spinner.js';

const J = (key, params) => T(`journal_topic.${key}`, params);
const sprite = (id) => `<svg class="icon" aria-hidden="true"><use href="#i-${id}"/></svg>`;
const KB = 1024;
export const DEFAULT_PAYLOAD_KB = 256;
export const MAX_PAYLOAD_KB = 8 * 1024;

const externalOf = (route) => {
  try {
    return JSON.parse(route?.externalJson || '{}') || {};
  } catch {
    return {};
  }
};

/** The journal bridges that have a route for `topic`, with that route. */
export function journalsOf(sources, details, topic) {
  return sources
    .map((source) => ({ source, detail: details.get(source.bridgeId) }))
    .map(({ source, detail }) => ({ source, detail, route: detail?.config?.routes?.find((r) => r.topic === topic) || null }))
    .filter((e) => e.route);
}

/** What the card shows for the stored route of the chosen bridge: `metadata`, `content_masked` or `content_full`. */
export function storedForm(route, topic) {
  const external = externalOf(route);
  const bytes = Number(external.max_payload_bytes);
  const full = external.store_full_content_topic === topic;
  return {
    on: Boolean(route),
    mode: external.content_mode !== 'content_masked' ? 'metadata' : full ? 'content_full' : 'content_masked',
    maxKb: Number.isFinite(bytes) && bytes > 0 ? String(Math.ceil(bytes / KB)) : String(DEFAULT_PAYLOAD_KB),
    confirmName: full ? topic : '',
  };
}

/** Whether the rule of the bridge's key lets the mode be chosen: whether it can be chosen at all, then whether it is confirmed. */
export const modeOffered = (mode, rule) => mode === 'metadata'
  || (mode === 'content_masked' ? rule === 'ok' : rule === 'needs_rule' || rule === 'conceals_nothing');
export const modeAllowed = (mode, rule, confirmedName, topic) => modeOffered(mode, rule)
  && (mode !== 'content_full' || confirmedName === topic);

/** Whether the pump of a stored route stands still because of the rule: it stores content the rule does not let through. */
export const contentStopped = (mode, rule) => (mode === 'content_masked' && ['needs_rule', 'conceals_nothing', 'key_refused'].includes(rule))
  || (mode === 'content_full' && rule === 'key_refused');

/** The route the form asks for: `external` of a journal route, the other sections of the stored route kept. */
export function journalRoute(form, stored, topic) {
  const external = { content_mode: form.mode === 'metadata' ? 'metadata' : 'content_masked' };
  if (form.mode !== 'metadata') {
    external.max_payload_bytes = Number(form.maxKb) * KB;
    if (form.mode === 'content_full' && form.confirmName === topic) external.store_full_content_topic = topic;
  }
  return {
    routeId: stored?.routeId || '',
    direction: 'out',
    topic,
    enabled: true,
    external,
    mappingJson: stored?.mappingJson || '',
    loopGuardJson: stored?.loopGuardJson || '',
    onRejectJson: stored?.onRejectJson || '',
  };
}

export const validPayloadKb = (text) => /^\d+$/.test(String(text)) && Number(text) >= 1 && Number(text) <= MAX_PAYLOAD_KB;

function skeleton() {
  return `
    <div data-role="notice"></div>
    <div class="section-card">
      <div class="section-card-head"><div class="title">${sprite('database')} ${escapeHtml(T('detail.section.journal'))}</div></div>
      <div class="section-sub">${escapeHtml(J('explain'))}</div>
      <div data-role="state"></div>
      <div data-role="stopped"></div>
      <div class="stack tb-journal-form" data-role="form" hidden>
        <tf-toggle data-role="on" label="${escapeAttr(J('toggle'))}"></tf-toggle>
        <div class="tb-stats-note" data-role="on-note"></div>
        <tf-select data-role="bridge" label="${escapeAttr(J('where'))}"></tf-select>
        <div class="tb-stats-note">${escapeHtml(J('where_note'))}</div>
        <div class="stack" data-role="what">
          <div class="tb-stats-label">${escapeHtml(J('what'))}</div>
          <tf-choice-group data-role="mode" columns="1" aria-label="${escapeAttr(J('what'))}">
            <tf-choice-card value="metadata" icon="list" heading="${escapeAttr(J('metadata'))}" description="${escapeAttr(J('metadata_text'))}"></tf-choice-card>
            <tf-choice-card value="content_masked" icon="shield" heading="${escapeAttr(J('content'))}" description="${escapeAttr(J('content_text'))}" pill="${escapeAttr(J('content_pill'))}" pill-tone="warn"></tf-choice-card>
            <tf-choice-card value="content_full" icon="alert" heading="${escapeAttr(J('full'))}" description="${escapeAttr(J('full_text'))}" pill="${escapeAttr(J('full_pill'))}" pill-tone="warn"></tf-choice-card>
          </tf-choice-group>
          <div class="tb-stats-note" data-role="rule-note"></div>
          <div data-role="rule-action" hidden>
            <tf-button variant="secondary" size="sm" icon="shield" data-go="journal-add-rule">${escapeHtml(J('add_rule'))}</tf-button>
          </div>
          <div class="stack" data-role="confirm" hidden>
            <tf-input data-role="confirmName" label="${escapeAttr(J('confirm_label'))}"></tf-input>
            <div class="tb-stats-note" data-role="confirm-note"></div>
          </div>
          <tf-input data-role="maxKb" type="number" min="1" max="${MAX_PAYLOAD_KB}" label="${escapeAttr(J('max_payload'))}" suffix="KB"></tf-input>
          <div class="tb-stats-note" data-role="max-note"></div>
        </div>
        <div class="tb-stats-note" data-role="key-state"></div>
        <div class="tb-journal-status" data-role="status"></div>
        <tf-alert tone="info" data-role="effect"></tf-alert>
        <div data-role="error"></div>
        <div class="tb-stats-note" data-role="retention"></div>
        <div class="tb-journal-actions">
          <tf-button variant="secondary" icon="list" data-role="open" data-go="journal-open">${escapeHtml(J('open'))}</tf-button>
          <tf-button variant="primary" icon="check" data-role="save">${escapeHtml(T('settings.save'))}</tf-button>
        </div>
      </div>
    </div>`;
}

/**
 * `view.journalData` = `{ sources, details (Map bridgeId → detail), rows (bridge
 * list), error, denied }`; `ctx.go({ kind: 'journal-save', plan })` sends it,
 * `plan = { route, onBridge, removals: [{ bridgeId, routeId }] }`.
 */
export function paintJournalSection(host, view, ctx) {
  if (host.__tbJournalBuilt !== view.topic.name) {
    host.__tbJournalBuilt = view.topic.name;
    host.__tbForm = null;
    patchHtml(host, skeleton());
    wire(host, ctx);
  }
  host.__tbView = view;
  const data = view.journalData || {};
  const q = (role) => host.querySelector(`[data-role="${role}"]`);
  patchHtml(q('notice'), view.notice
    ? `<tf-alert tone="${escapeAttr(view.notice.tone || 'success')}" title="${escapeAttr(view.notice.title)}" message="${escapeAttr(view.notice.text || '')}"></tf-alert>`
    : '');

  const sources = data.sources;
  const ready = sources && sources.every((s) => data.details.has(s.bridgeId));
  let state = '';
  if (data.denied) state = `<tf-empty-state badge icon="lock" title="${escapeAttr(J('denied_title'))}" message="${escapeAttr(J('denied_text'))}"></tf-empty-state>`;
  else if (data.error && !sources) state = `<tf-alert tone="error" message="${escapeAttr(data.error)}"></tf-alert>`;
  else if (!ready) state = `<div class="tb-state"><tf-spinner size="sm"></tf-spinner>${escapeHtml(T('shell.loading'))}</div>`;
  else if (!sources.length) state = `<tf-empty-state badge icon="database" title="${escapeAttr(J('none_title'))}" message="${escapeAttr(J('none_text'))}"><tf-button variant="primary" icon="plus" data-go="journal-add-bridge">${escapeHtml(J('add_bridge'))}</tf-button></tf-empty-state>`;
  patchHtml(q('state'), state);
  q('form').hidden = Boolean(state);
  if (state) { patchHtml(q('stopped'), ''); return; }

  const topic = view.topic.name;
  const used = journalsOf(sources, data.details, topic);
  // The form follows the server until the administrator changes something; a changed bridge or route resets it.
  const signature = sources.map((s) => `${s.bridgeId}:${data.details.get(s.bridgeId).updatedAtMs}:${s.contentRule}:${s.name}`).join('|');
  if (!host.__tbForm || host.__tbSig !== signature) {
    const kept = host.__tbForm?.dirty ? host.__tbForm : null;
    host.__tbSig = signature;
    const bridgeId = kept && sources.some((s) => s.bridgeId === kept.bridgeId) ? kept.bridgeId : (used[0]?.source.bridgeId || sources[0].bridgeId);
    const stored = used.find((e) => e.source.bridgeId === bridgeId);
    host.__tbForm = kept ? { ...kept, bridgeId, picked: kept.picked && bridgeId === kept.bridgeId } : { bridgeId, ...storedForm(stored?.route || used[0]?.route || null, topic), dirty: false };
  }
  paintForm(host);
}

function paintForm(host) {
  const view = host.__tbView;
  const data = view.journalData;
  const form = host.__tbForm;
  const topic = view.topic.name;
  const q = (role) => host.querySelector(`[data-role="${role}"]`);
  const used = journalsOf(data.sources, data.details, topic);
  const source = data.sources.find((s) => s.bridgeId === form.bridgeId);
  const stored = used.find((e) => e.source.bridgeId === form.bridgeId)?.route || null;
  const rule = source.contentRule || 'needs_rule';
  // What the server holds, whatever the form shows.
  const storedBridge = stored ? source : used[0]?.source;
  const kept = stored || used[0]?.route || null;
  const keptRule = storedBridge?.contentRule || 'needs_rule';
  const stopped = Boolean(kept) && contentStopped(storedForm(kept, topic).mode, keptRule);
  q('on').checked = form.on;
  // A stopped route writes no row, so the switch is described as the setting it is.
  setText(q('on-note'), J(!form.on ? 'off_note' : stopped ? 'on_note_stopped' : 'on_note'));
  const select = q('bridge');
  const options = data.sources.map((s) => ({ value: s.bridgeId, label: J('bridge_option', { name: s.name, backend: T(`journal.${s.backend === 'sqlite' ? 'backend_sqlite' : 'backend_postgres'}`) }) }));
  const optionSig = JSON.stringify(options);
  if (select.__tbSig !== optionSig) { select.__tbSig = optionSig; select.setOptions(options, form.bridgeId); }
  else if (select.value !== form.bridgeId) select.value = form.bridgeId;

  q('what').hidden = !form.on;
  const mode = q('mode');
  if (mode.value !== form.mode) mode.value = form.mode;
  for (const value of ['content_masked', 'content_full']) {
    setAttr(mode.querySelector(`tf-choice-card[value="${value}"]`), 'disabled', !modeOffered(value, rule));
  }
  const confirmable = modeOffered('content_full', rule);
  const confirmed = confirmable && form.mode === 'content_full' && form.confirmName === topic;
  const noteKey = form.mode === 'content_full' && rule === 'ok' ? 'full_masked_now' : `rule.${confirmed ? 'confirmed' : rule}`;
  setText(q('rule-note'), J(noteKey, { key: source.name }));
  q('rule-action').hidden = !['needs_rule', 'conceals_nothing', 'key_refused'].includes(rule);
  q('rule-action').querySelector('[data-go]').dataset.bridge = form.bridgeId;
  const confirming = confirmable && form.mode === 'content_full';
  q('confirm').hidden = !confirming;
  setText(q('confirm-note'), confirming ? J('confirm_note', { topic }) : '');
  const nameInput = q('confirmName');
  if (confirming && nameInput.value !== form.confirmName) nameInput.value = form.confirmName;

  const kb = q('maxKb');
  const contentOn = form.mode !== 'metadata';
  setAttr(kb, 'disabled', !contentOn);
  if (kb.value !== form.maxKb) kb.value = form.maxKb;
  setText(q('max-note'), contentOn && !validPayloadKb(form.maxKb) ? J('max_invalid', { max: MAX_PAYLOAD_KB }) : J(contentOn ? 'max_note' : 'max_na'));

  // The stored mode stays on screen with the reason it does not run.
  patchHtml(q('stopped'), stopped
    ? `<tf-alert tone="warning" title="${escapeAttr(J('stopped_title'))}" message="${escapeAttr(J(`stopped.${keptRule}`, { key: storedBridge.name }))}"></tf-alert>`
    : '');
  // The stored route's journal; without one, only a journal the reader picked here.
  q('open').dataset.bridge = kept ? storedBridge.bridgeId : form.picked ? form.bridgeId : '';
  setText(q('key-state'), view.journalData.keySinceMs == null ? T('journal.key_unavailable') : T('journal.key_since', { since: fmtDayTime(view.journalData.keySinceMs, view.nowMs) }));

  const row = (data.rows || []).find((b) => b.bridgeId === form.bridgeId);
  patchHtml(q('status'), row && stored
    ? `<tf-chip size="sm" variant="outline" status="${stateTone(row.state)}" label="${escapeAttr(stateLabel(row.state))}"></tf-chip> <span>${escapeHtml(J('status_of', { name: source.name }))}</span>`
    : '');

  const moving = used.filter((e) => e.source.bridgeId !== form.bridgeId);
  const blocked = form.on && !modeAllowed(form.mode, rule, form.confirmName, topic);
  const effect = !form.on
    ? J(used.length ? 'effect.off' : 'effect.nothing', { name: source.name })
    : [
      J(`effect.${{ metadata: 'metadata', content_masked: 'masked', content_full: 'full' }[form.mode]}`, { name: source.name, topic }),
      moving.length ? J('effect.moved', { names: moving.map((e) => e.source.name).join(', ') }) : '',
      J('effect.audit'),
    ].filter(Boolean).join(' ');
  q('effect').hidden = blocked;
  setAttr(q('effect'), 'title', J('effect.title'));
  setAttr(q('effect'), 'message', effect);
  setText(q('retention'), J('retention', { time: fmtRetention(view.topic.retentionMs), name: source.name }));
  patchHtml(q('error'), host.__tbError ? `<tf-alert tone="error" message="${escapeAttr(host.__tbError)}"></tf-alert>` : '');

  const unchanged = form.on ? sameAsStored(form, stored, topic) && !moving.length : !used.length;
  const invalid = blocked || (form.on && form.mode !== 'metadata' && !validPayloadKb(form.maxKb));
  setAttr(q('save'), 'disabled', unchanged || invalid || Boolean(host.__tbSaving));
}

function sameAsStored(form, stored, topic) {
  if (!stored) return false;
  return JSON.stringify(journalRoute(form, stored, topic).external) === JSON.stringify(journalRoute(storedForm(stored, topic), stored, topic).external);
}

function wire(host, ctx) {
  const q = (role) => host.querySelector(`[data-role="${role}"]`);
  const changed = (patch) => {
    Object.assign(host.__tbForm, patch, { dirty: true });
    host.__tbError = null;
    paintForm(host);
  };
  q('on').addEventListener('change', (e) => changed({ on: Boolean(e.detail?.checked ?? q('on').checked) }));
  q('bridge').addEventListener('change', (e) => {
    const view = host.__tbView;
    const bridgeId = e.detail?.value;
    const route = journalsOf(view.journalData.sources, view.journalData.details, view.topic.name).find((x) => x.source.bridgeId === bridgeId)?.route || null;
    changed({ bridgeId, picked: true, ...(route ? storedForm(route, view.topic.name) : { confirmName: '' }) });
  });
  q('mode').addEventListener('change', (e) => changed({ mode: e.detail?.value }));
  q('confirmName').addEventListener('input', () => changed({ confirmName: q('confirmName').value }));
  q('maxKb').addEventListener('input', () => changed({ maxKb: q('maxKb').value }));
  q('save').addEventListener('click', async () => {
    const view = host.__tbView;
    const form = host.__tbForm;
    const topic = view.topic.name;
    const data = view.journalData;
    const used = journalsOf(data.sources, data.details, topic);
    const stored = used.find((e) => e.source.bridgeId === form.bridgeId)?.route || null;
    const plan = {
      set: form.on ? { bridgeId: form.bridgeId, route: journalRoute(form, stored, topic) } : null,
      removals: used.filter((e) => !form.on || e.source.bridgeId !== form.bridgeId).map((e) => ({ bridgeId: e.source.bridgeId, routeId: e.route.routeId })),
    };
    host.__tbSaving = true;
    host.__tbError = null;
    paintForm(host);
    const error = await ctx.save(plan);
    host.__tbSaving = false;
    if (error) host.__tbError = error;
    else form.dirty = false;
    host.__tbSig = null;
    paintJournalSection(host, host.__tbView, ctx);
  });
}
