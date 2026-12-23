// =============================================================================
// File: modules/org-structure/form.js
// Description: The forms of the structure screen: a grid of labels and
//   controls, the same in the details panel (where a field writes at once) and
//   in the windows (where the values are read when the window is sent). Only
//   the layout is here; every control is a tf-* component.
// =============================================================================

import { I18n } from '/js/i18n.js';
import '/js/components/tf-input.js';
import '/js/components/tf-select.js';
import '/js/components/tf-toggle.js';
import '/js/components/tf-date-field.js';
import '/js/components/tf-person-picker.js';
import '/js/components/tf-choice-card.js';
import '/js/components/tf-option-row.js';
import { avatarHtml } from '/js/components/tf-org-chart.js';
import { UNIT_COLORS } from '/js/components/org-chart/layout.js';
import { fold } from '/js/modules/org-structure/structure.js';
import { icon } from '/js/lib/workspace.js';
import { et } from '/js/modules/org-structure/texts.js';

const make = (tag, attributes = {}) => {
  const el = document.createElement(tag);
  for (const [name, value] of Object.entries(attributes)) if (value !== null && value !== undefined && value !== false) el.setAttribute(name, value === true ? '' : String(value));
  return el;
};

/** `rows` = `[label, control, hint?]`, empty ones left out. */
export function formGrid(rows, { panel = false } = {}) {
  const grid = make('div', { class: `os-form${panel ? ' is-panel' : ''}` });
  for (const row of rows.filter(Boolean)) {
    const [label, control, hint] = row;
    const caption = make('div', { class: 'os-label' });
    caption.textContent = label;
    const cell = make('div', { class: 'os-control' });
    cell.append(...[control].flat());
    // A control names itself by the label beside it.
    for (const own of [control].flat()) if (label && !own.hasAttribute('aria-label')) own.setAttribute('aria-label', label);
    grid.append(caption, cell);
    if (hint) {
      const line = make('div', { class: 'os-hint' });
      line.textContent = hint;
      grid.append(line);
    }
  }
  return grid;
}

/** A text or number field; `changed(value)` when the value is committed. */
export function textInput(value, { placeholder = '', changed = null, ...attributes } = {}) {
  const el = make('tf-input', { value: value ?? '', placeholder, autocomplete: 'off', ...attributes });
  if (changed) el.addEventListener('change', () => changed(el.value.trim()));
  return el;
}

/** `options` = `[value, label]` pairs; an empty value stands for null. */
export function selectInput(options, value, changed = null) {
  const el = make('tf-select');
  el.setOptions(options.map(([v, label]) => ({ value: v ?? '', label })), value ?? '');
  if (changed) el.addEventListener('change', () => changed(el.value || null));
  return el;
}

export function toggleInput(checked, label, changed = null) {
  const el = make('tf-toggle', { checked, label });
  if (changed) el.addEventListener('change', (e) => changed(e.detail.checked));
  return el;
}

export function dateInput(value, { min = null, max = null, changed = null } = {}) {
  const el = make('tf-date-field', { value, min, max });
  if (changed) el.addEventListener('change', () => changed(el.value));
  return el;
}

/** Cards of which one is chosen: `cards` = `{ value, title, text }`. */
export function choiceInput(cards, value, label, changed = null) {
  const el = make('tf-choice-group', { value, columns: 1, 'aria-label': label, class: 'os-choice' });
  for (const card of cards) el.append(make('tf-choice-card', { value: card.value, heading: card.title, description: card.text }));
  if (changed) el.addEventListener('change', (e) => changed(e.detail.value));
  return el;
}

/** A row of small tiles of which one is chosen. */
function tiles(cls, values, value, label, draw) {
  const el = make('div', { class: `os-tiles ${cls}`, role: 'radiogroup', 'aria-label': label });
  el.value = value;
  const mark = () => el.querySelectorAll('tf-button').forEach((b) => {
    b.setAttribute('aria-checked', String(b.dataset.value === String(el.value ?? '')));
  });
  for (const v of values) {
    const tile = make('tf-button', { variant: 'ghost', size: 'sm', role: 'radio', 'data-value': v ?? '' });
    draw(tile, v);
    el.append(tile);
  }
  el.addEventListener('click', (e) => {
    const tile = e.target.closest('tf-button');
    if (!tile) return;
    el.value = tile.dataset.value || null;
    mark();
    el.dispatchEvent(new CustomEvent('change', { bubbles: true, detail: { value: el.value } }));
  });
  mark();
  return el;
}

/** The color of a unit. One without a color of its own shows `inherited` as chosen and stays without until a tile is pressed. */
export function colorInput(value, inherited, label) {
  const el = tiles('is-colors', UNIT_COLORS, value ?? inherited, label, (tile, color) => {
    tile.style.setProperty('--c', color);
    tile.setAttribute('title', color);
    tile.setAttribute('aria-label', color);
  });
  el.value = value;
  return el;
}

export const iconInput = (icons, value, label) => tiles('is-icons', icons, value, label, (tile, id) => {
  tile.setAttribute('icon', id);
  tile.setAttribute('aria-label', id);
});

/**
 * A searchable list of people. `value` is a person's key or null; `none` is the text of the choice of nobody.
 * `freeFirst` puts people without a position at the top.
 */
export function personInput(app, { value = null, none = '', skip = [], external = false, freeFirst = false, changed = null } = {}) {
  const added = [];
  const el = make('div', { class: 'os-people' });
  const search = make('tf-searchbox', { debounce: 0, placeholder: et('person_search') });
  const list = make('div', { class: 'os-people-list', role: 'listbox' });
  el.append(search, list);
  el.value = value;
  const draw = () => {
    const words = fold(search.querySelector('input')?.value ?? '').split(/\s+/).filter(Boolean);
    const people = [...added, ...app.people()].filter((p) => !skip.includes(p.key) && (external || p.key.startsWith('user:')))
      .filter((p) => words.every((w) => fold(`${p.name} ${p.note}`).includes(w)));
    people.sort((a, b) => Number(b.key === el.value) - Number(a.key === el.value) || (freeFirst ? Number(b.free) - Number(a.free) : 0)
      || a.name.localeCompare(b.name, I18n.getLanguage()));
    const rows = [...(none && !words.length ? [{ key: '', name: none, note: '' }] : []), ...people];
    list.replaceChildren(...rows.map((p) => {
      const row = document.createElement('tf-option-row');
      row.value = p.key;
      row.label = p.name;
      row.sub = p.note;
      row.selected = p.key === (el.value ?? '');
      const lead = document.createElement('span');
      lead.innerHTML = p.key ? avatarHtml(p, app.photo(p.key)) : `<span class="oc-av is-none">${icon('x')}</span>`;
      row.lead = lead.firstElementChild;
      return row;
    }));
    if (!rows.length) {
      const hint = make('div', { class: 'os-hint' });
      hint.textContent = et('nobody_matches');
      list.append(hint);
    }
  };
  const pick = (key) => {
    el.value = key || null;
    list.querySelectorAll('tf-option-row').forEach((row) => { row.selected = row.value === key; });
    changed?.(el.value);
    el.dispatchEvent(new CustomEvent('change', { bubbles: true, detail: { value: el.value } }));
  };
  search.addEventListener('search', draw);
  search.addEventListener('keydown', (e) => {
    if (e.key !== 'Enter') return;
    e.preventDefault();
    e.stopPropagation();
    const first = list.querySelector('tf-option-row');
    if (first) pick(first.value);
  });
  list.addEventListener('option-select', (e) => pick(e.detail.value));
  /** Puts a person nobody knows yet on the list and chooses them. */
  el.add = (person) => {
    added.push(person);
    draw();
    pick(person.key);
  };
  draw();
  return el;
}

// ---- what the selects offer -------------------------------------------------------------------------

const indent = (depth) => '\u00a0\u00a0\u00a0'.repeat(depth);

/** Units as a tree; `skip` is a set of ids left out. */
export function unitOptions(s, skip = new Set()) {
  const out = [];
  const walk = (id, depth) => {
    if (!skip.has(id)) out.push([id, `${indent(depth)}${s.unit(id).name}`]);
    s.unit(id).childIds.forEach((kid) => walk(kid, depth + 1));
  };
  s.rootUnits.forEach((id) => walk(id, 0));
  return out;
}

export const typeOptions = (s) => s.unitTypes.map((x) => [x.id, x.name]);

export const roleOptions = (s) => [['', et('none')], ...[...s.roles.values()].map((x) => [x.id, x.name])];

/** Positions somebody can report to, by the name of the person. */
export function managerOptions(s, skip = new Set()) {
  return [...s.positions.values()].filter((p) => !skip.has(p.id) && !p.staff)
    .map((p) => [p.id, `${s.holder(p.id)?.name ?? et('vacancy')} · ${p.name}, ${s.unit(p.unitId).name}`])
    .sort((a, b) => a[1].localeCompare(b[1], I18n.getLanguage()));
}

export const assignmentTypes = () => ['permanent', 'acting', 'contractor'].map((x) => [x, et(`assignment_${x}`)]);

/** A share typed as "0,5" or "0.5"; null when it is not one between 0.05 and 1. */
export function parseShare(text) {
  const share = Number(String(text).trim().replace(',', '.'));
  return share >= 0.05 && share <= 1 ? Math.round(share * 100) / 100 : null;
}
