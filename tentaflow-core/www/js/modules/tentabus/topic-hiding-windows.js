// ===== File: modules/tentabus/topic-hiding-windows.js - the windows of Ukrywanie danych: add, change and delete a rule =====
//
// One rule is one subject (a person, a group, an addon or everyone) in one
// direction (reading or writing). "Dodaj zasadę" picks the subject from the
// directory and the direction, "Zmień" keeps both and edits the fields,
// "Usuń" asks with what the rule does now. Every window says what will happen
// before it saves (`Co się stanie po zapisaniu`), and the fields are drawn
// like the access rights: the field and its name, one segmented control.
//
// A window opened before somebody else saved the same rule must not overwrite
// it. The request therefore says what the window started from - "no such rule
// yet" for an add, the rule's `updatedAtMs` for a change or a removal - and the server
// refuses it (`bus.field_policy_changed`) when the stored rule is another one,
// in the same transaction as the write. The window then closes with a note
// saying nothing was saved, and the table shows the rules as they are now: a
// window left open on a rule that has moved on would only refuse again.
//
// Fields come from the topic (`source`, see `fieldSource`): a row per known
// field, and below them the typed-in ones - the server keeps only what is
// allowed, so a field the window does not list is hidden too, and the fields
// of a topic nobody listed are typed in as "the ones that stay visible".
// A reading rule can also mask or hash a field ("Zamaskuj", "Zahaszuj", where
// the server's capabilities offer them): a typed-in field then goes into the
// list of what happens to it, and the window says in one place what each
// action does and what it does to a value of this format.

import { escapeHtml, escapeAttr } from '/js/utils.js';
import { showHidden } from '/js/modules/tentabus/hidden-characters.js';
import { T, fmtCount } from '/js/modules/tentabus/format.js';
import { openChangeWindow, openConfirmWindow } from '/js/modules/tentabus/windows.js';
import { schemaFormatLabel } from '/js/modules/tentabus/schemas.js';
import { directoryLoader, pickLabel } from '/js/modules/tentabus/topic-access.js';
import {
  SUBJECT_KINDS, DIRECTIONS, ANY_ID, whoTitle, whoSub, fieldPhrase, ruleFacts, actionOptions, blankForm, formFromRule, serializeForm,
  parseForm, formProblem, typedProblems, readActionList, buildPolicyRequest, ruleImpact, policyKey, closesTopicToKeys, keysClosedWithout, binaryWarnings, staleFields,
} from '/js/modules/tentabus/topic-hiding.js';
import '/js/components/tf-segmented.js';
import '/js/components/tf-select.js';
import '/js/components/tf-searchbox.js';
import '/js/components/tf-tag-input.js';
import '/js/components/tf-alert.js';

/** A list longer than this gets a search box over its rows. */
const SEARCH_FROM = 12;

const typedHint = { hl7v2: 'hiding.extra.hint_hl7', xml: 'hiding.extra.hint_xml', json: 'hiding.extra.hint_json', binary: 'hiding.extra.hint_json' };

// ---------------------------------------------------------------------------
// The fields of a rule
// ---------------------------------------------------------------------------

function sourceNote(source) {
  if (source.mode === 'binary') return T('hiding.source.binary', { name: source.subject, version: source.version ?? '', format: schemaFormatLabel(source.binaryFormat) });
  if (source.xsd && source.mode === 'manual') return T('hiding.source.xsd');
  if (source.complex) return T('hiding.source.complex');
  if (source.mode === 'schema') return T('hiding.source.schema', { name: source.subject, version: source.version });
  if (source.mode === 'dictionary') return T('hiding.source.dictionary');
  return T(source.failed ? 'hiding.source.failed' : 'hiding.source.manual');
}

function rowHtml(field) {
  return `
    <div class="tb-right-row" data-search="${escapeAttr(`${field.name} ${field.label || ''}`.toLocaleLowerCase())}">
      <div class="tb-right-name"><b class="mono">${escapeHtml(showHidden(field.name))}</b>${field.label ? `<span>${escapeHtml(showHidden(field.label))}</span>` : ''}</div>
      <tf-segmented size="md" data-field="${escapeAttr(field.name)}" aria-label="${escapeAttr(showHidden(field.name))}"></tf-segmented>
    </div>`;
}

function fieldsHtml(source) {
  const listed = source.fields.length > 0;
  return `
    <div class="field" data-role="fields-box"${listed ? '' : ' hidden'}>
      <label>${escapeHtml(T('hiding.fields_label'))}</label>
      ${source.fields.length > SEARCH_FROM ? `<tf-searchbox data-role="field-search" debounce="150" placeholder="${escapeAttr(T('hiding.fields_search'))}" aria-label="${escapeAttr(T('hiding.fields_search'))}"></tf-searchbox>` : ''}
      <div class="tb-rights" data-role="rows"></div>
      <div class="muted" data-role="rows-none" hidden>${escapeHtml(T('hiding.fields_none'))}</div>
    </div>
    <div class="muted" data-role="source-note">${escapeHtml(sourceNote(source))}</div>
    <div class="tb-explain-box" data-role="actions-note" hidden></div>
    <tf-alert tone="warning" data-role="binary-warn" title="${escapeAttr(T('hiding.binary.warn_title'))}" message="" hidden></tf-alert>
    <div class="muted" data-role="stale-note" hidden></div>
    <div data-role="extras"></div>
    <div class="muted" data-role="unlisted-note"></div>`;
}

function extraHtml(role, label, hint) {
  return `
    <div class="field">
      <label>${escapeHtml(label)}</label>
      <tf-tag-input dedupe data-role="${role}" aria-label="${escapeAttr(label)}"></tf-tag-input>
      <div class="tb-field-error" role="alert" data-role="${role}-problems" hidden></div>
      <div class="muted">${escapeHtml(hint)}</div>
    </div>`;
}

/**
 * Draws the rows and the typed-in lists of `direction` with the values of
 * `form`; `sync` is called on every change.
 */
function paintFields(win, { direction, form, source, format, fieldActions, stale = [], sync }) {
  const binary = source.mode === 'binary';
  const rows = win.querySelector('[data-role="rows"]');
  rows.innerHTML = source.fields.map(rowHtml).join('');
  const warn = win.querySelector('[data-role="binary-warn"]');
  const paintWarn = () => {
    const actions = Object.create(null);
    for (const seg of rows.querySelectorAll('tf-segmented[data-field]')) actions[seg.getAttribute('data-field')] = seg.value || '';
    const lines = binaryWarnings({ direction, form: { actions }, source });
    warn.setAttribute('message', lines.join(' '));
    warn.hidden = lines.length === 0;
  };
  for (const seg of rows.querySelectorAll('tf-segmented[data-field]')) {
    seg.setOptions(actionOptions(direction, fieldActions, binary), form.actions[seg.getAttribute('data-field')]);
    seg.addEventListener('change', () => { paintWarn(); sync(); });
  }
  paintWarn();
  const staleNote = win.querySelector('[data-role="stale-note"]');
  staleNote.textContent = stale.length ? T('hiding.binary.stale', { fields: stale.map(showHidden).join(', '), n: stale.length }) : '';
  staleNote.hidden = stale.length === 0;
  filterRows(win);
  const listed = source.fields.length > 0;
  const read = direction === 'read';
  const offered = read && !binary ? readActionList(fieldActions) : [];
  const hint = T(typedHint[format]);
  // Every field a rule on a binary topic may name is in the list: nothing is typed in.
  const extras = binary ? [] : [extraHtml('extra-shown', T(`hiding.extra.${read ? 'shown' : 'allowed'}${listed ? '' : '_typed'}`), hint)];
  if (offered.includes('mask')) extras.push(extraHtml('extra-masked', T(`hiding.extra.masked${listed ? '' : '_typed'}`), hint));
  if (offered.includes('hash')) extras.push(extraHtml('extra-hashed', T(`hiding.extra.hashed${listed ? '' : '_typed'}`), hint));
  if (!read && !binary) extras.push(extraHtml('extra-required', T('hiding.extra.required'), hint));
  const host = win.querySelector('[data-role="extras"]');
  host.innerHTML = extras.join('');
  for (const [role, tags] of [['extra-shown', form.extraShown], ['extra-masked', form.extraMasked], ['extra-hashed', form.extraHashed], ['extra-required', form.extraRequired]]) {
    const input = host.querySelector(`[data-role="${role}"]`);
    if (input) input.tags = tags;
  }
  const note = win.querySelector('[data-role="actions-note"]');
  note.innerHTML = binary ? binaryNoteHtml(direction, source) : actionsNoteHtml(offered, format);
  note.hidden = !note.innerHTML;
  const typedChanged = () => {
    markTyped(win, format);
    sync();
  };
  for (const input of host.querySelectorAll('tf-tag-input')) input.addEventListener('change', typedChanged);
  markTyped(win, format);
  // A HL7 writing rule also accepts the unnamed positions of the listed segments.
  const unlisted = direction === 'write' && source.implicit.length ? 'write_hl7' : direction;
  // A pattern that closes itself has no fields outside the list to warn about.
  win.querySelector('[data-role="unlisted-note"]').textContent = listed && !source.complete ? T(`hiding.unlisted.${binary ? `${direction}_binary` : unlisted}`) : '';
}

/**
 * What a rule means on a binary topic, said once above the fields: reading
 * removes a field from the message (it cannot be masked or hashed), and a
 * reader with a rule gets the message encoded under a sub-schema; writing
 * counts a field as set the way the format does (Avro: not the default or null).
 */
export function binaryNoteHtml(direction, source) {
  const lines = direction === 'read'
    ? [
      `<div><b>${escapeHtml(T('hiding.action.hide'))}</b> - ${escapeHtml(T('hiding.binary.hide_means'))}</div>`,
      `<div class="muted">${escapeHtml(T('hiding.binary.mask_hash_off'))}</div>`,
      `<div class="muted">${escapeHtml(T('hiding.binary.read_subschema'))}</div>`,
    ]
    : [`<div>${escapeHtml(T(`hiding.binary.write_${source.binaryFormat}`))}</div>`];
  return lines.join('');
}

/**
 * What "Ukryj", "Zamaskuj" and "Zahaszuj" do, said once above the typed-in
 * lists, with what masking or hashing makes of a value in this format (markup).
 * Only a reading rule has it, and only the actions the server offers: nothing
 * to say while "Ukryj" is all there is.
 */
export function actionsNoteHtml(offered, format) {
  if (!offered.includes('mask') && !offered.includes('hash')) return '';
  const items = offered
    .filter((action) => action !== 'show')
    .map((action) => `<div><b>${escapeHtml(T(`hiding.action.${action}`))}</b> - ${escapeHtml(T(`hiding.legend.${action}`, { example: T('hiding.legend.mask_example') }))}</div>`);
  items.push(`<div class="muted">${escapeHtml(T(`hiding.explain_action.format_${format}`))}</div>`);
  return items.join('');
}

/**
 * Marks each typed-in address the format refuses on its chip and says why
 * right under the field it was typed into - whether or not anyone is chosen
 * yet, so a wrong address is never found only after the rest is filled in.
 */
function markTyped(win, format) {
  for (const input of win.querySelectorAll('tf-tag-input[data-role]')) {
    const problems = typedProblems(format, input.tags);
    input.invalid = problems.map((p) => p.name);
    const note = win.querySelector(`[data-role="${input.getAttribute('data-role')}-problems"]`);
    note.textContent = problems.map((p) => p.text).join(' ');
    note.hidden = problems.length === 0;
  }
}

/** Shows the rows whose name or plain name holds what the field search holds. */
function filterRows(win) {
  const query = String(win.querySelector('[data-role="field-search"]')?.value ?? '').trim().toLocaleLowerCase();
  let shown = 0;
  for (const row of win.querySelectorAll('[data-role="rows"] > .tb-right-row')) {
    const match = !query || row.getAttribute('data-search').includes(query);
    row.hidden = !match;
    if (match) shown += 1;
  }
  const none = win.querySelector('[data-role="rows-none"]');
  if (none) none.hidden = shown > 0;
}

/**
 * The form the window holds now, as the string `serializeForm` makes of it;
 * `hiddenImplicit` = the unnamed positions of a stored rule, which the
 * window has no control for and keeps as they are.
 */
function readSerialized(win, source, hiddenImplicit = []) {
  const actions = Object.create(null);
  for (const seg of win.querySelectorAll('tf-segmented[data-field]')) actions[seg.getAttribute('data-field')] = seg.value || '';
  const tags = (role) => win.querySelector(`[data-role="${role}"]`)?.tags || [];
  return serializeForm({
    actions,
    extraShown: tags('extra-shown'),
    extraMasked: tags('extra-masked'),
    extraHashed: tags('extra-hashed'),
    extraRequired: tags('extra-required'),
    hiddenImplicit,
  }, source);
}

/** Whether the server refused a write because the stored rule is no longer the one the window started from. */
const isPolicyChanged = (err) => /\bbus\.field_policy_changed\b/.test(String(err?.message ?? ''));

/**
 * Sends the rule; a rule that changed meanwhile is not an error of the window
 * but its end: `{ changed: true }` closes it (see `savedNotice`).
 */
async function sendPolicy(ctx, request) {
  try {
    await ctx.setPolicy(request);
    return { changed: false };
  } catch (err) {
    if (isPolicyChanged(err)) return { changed: true };
    throw err;
  }
}

/** The note after the window closed: what the rule does now, or that nothing was saved. */
const savedNotice = (result, title, text) => (result.changed
  ? { tone: 'warning', title: T('hiding.changed_title'), text: T('hiding.changed_text') }
  : { title, text });

// ---------------------------------------------------------------------------
// Dodaj zasadę
// ---------------------------------------------------------------------------

/**
 * "Dodaj zasadę". `ctx` = `{ instanceId, topic, format, source, rules (the
 * stored rows), fieldActions (what the server's capabilities offer),
 * directory({ kind, query }), setPolicy(request),
 * describeError, onSaved(notice), initialSubject? }`; the notice carries a
 * `tone` when it is not a success. `initialSubject` (`{ subjectType,
 * subjectId, label }`) is chosen when the window opens (a journal bridge's key).
 */
export function openHidingAdd(ctx) {
  const { topic, source, format } = ctx;
  const taken = new Set(ctx.rules.map(policyKey));
  const initial = ctx.initialSubject || null;
  const initialValue = initial ? `${initial.subjectType}:${initial.subjectId}` : '';
  let kind = initial ? initial.subjectType : 'group';
  let direction = 'read';
  let query = '';
  let found = { entries: null, truncated: false, error: null };
  const subjectOf = (value) => {
    if (value === `any:${ANY_ID}`) return { subjectType: 'any', subjectId: ANY_ID, label: T('hiding.everyone'), memberCount: null };
    const e = (found.entries || []).find((x) => `${x.subjectType}:${x.subjectId}` === value)
      || (value === initialValue ? initial : null);
    return e ? { subjectType: e.subjectType, subjectId: e.subjectId, label: e.label, memberCount: e.memberCount ?? null } : null;
  };
  const free = (subject) => !taken.has(`${subject.subjectType}:${subject.subjectId}:${direction}`);
  const current = { subject: '', direction: 'read', form: serializeForm(blankForm('read', source), source) };
  const formOf = (d) => parseForm(d.form, source) ?? blankForm(d.direction, source);
  return openChangeWindow({
    title: T('hiding.add.window_title', { topic }),
    icon: 'plus',
    width: 660,
    cls: 'tb-change-window tb-access-window tb-hiding-window',
    current,
    saveLabel: T('hiding.add.save'),
    saveIcon: 'plus',
    fields: () => `
      <div class="field">
        <label>${escapeHtml(T('hiding.add.who'))}</label>
        <tf-segmented size="md" data-role="kind" aria-label="${escapeAttr(T('hiding.add.who'))}"></tf-segmented>
      </div>
      <div class="tb-pick-box" data-role="pick-box">
        <div class="field">
          <label>${escapeHtml(T('hiding.add.search'))}</label>
          <tf-searchbox data-role="query" debounce="250" placeholder="${escapeAttr(T('access.grant.search'))}" aria-label="${escapeAttr(T('hiding.add.search'))}"></tf-searchbox>
        </div>
        <tf-select data-role="subject" label="${escapeAttr(T('access.grant.pick.group'))}"></tf-select>
      </div>
      <div class="muted" data-role="pick-note" aria-live="polite"></div>
      <div class="field">
        <label>${escapeHtml(T('hiding.add.when'))}</label>
        <tf-segmented size="md" data-role="direction" aria-label="${escapeAttr(T('hiding.add.when'))}"></tf-segmented>
      </div>
      ${fieldsHtml(source)}`,
    wire: (w, sync) => {
      const kindSeg = w.querySelector('[data-role="kind"]');
      kindSeg.setOptions(SUBJECT_KINDS.map((k) => ({ value: k, label: T(k === 'any' ? 'hiding.everyone' : `access.kind.${k}`) })), kind);
      const dirSeg = w.querySelector('[data-role="direction"]');
      dirSeg.setOptions(DIRECTIONS.map((d) => ({ value: d, label: T(`hiding.direction.${d}`) })), direction);
      const select = w.querySelector('[data-role="subject"]');
      const note = w.querySelector('[data-role="pick-note"]');
      const pickBox = w.querySelector('[data-role="pick-box"]');
      const search = w.querySelector('[data-role="query"]');
      const paintPick = () => {
        pickBox.hidden = kind === 'any';
        if (kind === 'any') {
          select.setOptions([{ value: `any:${ANY_ID}`, label: T('hiding.everyone') }], `any:${ANY_ID}`);
          note.textContent = free({ subjectType: 'any', subjectId: ANY_ID }) ? T('hiding.add.any_hint') : T('hiding.add.any_taken', { direction: T(`hiding.direction_of.${direction}`) });
          sync();
          return;
        }
        const listed = found.entries ? found.entries.filter((e) => free(e)) : [];
        const preset = initial && kind === initial.subjectType && found.entries && free(initial) ? initial : null;
        const options = preset && !listed.some((e) => `${e.subjectType}:${e.subjectId}` === initialValue) ? [preset, ...listed] : listed;
        select.setAttribute('label', T(`access.grant.pick.${kind}`));
        // Nobody is chosen for the administrator: the first name of a list is not a decision.
        select.setOptions([{ value: '', label: T('hiding.add.choose') }, ...options.map((e) => ({ value: `${e.subjectType}:${e.subjectId}`, label: pickLabel(e) }))], preset ? initialValue : '');
        select.toggleAttribute('disabled', options.length === 0);
        let text;
        if (found.error) text = ctx.describeError(found.error);
        else if (!found.entries) text = T('shell.loading');
        else if (!options.length) text = T(query ? 'access.grant.none_found' : found.entries.length ? 'hiding.add.none_free' : `hiding.add.none_exist.${kind}`);
        else text = T('hiding.add.pick_hint') + (found.truncated ? ` ${T('access.grant.truncated')}` : '');
        note.textContent = text;
        sync();
      };
      const load = directoryLoader({
        fetch: ctx.directory,
        alive: () => w.isConnected,
        apply: (outcome) => {
          found = { entries: outcome.entries || null, truncated: Boolean(outcome.truncated), error: outcome.error || null };
          paintPick();
        },
      });
      const ask = () => {
        found = { entries: null, truncated: false, error: null };
        paintPick();
        if (kind !== 'any') load(kind, query);
      };
      kindSeg.addEventListener('change', () => { kind = kindSeg.value; ask(); });
      search.addEventListener('search', (e) => { query = String(e.detail?.value ?? '').trim(); ask(); });
      select.addEventListener('change', sync);
      w.querySelector('[data-role="field-search"]')?.addEventListener('search', () => filterRows(w));
      dirSeg.addEventListener('change', () => {
        direction = dirSeg.value;
        paintFields(w, { direction, form: blankForm(direction, source), source, format, fieldActions: ctx.fieldActions, sync });
        paintPick();
      });
      paintFields(w, { direction, form: blankForm(direction, source), source, format, fieldActions: ctx.fieldActions, sync });
      ask();
    },
    draft: (w) => ({
      subject: kind === 'any' ? `any:${ANY_ID}` : (found.entries ? (w.querySelector('[data-role="subject"]').value || '') : ''),
      direction,
      form: readSerialized(w, source),
    }),
    problem: (d) => {
      const subject = subjectOf(d.subject);
      if (!subject) return T('hiding.add.pick_first');
      if (!free(subject)) return T(subject.subjectType === 'any' ? 'hiding.add.any_taken' : 'hiding.add.taken', { direction: T(`hiding.direction_of.${d.direction}`) });
      return formProblem({ direction: d.direction, form: formOf(d), source, format });
    },
    impact: (d) => {
      const subject = subjectOf(d.subject);
      const lines = ruleImpact({ who: subject.label, everyone: subject.subjectType === 'any', direction: d.direction, form: formOf(d), current: null, source });
      if (closesTopicToKeys({ rules: ctx.rules, subjectType: subject.subjectType, direction: d.direction })) {
        lines.push(T('hiding.impact.keys_closed', { action: T(`hiding.direction_do.${d.direction}`) }));
      }
      if (subject.subjectType === 'api_key') lines.push(T('hiding.impact.key_only'));
      return lines;
    },
    save: (d) => {
      const subject = subjectOf(d.subject);
      return sendPolicy(ctx, {
        ...buildPolicyRequest({ instanceId: ctx.instanceId, topic, subject, direction: d.direction, form: formOf(d), source }),
        expectAbsent: true,
      });
    },
    describeError: ctx.describeError,
    onSaved: (d, result) => {
      const subject = subjectOf(d.subject);
      ctx.onSaved(savedNotice(
        result,
        T('hiding.add.saved_title'),
        ruleImpact({ who: subject.label, everyone: subject.subjectType === 'any', saved: true, direction: d.direction, form: formOf(d), current: null, source }).join(' '),
      ));
    },
  });
}

// ---------------------------------------------------------------------------
// Zmień
// ---------------------------------------------------------------------------

/** "Zmień" one rule: the subject and the direction fixed, the fields as they are now. `ctx` as `openHidingAdd`'s. */
export function openHidingChange(row, ctx) {
  const { topic, source, format } = ctx;
  const stored = formFromRule(row, source);
  const who = whoTitle(row);
  const everyone = row.subjectType === 'any';
  const current = { form: serializeForm(stored, source) };
  const formOf = (d) => parseForm(d.form, source) ?? stored;
  return openChangeWindow({
    title: T('hiding.change.window_title', { name: who }),
    icon: 'edit',
    width: 660,
    cls: 'tb-change-window tb-access-window tb-hiding-window',
    current,
    fields: () => `
      <div class="field">
        <label>${escapeHtml(T('hiding.add.who'))}</label>
        <div class="tb-explain-box"><b>${escapeHtml(who)}</b><div class="muted">${escapeHtml(whoSub(row))}</div><div class="muted">${escapeHtml(T('hiding.change.fixed'))}</div></div>
      </div>
      <div class="field">
        <label>${escapeHtml(T('hiding.add.when'))}</label>
        <div class="tb-explain-box"><b>${escapeHtml(T(`hiding.direction.${row.direction}`))}</b></div>
      </div>
      ${fieldsHtml(source)}`,
    wire: (w, sync) => {
      paintFields(w, { direction: row.direction, form: stored, source, format, fieldActions: ctx.fieldActions, stale: staleFields(row, source), sync });
      w.querySelector('[data-role="field-search"]')?.addEventListener('search', () => filterRows(w));
    },
    draft: (w) => ({ form: readSerialized(w, source, stored.hiddenImplicit) }),
    problem: (d) => formProblem({ direction: row.direction, form: formOf(d), source, format }),
    impact: (d) => ruleImpact({ who, everyone, direction: row.direction, form: formOf(d), current: stored, source }),
    save: (d) => sendPolicy(ctx, {
      ...buildPolicyRequest({
        instanceId: ctx.instanceId, topic, subject: { subjectType: row.subjectType, subjectId: row.subjectId }, direction: row.direction, form: formOf(d), source,
      }),
      expectedUpdatedAtMs: row.updatedAtMs,
    }),
    describeError: ctx.describeError,
    onSaved: (d, result) => ctx.onSaved(savedNotice(
      result,
      T('hiding.change.saved_title'),
      ruleImpact({ who, everyone, saved: true, direction: row.direction, form: formOf(d), current: stored, source }).join(' '),
    )),
  });
}

// ---------------------------------------------------------------------------
// Usuń
// ---------------------------------------------------------------------------

/** The lead of the delete window names this many fields before it counts the rest. */
const LEAD_FIELDS = 8;

/** The sentence that says what the rule does now. */
export function removeLead(row, source) {
  const who = whoTitle(row);
  const facts = ruleFacts(row, source);
  // A rule written elsewhere can leave out every unnamed position of a segment: name the first few, count the rest.
  const names = (list) => `${list.slice(0, LEAD_FIELDS).map((n) => fieldPhrase(source, n)).join(', ')}${list.length > LEAD_FIELDS ? ` ${T('hiding.and_more', { count: fmtCount(list.length - LEAD_FIELDS), n: list.length - LEAD_FIELDS })}` : ''}`;
  if (row.direction === 'read') {
    const marks = (action) => facts.marks.filter(([, a]) => a === action).map(([n]) => n);
    const changed = ['mask', 'hash'].filter((a) => marks(a).length).map((a) => T(`hiding.remove.part_${a}`, { fields: names(marks(a)) }));
    if (!facts.known) {
      if (!facts.visible.length) return T('hiding.remove.lead_read_nothing', { who });
      return [T('hiding.remove.lead_read_only', { who, fields: facts.visible.map(showHidden).join(', ') }), ...changed].join(' ');
    }
    const acted = [...(facts.hidden.length ? [T('hiding.remove.part_hide', { fields: names(facts.hidden) })] : []), ...changed];
    return acted.length ? T('hiding.remove.lead_read', { who, parts: acted.join(' ') }) : T('hiding.remove.lead_read_none', { who });
  }
  const parts = [];
  if (facts.known && facts.forbidden.length) parts.push(T('hiding.remove.part_forbidden', { fields: names(facts.forbidden) }));
  if (!facts.known) parts.push(facts.visible.length ? T('hiding.remove.part_only', { fields: facts.visible.map(showHidden).join(', ') }) : T('hiding.remove.part_nothing'));
  if (facts.required.length) parts.push(T('hiding.remove.part_required', { fields: names(facts.required) }));
  return T('hiding.remove.lead_write', { who, parts: parts.length ? parts.join('; ') : T('hiding.remove.part_none') });
}

/**
 * What changes for the subject, and for keys, once the rule is gone. Who
 * falls back to what follows the server's order: a person's own rule, then
 * the rules of their groups, then the rule for everyone; a group or an addon
 * has no groups of its own to fall back to.
 */
export function removeImpact(row, source, topic, rules) {
  const who = whoTitle(row);
  const lines = [];
  if (row.subjectType === 'any') {
    lines.push(T(`hiding.remove.impact_any_${row.direction}`, { topic }));
    if (keysClosedWithout(row, rules)) lines.push(T('hiding.remove.impact_keys', { action: T(`hiding.direction_do.${row.direction}`) }));
  } else {
    lines.push(T(`hiding.remove.impact_${row.direction}_${row.subjectType}`, { who, topic }));
  }
  return lines;
}

/** "Usuń" one rule. `ctx` = `{ instanceId, topic, source, rules, deleteRule(request), describeError, onSaved(notice) }`. */
export function openHidingRemove(row, ctx) {
  const { topic, source } = ctx;
  const who = whoTitle(row);
  return openConfirmWindow({
    title: T('hiding.remove.window_title', { name: who }),
    icon: 'trash',
    cls: 'tb-unp-confirm tb-access-window',
    lead: `<div class="tb-explain-box">${escapeHtml(removeLead(row, source))}</div>`,
    impactTitle: T('hiding.remove.impact_title'),
    impact: removeImpact(row, source, topic, ctx.rules),
    button: T('hiding.remove.confirm'),
    buttonIcon: 'trash',
    danger: true,
    run: async () => {
      try {
        await ctx.deleteRule({
          instanceId: ctx.instanceId, topic, subjectType: row.subjectType, subjectId: row.subjectId, direction: row.direction, expectedUpdatedAtMs: row.updatedAtMs,
        });
        return { changed: false };
      } catch (err) {
        if (isPolicyChanged(err)) return { changed: true };
        throw err;
      }
    },
    describeError: ctx.describeError,
    onDone: (result) => ctx.onSaved(savedNotice(
      result,
      T('hiding.remove.saved_title'),
      T('hiding.remove.saved_text', { who, direction: T(`hiding.direction_of.${row.direction}`) }),
    )),
  });
}
