// ===== File: modules/tentabus/hiding-preview.js - "Podgląd, jak widzi…": a real message as one subject would read it =====
//
// The administrator picks who (a person, a group, an addon or "Wszyscy") and
// which message (partition and number; it opens on the newest message of the
// busiest partition), and the server answers with the record after that
// subject's reading rule (`FieldPolicyPreviewRequest`) and what the rule did
// to each field. Every preview is written to the audit log, and the window
// says so before anyone asks.
//
// A field the rule masks (the last 3 characters behind asterisks) or hashes
// (a keyed hash of the value) is marked in the list of what the rules did and,
// in a JSON or HL7 message, in the text itself, so a changed value is never
// taken for the real one.
//
// The server applies the subject's rule on top of the administrator's own, so
// it never shows more than the administrator can read. When the
// administrator's own rule hides fields the subject would see, the answer says
// so (`limitedByCaller`) and the window explains it instead of presenting a
// narrower message as the subject's view.

import { escapeHtml, escapeAttr } from '/js/utils.js';
import { T, fmtCount, fmtWhen } from '/js/modules/tentabus/format.js';
import { windowEl } from '/js/modules/tentabus/windows.js';
import { bytesToPreviewText } from '/js/modules/tentabus/payload.js';
import { payloadHtml as bodyHtml } from '/js/modules/tentabus/payload-view.js';
import { recordSchemaHtml, wireRecordSchema } from '/js/modules/tentabus/record-schema.js';
import { pickPartition, newestOffset, rangeText } from '/js/modules/tentabus/message-preview.js';
import { directoryLoader, pickLabel } from '/js/modules/tentabus/topic-access.js';
import { SUBJECT_KINDS, ANY_ID, fieldLabel, compareFieldNames } from '/js/modules/tentabus/topic-hiding.js';
import { showHidden } from '/js/modules/tentabus/hidden-characters.js';
import '/js/components/tf-button.js';
import '/js/components/tf-input.js';
import '/js/components/tf-select.js';
import '/js/components/tf-searchbox.js';
import '/js/components/tf-segmented.js';
import '/js/components/tf-spinner.js';
import '/js/components/tf-alert.js';

const sprite = (id) => `<svg class="icon" aria-hidden="true"><use href="#i-${id}"/></svg>`;

const PAYLOAD_BYTES = 4096;

/** "grupa Księgowość", "addon Asystent lekarza", "wszyscy" - the subject as the sentences name it (one template per kind, so every language declines it its own way). */
export function whoPhrase(subject) {
  if (subject.subjectType === 'any') return T('hiding.preview.who_any');
  return T(`hiding.preview.who_${subject.subjectType}`, { name: subject.label });
}

/** The top-level names of a JSON record, none for anything else. */
function recordFields(bytes, cut) {
  try {
    const value = JSON.parse(bytesToPreviewText(bytes, PAYLOAD_BYTES, cut));
    return value && typeof value === 'object' && !Array.isArray(value) ? Object.keys(value) : [];
  } catch {
    return [];
  }
}

/**
 * The known fields of a pattern-checked topic that are neither in the record
 * nor named by the answer. When the administrator's own rule narrows the
 * preview they are gone from the record without a trace; a field the message
 * never had looks the same, so the sentence only says they are not in this
 * preview and why that can be (never that the message has them).
 */
export function missingFields({ resp, source }) {
  if (source?.mode !== 'schema') return [];
  const seen = new Set([...recordFields(resp.record.payloadPreview, Boolean(resp.record.truncated)), ...(resp.applied || []).map((a) => a.field)]);
  return source.fields.map((f) => f.name).filter((n) => !seen.has(n));
}

/**
 * The record as text for the window: JSON indented, anything else with its
 * line breaks made plain (an HL7 message separates segments by CR).
 */
export function displayPayload(bytes, cut = false) {
  const text = bytesToPreviewText(bytes, PAYLOAD_BYTES, cut);
  try {
    return JSON.stringify(JSON.parse(text), null, 2);
  } catch {
    return text.replace(/\r\n?|\n/g, '\n');
  }
}

const MARKED = new Set(['mask', 'hash']);
const ACTION_TONE = { show: 'ok', hide: 'warn', mask: 'info', hash: 'accent' };
const ACTION_LABEL = { show: 'shown', hide: 'hidden', mask: 'masked', hash: 'hashed' };

/**
 * The record as markup with the value of every masked or hashed field
 * wrapped in `<mark class="tb-marked" data-action=…>`: the whole line of a
 * top-level JSON key, the field of an HL7 segment (by its address, `MSH`
 * counted from its separator). Other formats, and text the server cut, come
 * out unmarked.
 */
export function payloadHtml(bytes, cut, applied, format) {
  const text = displayPayload(bytes, cut);
  const marked = new Map((applied || []).filter((a) => MARKED.has(a.action)).map((a) => [a.field, a.action]));
  const plain = escapeHtml(text);
  if (!marked.size) return plain;
  // The colour is not the only sign: the text says what happened (read out by a screen reader, and shown after the value).
  const mark = (action, html) => {
    const label = T(`hiding.preview.${ACTION_LABEL[action]}`);
    return `<mark class="tb-marked" data-action="${escapeAttr(action)}" data-label="${escapeAttr(label)}" title="${escapeAttr(label)}" aria-label="${escapeAttr(label)}">${html}</mark>`;
  };
  if (format === 'json') {
    return text.split('\n').map((line) => {
      const m = /^ {2}("(?:[^"\\]|\\.)*"):/.exec(line);
      let key = null;
      try { key = m ? JSON.parse(m[1]) : null; } catch { key = null; }
      return key != null && marked.has(key) ? mark(marked.get(key), escapeHtml(line)) : escapeHtml(line);
    }).join('\n');
  }
  if (format === 'hl7v2') {
    return text.split('\n').map((line) => {
      const parts = line.split('|');
      const segment = parts[0];
      parts.forEach((part, i) => {
        const number = segment === 'MSH' ? i + 1 : i;
        const action = i > 0 ? marked.get(`${segment}-${number}`) : null;
        parts[i] = action ? mark(action, escapeHtml(part)) : escapeHtml(part);
      });
      return parts.join('|');
    }).join('\n');
  }
  return plain;
}

/**
 * The answer of one preview as markup. `resp` = `{ record, applied,
 * limitedByCaller }`, `subject` = `{ subjectType, label }`, `source` as in
 * `fieldSource` (names the fields), `format` = `json` / `xml` / `hl7v2` /
 * `binary` (the body is shown as bytes, with the schema it was encoded under
 * on request: `withSchema`). The
 * fields the rules hid, masked or hashed are named and counted; a limit set
 * by the administrator's own rule is explained.
 */
export function previewResultHtml({ resp, subject, source, format = 'json', withSchema = false, nowMs = Date.now() }) {
  const { record, applied } = resp;
  const named = (action) => (applied || []).filter((a) => a.action === action).map((a) => a.field).sort(compareFieldNames);
  const title = T('hiding.preview.record_title', { number: fmtCount(record.offset), partition: fmtCount(record.partition), when: fmtWhen(record.timestampMs, nowMs) });
  // Only what the rules did is listed: a message of an HL7 dictionary has dozens of fields, and the few that changed would be lost among those that did not.
  const changedRows = (applied || []).filter((a) => a.action !== 'show').sort((a, b) => compareFieldNames(a.field, b.field));
  const unchanged = (applied || []).length - changedRows.length;
  const rows = changedRows.map((a) => {
    const label = source ? fieldLabel(source, a.field) : '';
    return `<div class="tb-right-row" data-field-action="${escapeAttr(a.action)}">
      <div class="tb-right-name"><b class="mono">${escapeHtml(showHidden(a.field))}</b>${label ? `<span>${escapeHtml(showHidden(label))}</span>` : ''}</div>
      <span class="tf-chip tf-chip--outline ${ACTION_TONE[a.action] ?? 'ok'}">${escapeHtml(T(`hiding.preview.${ACTION_LABEL[a.action] ?? 'shown'}`))}</span>
    </div>`;
  }).join('');
  const missing = resp.limitedByCaller ? missingFields({ resp, source }) : [];
  const limitedText = [
    T('hiding.preview.limited_text', { who: whoPhrase(subject) }),
    missing.length ? T('hiding.preview.limited_missing', { fields: missing.map(showHidden).join(', ') }) : '',
  ].filter(Boolean).join(' ');
  // Fields the administrator's own rule already took out of the record are not in `applied` at all.
  const changes = ['hide', 'mask', 'hash']
    .map((action) => [action, named(action)])
    .filter(([, fields]) => fields.length)
    .map(([action, fields]) => T(`hiding.preview.summary_${action}`, { count: fmtCount(fields.length), n: fields.length, fields: fields.map(showHidden).join(', ') }));
  const summary = [
    ...(changes.length ? changes : [T('hiding.preview.summary_none')]),
    resp.limitedByCaller ? T('hiding.preview.summary_limited') : '',
  ].filter(Boolean).join(' ');
  return `
    ${resp.hashKeyMissing ? `<tf-alert tone="warning" data-role="key-missing" title="${escapeAttr(T('hiding.preview.key_missing_title'))}" message="${escapeAttr(T('hiding.preview.key_missing_text'))}"></tf-alert>` : ''}
    ${resp.limitedByCaller ? `<tf-alert tone="warning" data-role="limited" title="${escapeAttr(T('hiding.preview.limited_title'))}" message="${escapeAttr(limitedText)}"></tf-alert>` : ''}
    <div class="tb-preview-record">
      <div class="tb-preview-record-head"><span>${escapeHtml(T('hiding.preview.sees', { who: whoPhrase(subject) }))}</span> <span class="muted">${escapeHtml(title)}</span></div>
      ${format === 'binary'
    ? `<div class="muted" data-role="binary-note">${escapeHtml(T('hiding.preview.binary_note'))}</div>${bodyHtml(record.payloadPreview, { textBytes: PAYLOAD_BYTES, emptyText: T('topics.preview.payload_empty'), role: 'payload', truncated: Boolean(record.truncated) })}${withSchema ? recordSchemaHtml(record, { empty: !record.payloadPreview?.length, binary: true }) : ''}`
    : `<pre class="tb-payload" data-role="payload">${payloadHtml(record.payloadPreview, Boolean(record.truncated), applied, format) || escapeHtml(T('topics.preview.payload_empty'))}</pre>`}
    </div>
    <div class="field">
      <label>${escapeHtml(T('hiding.preview.rules_title'))}</label>
      <div class="muted" data-role="summary">${escapeHtml(summary)}</div>
      ${rows ? `<div class="tb-rights" data-role="applied">${rows}</div>` : ''}
      ${unchanged > 0 ? `<div class="muted" data-role="unchanged">${escapeHtml(T('hiding.preview.unchanged', { count: fmtCount(unchanged) }))}</div>` : ''}
    </div>`;
}

/**
 * Opens the window. `ctx` = `{ instanceId, topic, partitionCount, source,
 * format (`json` / `xml` / `hl7v2` / `binary`), directory({ kind, query }), loadPartitions(), preview(request),
 * loadRecordSchema(topic, schemaRefId) (optional),
 * describeError }`; `loadPartitions` may reject (the window then starts on
 * partition 0 without a number).
 */
export function openHidingPreview(ctx) {
  const { topic, source } = ctx;
  // `ctx.initialSubject` ({ subjectType, subjectId, label }) opens the window on that subject, e.g. a bridge's key.
  const pinned = ctx.initialSubject || null;
  const state = { kind: pinned ? pinned.subjectType : 'group', pinned, query: '', found: { entries: null, truncated: false, error: null }, partitions: new Map(), partition: 0, offset: '', chosen: false, turn: 0 };
  const win = windowEl({ title: T('hiding.preview.window_title', { topic }), icon: 'eye', width: 760, cls: 'tb-hiding-preview tb-access-window' });
  win.innerHTML = `
    <div slot="body" class="stack">
      <div class="tb-audit-banner">${sprite('shield')}<span><b>${escapeHtml(T('hiding.preview.audit_title'))}</b> ${escapeHtml(T('hiding.preview.audit_text'))}</span></div>
      <div class="field">
        <label>${escapeHtml(T('hiding.preview.who'))}</label>
        <tf-segmented size="md" data-role="kind" aria-label="${escapeAttr(T('hiding.preview.who'))}"></tf-segmented>
      </div>
      <div class="tb-pick-box" data-role="pick-box">
        <div class="field">
          <label>${escapeHtml(T('hiding.add.search'))}</label>
          <tf-searchbox data-role="query" debounce="250" placeholder="${escapeAttr(T('access.grant.search'))}" aria-label="${escapeAttr(T('hiding.add.search'))}"></tf-searchbox>
        </div>
        <tf-select data-role="subject" label="${escapeAttr(T('access.grant.pick.group'))}"></tf-select>
      </div>
      <div class="muted" data-role="pick-note" aria-live="polite"></div>
      <div class="tb-preview-controls">
        <tf-select data-role="partition" label="${escapeAttr(T('topics.preview.partition_label'))}"></tf-select>
        <tf-input data-role="offset" type="number" inputmode="numeric" min="0" label="${escapeAttr(T('hiding.preview.number_label'))}"></tf-input>
        <div class="tb-preview-range"><div class="k">${escapeHtml(T('topics.preview.range_label'))}</div><div class="v" data-role="range">-</div></div>
      </div>
      <div data-role="result" aria-live="polite"></div>
      <div class="tb-window-error" role="alert" data-role="error" hidden>${sprite('alert')}<div data-role="error-text"></div></div>
    </div>
    <div slot="footer">
      <tf-button variant="ghost" data-act="close">${escapeHtml(T('topics.preview.close'))}</tf-button>
      <tf-button variant="primary" icon="eye" data-act="show" disabled>${escapeHtml(T('hiding.preview.show'))}</tf-button>
    </div>`;
  document.body.appendChild(win);
  if (ctx.loadRecordSchema) {
    wireRecordSchema(win.querySelector('[data-role="result"]'), { load: (id) => ctx.loadRecordSchema(topic, id), describeError: ctx.describeError });
  }
  const $ = (role) => win.querySelector(`[data-role="${role}"]`);
  const kindSeg = $('kind');
  const select = $('subject');
  const note = $('pick-note');
  const offsetInput = $('offset');
  const showBtn = win.querySelector('[data-act="show"]');
  let busy = false;

  const subjectOf = () => {
    if (state.kind === 'any') return { subjectType: 'any', subjectId: ANY_ID, label: T('hiding.everyone') };
    const value = select.value;
    const e = [...(state.found.entries || []), ...(state.pinned ? [state.pinned] : [])].find((x) => `${x.subjectType}:${x.subjectId}` === value);
    return e ? { subjectType: e.subjectType, subjectId: e.subjectId, label: e.label } : null;
  };
  const offsetValue = () => {
    const raw = String(offsetInput.value ?? '').trim();
    return /^\d+$/.test(raw) ? Number(raw) : null;
  };
  // An answer belongs to the subject and message it was asked for: when either
  // changes it goes, and an answer still on its way is dropped.
  const dropResult = () => {
    state.turn += 1;
    $('result').innerHTML = '';
    $('error').hidden = true;
  };
  const syncButton = () => showBtn.toggleAttribute('disabled', busy || !subjectOf() || offsetValue() == null);

  const paintPick = () => {
    $('pick-box').hidden = state.kind === 'any';
    if (state.kind === 'any') {
      note.textContent = T('hiding.preview.any_hint');
      syncButton();
      return;
    }
    const options = state.found.entries || [];
    const pin = state.pinned && state.pinned.subjectType === state.kind ? state.pinned : null;
    const listed = pin && !options.some((e) => e.subjectType === pin.subjectType && e.subjectId === pin.subjectId) ? [pin, ...options] : options;
    select.setAttribute('label', T(`access.grant.pick.${state.kind}`));
    select.setOptions([{ value: '', label: T('hiding.add.choose') }, ...listed.map((e) => ({ value: `${e.subjectType}:${e.subjectId}`, label: pickLabel(e) }))], pin ? `${pin.subjectType}:${pin.subjectId}` : '');
    select.toggleAttribute('disabled', listed.length === 0);
    if (state.found.error) note.textContent = ctx.describeError(state.found.error);
    else if (!state.found.entries && !pin) note.textContent = T('shell.loading');
    else if (!listed.length) note.textContent = T(state.query ? 'access.grant.none_found' : `hiding.preview.none.${state.kind}`);
    else note.textContent = state.found.truncated ? T('access.grant.truncated') : '';
    syncButton();
  };
  const load = directoryLoader({
    fetch: ctx.directory,
    alive: () => win.isConnected,
    apply: (outcome) => {
      state.found = { entries: outcome.entries || null, truncated: Boolean(outcome.truncated), error: outcome.error || null };
      paintPick();
    },
  });
  const ask = () => {
    state.found = { entries: null, truncated: false, error: null };
    paintPick();
    if (state.kind !== 'any') load(state.kind, state.query);
  };

  kindSeg.setOptions(SUBJECT_KINDS.map((k) => ({ value: k, label: T(k === 'any' ? 'hiding.everyone' : `access.kind.${k}`) })), state.kind);
  kindSeg.addEventListener('change', () => { state.kind = kindSeg.value; state.pinned = null; dropResult(); ask(); });
  $('query').addEventListener('search', (e) => { state.query = String(e.detail?.value ?? '').trim(); state.pinned = null; dropResult(); ask(); });
  select.addEventListener('change', () => { dropResult(); syncButton(); });

  const count = Math.max(1, Number(ctx.partitionCount) || 1);
  const partitionSelect = $('partition');
  partitionSelect.setOptions(Array.from({ length: count }, (_, i) => ({ value: String(i), label: T('topics.preview.partition_n', { n: i }) })), '0');
  const paintRange = () => { $('range').textContent = rangeText(state.partitions.get(state.partition)); };
  partitionSelect.addEventListener('change', (e) => {
    state.chosen = true;
    dropResult();
    state.partition = Number(e.detail.value) || 0;
    const newest = newestOffset(state.partitions.get(state.partition));
    offsetInput.value = newest == null ? '' : String(newest);
    paintRange();
    syncButton();
  });
  offsetInput.addEventListener('input', () => { state.chosen = true; dropResult(); syncButton(); });
  offsetInput.addEventListener('change', () => { dropResult(); syncButton(); });

  const show = async () => {
    const subject = subjectOf();
    const offset = offsetValue();
    if (!subject || offset == null || busy) return;
    busy = true;
    syncButton();
    const turn = ++state.turn;
    $('error').hidden = true;
    $('result').innerHTML = `<div class="tb-state"><tf-spinner size="sm"></tf-spinner>${escapeHtml(T('shell.loading'))}</div>`;
    try {
      const resp = await ctx.preview({ instanceId: ctx.instanceId, topic, partition: state.partition, offset, subjectType: subject.subjectType, subjectId: subject.subjectId });
      if (turn === state.turn && win.isConnected) $('result').innerHTML = previewResultHtml({ resp, subject, source, format: ctx.format, withSchema: Boolean(ctx.loadRecordSchema) });
    } catch (err) {
      if (turn === state.turn && win.isConnected) {
        $('result').innerHTML = '';
        $('error').querySelector('[data-role="error-text"]').textContent = ctx.describeError(err);
        $('error').hidden = false;
      }
    }
    busy = false;
    if (win.isConnected) syncButton();
  };
  win.addEventListener('click', (e) => {
    const btn = e.target.closest('[data-act]');
    if (!btn || btn.hasAttribute('disabled')) return;
    if (btn.dataset.act === 'close') win.close(true);
    else if (btn.dataset.act === 'show') show();
  });

  paintRange();
  ask();
  Promise.resolve()
    .then(() => ctx.loadPartitions?.())
    .then((parts) => {
      for (const p of parts || []) state.partitions.set(Number(p.partition), p);
      if (!state.chosen) {
        state.partition = pickPartition(parts);
        partitionSelect.value = String(state.partition);
        const newest = newestOffset(state.partitions.get(state.partition));
        offsetInput.value = newest == null ? '' : String(newest);
      }
    }, () => {})
    .then(() => {
      if (!win.isConnected) return;
      paintRange();
      syncButton();
    });
  return win;
}
