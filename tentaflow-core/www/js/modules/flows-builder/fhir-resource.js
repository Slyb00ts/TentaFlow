// ===== File: flows-builder/fhir-resource.js - The form of the "FHIR resource" block: check, convert, read or make resources of FHIR R4. =====
//
// The places people need most are offered by what they hold ("Family name"); any
// other is typed as the standard names it (`name.family`). A chosen place brings a
// name for the flow with it, and a place to be written brings the expression that
// reads the field of that name, so what one block read another can write as it is.
// A code is checked against a dictionary only when one was loaded from a file.

import { I18n } from '/js/i18n.js';
import { escapeAttr, escapeHtml } from '/js/utils.js';
import { fieldName } from './combine-fields.js';
import { celPath } from './message-fields.js';
import { loadOptions } from './references.js';
import '/js/components/tf-button.js';
import '/js/components/tf-combobox.js';
import '/js/components/tf-input.js';
import '/js/components/tf-select.js';
import '/js/components/tf-toggle.js';

const t = (key, vars) => I18n.t(`fhir_resource.${key}`, vars);

export const NODE_TYPE = 'fhir_resource';
/** Settings its card leaves out: they are lists only the form can show. */
export const FHIR_UNREAD = ['form', 'fields', 'pass', 'kind', 'set', 'dictionaries', 'check'];

const ACTIONS = ['check', 'convert', 'read', 'create'];
// The places a hospital uses most, by the kind of resource they belong to.
const PLACES = {
  Patient: ['identifier.system', 'identifier.value', 'name.family', 'name.given', 'gender', 'birthDate', 'telecom.system', 'telecom.value',
    'address.line', 'address.city', 'address.postalCode'],
  Observation: ['status', 'code.coding.system', 'code.coding.code', 'code.text', 'subject.reference', 'effectiveDateTime',
    'valueQuantity.value', 'valueQuantity.unit', 'valueString', 'interpretation.coding.code'],
  Encounter: ['status', 'class.code', 'subject.reference', 'period.start', 'period.end'],
  Condition: ['code.coding.code', 'code.text', 'subject.reference', 'onsetDateTime'],
  AllergyIntolerance: ['code.text', 'patient.reference', 'criticality'],
  DiagnosticReport: ['status', 'code.text', 'subject.reference', 'issued', 'conclusion'],
  ServiceRequest: ['status', 'intent', 'code.text', 'subject.reference', 'authoredOn'],
  Practitioner: ['identifier.value', 'name.family', 'name.given'],
  Organization: ['identifier.value', 'name'],
};
const KINDS = Object.keys(PLACES);
// What the standard asks for and a flow rarely has: a made result is final, an order is an order.
const FIXED = { status: { Observation: "'final'", DiagnosticReport: "'final'", Encounter: "'finished'", ServiceRequest: "'active'" },
  intent: { ServiceRequest: "'order'" } };

// A place is a path of element names, with a number where one of many is meant.
const PLACE = /^[A-Za-z][A-Za-z0-9]*(\[\d+\])?(\.[A-Za-z][A-Za-z0-9]*(\[\d+\])?)*$/;

/** Whether a place is one of the list: of the kind made, or of any kind when a resource is read. */
const known = (kind, place) => (kind ? [kind] : KINDS).some((name) => PLACES[name]?.includes(place));
// A dot in a key would be read as a step deeper.
const placeText = (place) => t(`places.${place.replace(/\./g, '_')}`);
const placeLabel = (kind, place) => (known(kind, place) ? `${placeText(place)} (${place})` : place);
const kindLabel = (kind) => (KINDS.includes(kind) ? `${t(`kinds.${kind}`)} (${kind})` : kind);

const nameOf = (kind, place, taken = new Set()) => fieldName(known(kind, place) ? placeText(place) : place.replace(/\./g, '_'), taken);
const valueOf = (kind, place) => FIXED[place]?.[kind] ?? celPath(['payload', nameOf(kind, place)]);

const input = (path, value, attrs) => `<tf-input data-fhir="${path}" value="${escapeAttr(value ?? '')}" ${attrs}></tf-input>`;
const field = (html) => `<div class="fb-field">${html}</div>`;
const note = (text) => `<div class="fb-field-hint">${escapeHtml(text)}</div>`;
const problem = (text) => `<div class="fb-field-hint fb-map-warn" role="alert" ${text ? '' : 'hidden'}>${escapeHtml(text)}</div>`;
const select = (path, label, value, options) => field(`<tf-select data-fhir="${path}" label="${escapeAttr(label)}" value="${escapeAttr(value)}" wrap-selected>
  ${options.map(([id, name]) => `<option value="${escapeAttr(id)}" ${id === value ? 'selected' : ''}>${escapeHtml(name)}</option>`).join('')}</tf-select>`);
const picker = (path, text, attrs) => `<tf-combobox free-input keep-typed data-fhir="${path}" value="${escapeAttr(text)}" ${attrs}></tf-combobox>`;
const act = (name, label, icon, attrs = '') => `<tf-button variant="ghost" size="sm" icon="${icon}" data-act="${name}" ${attrs}>${escapeHtml(label)}</tf-button>`;
const removal = (path, what) => `<tf-button variant="ghost" size="sm" icon="trash" data-act="remove" data-path="${path}" aria-label="${escapeAttr(t('remove_row', { what }))}" title="${escapeAttr(t('remove_row', { what }))}"></tf-button>`;

/** Reading takes an expression of FHIRPath, so only writing is held to plain paths. */
const placeProblem = (place, reads) => (place && !reads && !PLACE.test(place) ? t('place_wrong') : '');

/** The kind the places of a row belong to: the one being made, else any of the list. */
const kindOf = (config) => (config.action === 'create' ? config.kind ?? '' : '');

function rowsHtml(path, rows, { config, readOnly }) {
  const reads = path === 'fields';
  const kind = kindOf(config);
  const key = reads ? 'expression' : 'place';
  const second = reads ? 'name' : 'value';
  const html = rows.map((row, at) => `<div data-row="${path}.${at}"><div class="fb-hl7-row">
        ${picker(`${path}.${at}.${key}`, placeLabel(kind, row[key] ?? ''), `aria-label="${escapeAttr(t('place'))}" placeholder="${escapeAttr(t('place_example'))}"`)}
        ${input(`${path}.${at}.${second}`, row[second], `aria-label="${escapeAttr(t(second))}" spellcheck="false"`)}
        ${readOnly ? '' : removal(`${path}.${at}`, placeLabel(kind, row[key] ?? '') || t('place'))}
      </div>${problem(placeProblem(row[key], reads))}</div>`).join('');
  return `${rows.length ? `<div class="fb-hl7-rows"><div class="fb-hl7-row is-head" aria-hidden="true"><span>${escapeHtml(t('place'))}</span><span>${escapeHtml(t(second))}</span></div>${html}</div>` : ''}
    ${readOnly ? '' : `<div>${act('add-row', t('add_place'), 'plus', `data-path="${path}"`)}</div>`}`;
}

/** Files with dictionaries of codes, each in a place an administrator chose. */
function dictionariesHtml(rows, { readOnly }) {
  const html = rows.map((row, at) => `<div data-row="dictionaries.${at}"><div class="fb-hl7-row">
        ${picker(`dictionaries.${at}.place`, row.place ?? '', `aria-label="${escapeAttr(t('dictionary_place'))}" data-places`)}
        ${input(`dictionaries.${at}.name`, row.name, `aria-label="${escapeAttr(t('dictionary_name'))}" placeholder="loinc.json" spellcheck="false"`)}
        ${readOnly ? '' : removal(`dictionaries.${at}`, row.name || t('dictionary_name'))}
      </div></div>`).join('');
  return `<div class="fb-field-section">${escapeHtml(t('dictionaries'))}</div>${note(t('dictionaries_hint'))}
    ${rows.length ? `<div class="fb-hl7-rows"><div class="fb-hl7-row is-head" aria-hidden="true"><span>${escapeHtml(t('dictionary_place'))}</span><span>${escapeHtml(t('dictionary_name'))}</span></div>${html}</div>` : ''}
    ${readOnly ? '' : `<div>${act('add-row', t('add_dictionary'), 'plus', 'data-path="dictionaries"')}</div>`}`;
}

/** Whether the resource is checked: by default when it is made here or checking is the work. */
const isChecked = (config) => config.check ?? ['check', 'create'].includes(config.action ?? 'check');

function render(config, view) {
  const action = config.action ?? 'check';
  const top = select('action', t('action'), action, ACTIONS.map((id) => [id, t(`action_${id}`)]));
  const forms = action === 'convert' ? ['json', 'xml'] : ['same', 'json', 'xml'];
  const form = forms.includes(config.form) ? config.form : forms[0];
  const out = select('form', t(action === 'convert' ? 'form_convert' : 'form'), form, forms.map((id) => [id, t(`form_${id}`)]));
  const checked = isChecked(config);
  const check = action === 'check' ? note(t('check_hint'))
    : `<div class="fb-field"><tf-toggle data-fhir="check" label="${escapeAttr(t('check'))}" ${checked ? 'checked' : ''}></tf-toggle>${note(t('check_hint'))}</div>`;
  const words = checked ? dictionariesHtml(config.dictionaries ?? [], view) : '';
  if (action === 'check') return top + note(t('check_what')) + check + words;
  if (action === 'convert') return top + out + note(t('convert_hint')) + check + words;
  if (action === 'read') {
    return `${top}<div class="fb-field-section">${escapeHtml(t('fields'))}</div>${note(t('fields_hint'))}
      ${rowsHtml('fields', config.fields ?? [], { ...view, config })}
      ${select('pass', t('pass'), config.pass ?? 'fields', ['fields', 'resource'].map((id) => [id, t(`pass_${id}`)]))}
      ${check}${words}`;
  }
  return `${top}
    ${field(picker('kind', kindLabel(config.kind ?? ''), `label="${escapeAttr(`${t('kind')} *`)}" placeholder="Patient"`))}
    <div class="fb-field-section">${escapeHtml(t('set'))}</div>
    ${rowsHtml('set', config.set ?? [], { ...view, config })}
    ${note(t('value_hint'))}<div class="fb-field" data-role="message-fields"></div>
    ${out}${check}${words}`;
}

const typed = (text) => String(text ?? '').trim();
/** What a text of a field with a list stands for: the code in the brackets of a label, or what was typed. */
const codeOf = (text) => /\(([^()]+)\)$/.exec(typed(text))?.[1] ?? typed(text);

/** `config` with the setting at `path` (`set.1.place`) changed by `edit(holder, key)`; gives the top setting alone. */
function edited(config, path, edit) {
  const steps = path.split('.');
  const next = structuredClone({ [steps[0]]: config[steps[0]] });
  const last = steps.pop();
  edit(steps.reduce((holder, step) => holder[step], next), last);
  return next;
}

// FHIR takes a contact only with its kind (phone, email), which a flow rarely has.
const PAIRED = ['telecom.value'];

/** The rows a new resource of a kind starts with: what is usually wanted of it. */
const firstRows = (kind) => (PLACES[kind] ?? []).filter((place) => !place.endsWith('.system') && !PAIRED.includes(place)).slice(0, 6)
  .map((place) => ({ place, value: valueOf(kind, place) }));

/**
 * Puts the form into `host` and keeps it in step with the configuration.
 * `config()` gives it as it is now and `change(patch)` stores a change; `drawn()`
 * is told each time, because the fields of the message are listed by the panel.
 */
export function mountFhirResource(host, { config, change, drawn = () => {}, readOnly = false }) {
  host.classList.add('fb-hl7');
  const draw = (focus) => {
    host.innerHTML = render(config(), { readOnly });
    host.querySelectorAll('[data-fhir]').forEach(bind);
    host.querySelectorAll('tf-button[data-act]').forEach((el) => el.addEventListener('click', () => (el.dataset.act === 'remove' ? remove : addRow)(el.dataset.path)));
    markNames();
    drawn();
    // When the click that asked for it is over: it would close the list the focus opens.
    if (focus) setTimeout(() => host.querySelector(focus)?.focus());
  };
  const store = (path, edit) => change(edited(config(), path, edit));

  const addRow = (path) => {
    const rows = config()[path] ?? [];
    const row = { fields: { expression: '', name: '' }, set: { place: '', value: '' }, dictionaries: { place: '', name: '' } }[path];
    store(path, (holder, key) => { holder[key] = [...rows, row]; });
    draw(`[data-fhir="${path}.${rows.length}.${path === 'fields' ? 'expression' : 'place'}"]`);
  };
  const remove = (path) => {
    store(path, (rows, at) => rows.splice(Number(at), 1));
    draw();
  };

  // Two fields of one name would be one field: both rows say so.
  const markNames = () => {
    const all = [...host.querySelectorAll('[data-fhir^="fields."][data-fhir$=".name"]')];
    for (const el of all) {
      const taken = typed(el.value) && all.some((other) => other !== el && typed(other.value) === typed(el.value));
      if (taken) el.setAttribute('error', t('name_taken'));
      else el.removeAttribute('error');
    }
  };

  // A name or a value nobody wrote by hand follows the place it was made from. The
  // row is changed where it stands: the next thing may already be under the pointer.
  const setPlace = (el, text) => {
    const path = el.dataset.fhir.replace(/\.(place|expression)$/, '');
    const reads = path.startsWith('fields.');
    const kind = kindOf(config());
    const place = codeOf(text);
    let now;
    store(path, (rows, at) => {
      now = rows[at];
      if (reads) {
        const before = now.expression;
        now.expression = place;
        const taken = new Set(rows.filter((row) => row !== now).map(({ name }) => name));
        if (!now.name || (before && now.name === nameOf(kind, before))) now.name = place && nameOf(kind, place, taken);
      } else {
        const before = now.place;
        now.place = place;
        if (!now.value || (before && now.value === valueOf(kind, before))) now.value = place && valueOf(kind, place);
      }
    });
    const row = el.closest('[data-row]');
    el.value = placeLabel(kind, place);
    row.querySelector('tf-input').value = reads ? now.name : now.value;
    const says = placeProblem(place, reads);
    const box = row.querySelector('[role="alert"]');
    box.textContent = says;
    box.hidden = !says;
    markNames();
    return row;
  };

  const setAction = (action) => {
    // A form, a kind and a check chosen for one action mean nothing to the others.
    change({ action, form: action === 'convert' ? 'json' : 'same', kind: undefined, check: undefined });
    draw('[data-fhir="action"]');
  };

  const setKind = (el, text) => {
    const kind = codeOf(text);
    const rows = (config().set ?? []).filter((row) => row.place || row.value);
    change({ kind, set: rows.length ? config().set : firstRows(kind) });
    el.value = kindLabel(kind);
    if (!rows.length) draw('[data-fhir="kind"]');
  };

  const placeOptions = (el) => {
    loadOptions('file_places').then((places) => {
      el.options = places.map((place) => ({ value: place.value, label: place.label }));
      const chosen = places.find((place) => place.value === el.value);
      if (chosen) el.value = chosen.label;
    }, () => {
      el.setAttribute('hint', t('places_hidden'));
    });
  };

  const bind = (el) => {
    const path = el.dataset.fhir;
    const isPlace = /^(fields|set)\.\d+\.(place|expression)$/.test(path);
    if (readOnly) el.setAttribute('disabled', '');
    if (isPlace) {
      const kind = kindOf(config());
      el.options = (kind ? [kind] : KINDS).flatMap((name) => (PLACES[name] ?? [])
        .map((place) => ({ value: place, label: placeLabel(name, place), group: kind ? undefined : t(`kinds.${name}`) })));
    } else if (path === 'kind') {
      el.options = KINDS.map((kind) => ({ value: kind, label: kindLabel(kind) }));
    } else if (el.hasAttribute('data-places')) {
      placeOptions(el);
    }
    el.addEventListener('change', (event) => {
      if (event.target !== el) return;
      const value = event.detail?.value ?? el.value;
      if (path === 'action') setAction(value);
      else if (isPlace) {
        const row = setPlace(el, value);
        if (event.detail && !event.detail.free) row.querySelector('tf-input').focus();
      } else if (path === 'kind') setKind(el, value);
      else if (path === 'check') {
        change({ check: event.detail?.checked ?? el.checked });
        draw('[data-fhir="check"]');
      } else if (path === 'form' || path === 'pass') change({ [path]: value });
      else {
        store(path, (holder, key) => { holder[key] = typed(value); });
        if (path.endsWith('.name')) markNames();
      }
    });
  };
  draw();
}
