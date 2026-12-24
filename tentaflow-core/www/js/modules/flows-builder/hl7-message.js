// ===== File: flows-builder/hl7-message.js - The form of the "HL7 message" block: read, change, make or split messages of a hospital. =====
//
// The places people need most are offered by what they hold ("Patient number");
// any other is typed by its number (`PID-5.1`). A chosen place brings a name for
// the flow with it, and a place to be written brings the expression that reads
// the field of that name, so what one block read another can write as it is.

import { I18n } from '/js/i18n.js';
import { escapeAttr, escapeHtml } from '/js/utils.js';
import { fieldName } from './combine-fields.js';
import { celPath } from './message-fields.js';
import '/js/components/tf-button.js';
import '/js/components/tf-combobox.js';
import '/js/components/tf-input.js';
import '/js/components/tf-select.js';
import '/js/components/tf-toggle.js';

const t = (key, vars) => I18n.t(`hl7_message.${key}`, vars);

export const NODE_TYPE = 'hl7_message';
/** Settings its card leaves out: they are lists only the form can show. */
export const HL7_UNREAD = ['fields', 'lists', 'pass', 'set', 'add', 'remove', 'version', 'check'];

const ACTIONS = ['read', 'change', 'create', 'split'];
const VERSIONS = ['2.5.1', '2.6', '2.7'];
const KINDS = ['ADT^A01', 'ADT^A03', 'ADT^A04', 'ADT^A08', 'OML^O21', 'ORM^O01', 'ORU^R01', 'SIU^S12', 'MDM^T02'];
const PLACES = {
  MSH: ['3', '4', '5', '6', '7', '9.1', '9.2', '10'],
  PID: ['3.1', '5.1', '5.2', '7', '8', '11.1', '11.3', '11.5', '13.1'],
  PV1: ['2', '3.1', '3.3', '7.2', '19.1', '44', '45'],
  ORC: ['1', '2.1', '3.1'],
  OBR: ['4.1', '4.2', '7', '25'],
  OBX: ['2', '3.1', '3.2', '5', '6.1', '7', '8', '11', '14'],
  AL1: ['2.1', '3.1', '3.2', '4.1', '5'],
  DG1: ['3.1', '3.2', '6'],
  NK1: ['2.1', '2.2', '3.1', '5.1'],
  NTE: ['3'],
};
// Segments a message has many of: read and written as a list.
const REPEATED = ['OBX', 'AL1', 'DG1', 'OBR', 'NK1', 'NTE'];
const ONCE = ['MSH', 'PID', 'PV1', 'ORC', 'OBR'];
// Not data of the flow but what the standard asks for: the value is a text, the result is final.
const FIXED = { 'OBX-2': "'ST'", 'OBX-11': "'F'" };

const SEGMENT = /^[A-Z][A-Z0-9]{2}$/;
const PLACE = /^([A-Z][A-Z0-9]{2})(\[(\d+|\*)\])?-\d+(\[(\d+|\*)\])?(\.\d+(\.\d+)?)?$/;

const known = (place) => PLACES[place.slice(0, 3)]?.includes(place.slice(4));
// A dot in a key would be read as a step deeper.
const placeText = (place) => t(`places.${place.replace(/[-.]/g, '_')}`);
const placeLabel = (place) => (known(place) ? `${placeText(place)} (${place})` : place);
const segmentLabel = (segment) => (REPEATED.includes(segment) ? `${t(`lists.${segment}`)} (${segment})` : segment);
const kindLabel = (kind) => (KINDS.includes(kind) ? `${t(`kinds.${kind.replace('^', '_')}`)} (${kind})` : kind);

const nameOf = (place, taken = new Set()) => fieldName(known(place) ? placeText(place) : place, taken);
/** What to write to a place: the field a block that reads it would give, of the message or of one `item` of a list. */
const valueOf = (place, from) => FIXED[place] ?? celPath([from, nameOf(place)]);

const input = (path, value, attrs) => `<tf-input data-hl7="${path}" value="${escapeAttr(value ?? '')}" ${attrs}></tf-input>`;
const field = (html) => `<div class="fb-field">${html}</div>`;
const note = (text) => `<div class="fb-field-hint">${escapeHtml(text)}</div>`;
const problem = (text) => `<div class="fb-field-hint fb-map-warn" role="alert" ${text ? '' : 'hidden'}>${escapeHtml(text)}</div>`;
const select = (path, label, value, options) => field(`<tf-select data-hl7="${path}" label="${escapeAttr(label)}" value="${escapeAttr(value)}" wrap-selected>
  ${options.map(([id, name]) => `<option value="${escapeAttr(id)}" ${id === value ? 'selected' : ''}>${escapeHtml(name)}</option>`).join('')}</tf-select>`);
const picker = (path, text, attrs) => `<tf-combobox free-input keep-typed data-hl7="${path}" value="${escapeAttr(text)}" ${attrs}></tf-combobox>`;
const act = (name, label, icon, attrs = '') => `<tf-button variant="ghost" size="sm" icon="${icon}" data-act="${name}" ${attrs}>${escapeHtml(label)}</tf-button>`;
const removal = (path, what) => `<tf-button variant="ghost" size="sm" icon="trash" data-act="remove" data-path="${path}" aria-label="${escapeAttr(t('remove_row', { what }))}" title="${escapeAttr(t('remove_row', { what }))}"></tf-button>`;

function placeProblem(place, segment) {
  if (!place) return '';
  const found = PLACE.exec(place);
  if (!found) return t('place_wrong');
  return segment && found[1] !== segment ? t('place_other', { segment }) : '';
}

/** Rows of places, each with the name it is read under or with the expression it is written with. */
function rowsHtml(path, rows, { reads, segment, readOnly }) {
  const second = reads ? 'name' : 'value';
  const example = t('place_example', { place: segment ? `${segment}-3` : 'PID-5.1' });
  const html = rows.map((row, at) => `<div data-row="${path}.${at}"><div class="fb-hl7-row">
        ${picker(`${path}.${at}.place`, placeLabel(row.place ?? ''), `aria-label="${escapeAttr(t('place'))}" placeholder="${escapeAttr(example)}"`)}
        ${input(`${path}.${at}.${second}`, row[second], `aria-label="${escapeAttr(t(second))}" spellcheck="false"`)}
        ${readOnly ? '' : removal(`${path}.${at}`, placeLabel(row.place ?? '') || t('place'))}
      </div>${problem(placeProblem(row.place, segment))}</div>`).join('');
  return `${rows.length ? `<div class="fb-hl7-rows"><div class="fb-hl7-row is-head" aria-hidden="true"><span>${escapeHtml(t('place'))}</span><span>${escapeHtml(t(second))}</span></div>${html}</div>` : ''}
    ${readOnly ? '' : `<div>${act('add-row', t('add_place'), 'plus', `data-path="${path}"`)}</div>`}`;
}

/** The repeated segments: what is read of each, or the list of the flow they are made from. */
function listsHtml(path, lists, { reads, readOnly, refused }) {
  const cards = lists.map((list, at) => `<div class="fb-hl7-list">
      <div class="fb-field-head"><b>${escapeHtml(segmentLabel(list.segment))}</b>${readOnly ? '' : removal(`${path}.${at}`, segmentLabel(list.segment))}</div>
      ${reads ? input(`${path}.${at}.name`, list.name, `label="${escapeAttr(t('list_name'))}"`)
    : input(`${path}.${at}.from`, list.from, `label="${escapeAttr(t('list_from'))}" hint="${escapeAttr(t('item_hint'))}" spellcheck="false"`)}
      ${rowsHtml(`${path}.${at}.${reads ? 'fields' : 'set'}`, (reads ? list.fields : list.set) ?? [], { reads, segment: list.segment, readOnly })}
    </div>`).join('');
  return `<div class="fb-field-section">${escapeHtml(t('repeated'))}</div>${note(t(`${path}_hint`))}${cards}
    ${readOnly ? '' : field(`<tf-combobox free-input keep-typed clear-on-select data-act="add-list" data-path="${path}" label="${escapeAttr(t('add_list'))}" placeholder="${escapeAttr(t('add_list_example'))}"></tf-combobox>${problem(refused)}`)}`;
}

function render(config, view) {
  const action = config.action ?? 'read';
  const reads = action === 'read';
  const writes = action === 'change' || action === 'create';
  const top = select('action', t('action'), action, ACTIONS.map((id) => [id, t(`action_${id}`)]));
  if (action === 'split') return top + note(t('split_hint', { map: I18n.t('flows.node_names.map') }));
  const main = reads ? 'fields' : 'set';
  return `${top}
    ${action === 'create' ? select('version', t('version'), config.version ?? VERSIONS[0], VERSIONS.map((id) => [id, id]))
    + field(picker('kind', kindLabel(config.kind ?? ''), `label="${escapeAttr(`${t('kind')} *`)}" placeholder="ADT^A01"`)) + note(t('create_hint')) : ''}
    ${action === 'change' ? note(t('change_hint')) : ''}
    <div class="fb-field-section">${escapeHtml(t(main))}</div>
    ${rowsHtml(main, config[main] ?? [], { ...view, reads })}
    ${writes ? note(t('value_hint')) + '<div class="fb-field" data-role="message-fields"></div>' : ''}
    ${listsHtml(reads ? 'lists' : 'add', config[reads ? 'lists' : 'add'] ?? [], { ...view, reads })}
    ${action === 'change' ? field(input('remove', (config.remove ?? []).join(', '), `label="${escapeAttr(t('remove'))}" hint="${escapeAttr(t('remove_hint'))}"`)) : ''}
    ${reads ? select('pass', t('pass'), config.pass ?? 'fields', ['fields', 'message'].map((id) => [id, t(`pass_${id}`)])) : ''}
    <div class="fb-field"><tf-toggle data-hl7="check" label="${escapeAttr(t('check'))}" ${config.check ?? action === 'create' ? 'checked' : ''}></tf-toggle>${note(t('check_hint'))}</div>`;
}

const typed = (text) => String(text ?? '').trim();
/** What a text of a field with a list stands for: the code in the brackets of a label, or what was typed. */
const codeOf = (text) => /\(([^()]+)\)$/.exec(typed(text))?.[1] ?? typed(text).toUpperCase();
/** Other systems write a place as `PID.5.1`. */
const placeOf = (text) => codeOf(text).replace(/^([A-Z][A-Z0-9]{2})[\s.]+(?=\d)/, '$1-');

/** The new row for a list of segments, filled with what is usually wanted of them. */
function newList(path, segment, config) {
  const places = (PLACES[segment] ?? []).map((part) => `${segment}-${part}`);
  const title = REPEATED.includes(segment) ? t(`lists.${segment}`) : segment;
  if (path === 'lists') {
    const taken = new Set([...(config.fields ?? []), ...(config.lists ?? [])].map(({ name }) => name));
    const names = new Set();
    const fields = places.filter((place) => place !== 'OBX-2').map((place) => {
      const name = nameOf(place, names);
      names.add(name);
      return { place, name };
    });
    return { name: fieldName(title, taken), segment, fields: fields.length ? fields : [{ place: '', name: '' }] };
  }
  const set = places.map((place) => ({ place, value: valueOf(place, 'item') }));
  return { segment, from: celPath(['payload', fieldName(title, new Set())]), set: set.length ? set : [{ place: '', value: '' }] };
}

/** `config` with the setting at `path` (`lists.0.fields.1.place`) changed by `edit(holder, key)`; gives the top setting alone. */
function edited(config, path, edit) {
  const steps = path.split('.');
  const next = structuredClone({ [steps[0]]: config[steps[0]] });
  const last = steps.pop();
  edit(steps.reduce((holder, step) => holder[step], next), last);
  return next;
}

/**
 * Puts the form into `host` and keeps it in step with the configuration.
 * `config()` gives it as it is now and `change(patch)` stores a change; `drawn()`
 * is told each time, because the fields of the message are listed by the panel.
 */
export function mountHl7Message(host, { config, change, drawn = () => {}, readOnly = false }) {
  host.classList.add('fb-hl7');
  let refused = '';
  const draw = (focus) => {
    host.innerHTML = render(config(), { readOnly, refused });
    host.querySelectorAll('[data-hl7]').forEach(bind);
    host.querySelectorAll('tf-button[data-act]').forEach((el) => el.addEventListener('click', () => (el.dataset.act === 'remove' ? remove : addRow)(el.dataset.path)));
    host.querySelectorAll('[data-act="add-list"]').forEach((el) => {
      el.options = REPEATED.map((segment) => ({ value: segment, label: segmentLabel(segment) }));
      el.addEventListener('change', (event) => { if (event.target === el) addList(el.dataset.path, typed(event.detail.value)); });
    });
    markNames();
    drawn();
    // When the click that asked for it is over: it would close the list the focus opens.
    if (focus) setTimeout(() => host.querySelector(focus)?.focus());
  };
  /** The segment the places of a list belong to; '' for places of the whole message. */
  const segmentOf = (path) => {
    const [top, at] = path.split('.');
    return ['lists', 'add'].includes(top) ? config()[top][at].segment : '';
  };
  const store = (path, edit) => change(edited(config(), path, edit));

  const addRow = (path) => {
    const rows = path.split('.').reduce((holder, step) => holder?.[step], config()) ?? [];
    const row = /fields$/.test(path) ? { place: '', name: '' } : { place: '', value: '' };
    store(path, (holder, key) => { holder[key] = [...rows, row]; });
    draw(`[data-hl7="${path}.${rows.length}.place"]`);
  };
  const remove = (path) => {
    store(path, (rows, at) => rows.splice(Number(at), 1));
    draw();
  };
  const addList = (path, text) => {
    if (!text) return;
    const segment = text.toUpperCase();
    refused = SEGMENT.test(segment) ? '' : t('segment_wrong');
    const lists = config()[path] ?? [];
    if (!refused) change({ [path]: [...lists, newList(path, segment, config())] });
    draw(refused ? `[data-act="add-list"]` : `[data-hl7="${path}.${lists.length}.${path === 'lists' ? 'name' : 'from'}"]`);
  };

  // Two fields of one name would be one field: both rows say so.
  const markNames = () => {
    const all = [...host.querySelectorAll('[data-hl7$=".name"]')];
    // Names inside a list are its own.
    const beside = (el) => (/^lists\.\d+\.fields/.test(el.dataset.hl7) ? el.dataset.hl7.split('.')[1] : '');
    for (const el of all) {
      const taken = typed(el.value) && all.some((other) => other !== el && beside(other) === beside(el) && typed(other.value) === typed(el.value));
      if (taken) el.setAttribute('error', t('name_taken'));
      else el.removeAttribute('error');
    }
  };

  // A name or a value nobody wrote by hand follows the place it was made from. The
  // row is changed where it stands: the next thing may already be under the pointer.
  const setPlace = (el, text) => {
    const path = el.dataset.hl7.replace(/\.place$/, '');
    const place = placeOf(text);
    const from = path.startsWith('add.') ? 'item' : 'payload';
    let now;
    store(path, (rows, at) => {
      now = rows[at];
      const before = now.place;
      now.place = place;
      if (Object.hasOwn(now, 'name')) {
        const lists = path.startsWith('fields.') ? config().lists ?? [] : [];
        const taken = new Set([...rows.filter((row) => row !== now), ...lists].map(({ name }) => name));
        if (!now.name || (before && now.name === nameOf(before))) now.name = place && nameOf(place, taken);
      } else if (!now.value || (before && now.value === valueOf(before, from))) now.value = place && valueOf(place, from);
    });
    const row = el.closest('[data-row]');
    el.value = placeLabel(place);
    row.querySelector('tf-input').value = now.name ?? now.value;
    const says = placeProblem(place, segmentOf(path));
    const box = row.querySelector('[role="alert"]');
    box.textContent = says;
    box.hidden = !says;
    markNames();
    return row;
  };

  const setAction = (action) => {
    // What a new message is said to be means nothing to the other actions.
    change({ action, version: action === 'create' ? VERSIONS[0] : undefined, kind: undefined, check: undefined });
    draw('[data-hl7="action"]');
  };

  const bind = (el) => {
    const path = el.dataset.hl7;
    const isPlace = path.endsWith('.place');
    if (readOnly) el.setAttribute('disabled', '');
    if (isPlace) {
      const segment = segmentOf(path);
      el.options = (segment ? [segment] : ONCE).flatMap((name) => (PLACES[name] ?? [])
        .map((part) => ({ value: `${name}-${part}`, label: placeLabel(`${name}-${part}`), group: segment ? undefined : t(`segments.${name}`) })));
    } else if (path === 'kind') {
      el.options = KINDS.map((kind) => ({ value: kind, label: kindLabel(kind) }));
    }
    el.addEventListener('change', (event) => {
      if (event.target !== el) return;
      const value = event.detail?.value ?? el.value;
      if (path === 'action') setAction(value);
      else if (isPlace) {
        const row = setPlace(el, value);
        if (event.detail && !event.detail.free) row.querySelector('tf-input').focus();
      } else if (path === 'kind') {
        const kind = codeOf(value);
        change({ kind });
        el.value = kindLabel(kind);
      } else if (path === 'check') change({ check: event.detail?.checked ?? el.checked });
      else if (path === 'remove') change({ remove: typed(value).toUpperCase().split(/[\s,;]+/).filter(Boolean) });
      else {
        store(path, (holder, key) => { holder[key] = typed(value); });
        if (path.endsWith('.name')) markNames();
      }
    });
  };
  draw();
}
