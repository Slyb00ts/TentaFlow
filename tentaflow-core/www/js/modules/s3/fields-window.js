// ===== File: modules/s3/fields-window.js - which fields the files of a bucket are described with =====

import { T } from '/js/modules/s3/format.js';
import { fieldLabel, standardLabel } from '/js/modules/s3/describe-model.js';
import { decide, mergeMap } from '/js/modules/s3/merge.js';
import { btn, cancelBtn, check, choicesIn, common, esc, field, hint, input, mark, meetingBox, openWindow, resultHtml, select } from '/js/modules/s3/ui.js';

const FIELDS_MAX = 50;
const HOLDS = ['text', 'list', 'number', 'date'];
const isName = (s) => /^[a-z0-9_-]{1,64}$/.test(s);
/** "Numer próbki" as a header can hold it: `numer-probki`. */
export const nameFrom = (label) => label.toLowerCase().replace(/ł/g, 'l').normalize('NFD').replace(/\p{M}/gu, '').replace(/[^a-z0-9]+/g, '-').replace(/^-+|-+$/g, '').slice(0, 64);
const plain = ({ name, label, holds, options }) => ({ name, label: label || null, holds, options: holds === 'list' ? options : [] });
const listed = (fields) => new Map(fields.map((f) => [f.name, JSON.stringify(plain(f))]));
/** "Platforma (lista: NovaSeq X, NextSeq)" */
const words = (f) => `${fieldLabel(f)} (${T(`fields.${f.holds}`)}${f.holds === 'list' ? `: ${f.options.join(', ')}` : ''})`;

/**
 * `save(fields, everywhere)` answers `null`, or the fields somebody else has
 * saved since the window opened. A field both have changed waits for the
 * person's choice, everything else is laid together. `everywhere`: the person
 * may have the same fields put into the other buckets.
 */
export function openFields({ subtitle, fields, everywhere, save, kept }) {
  let base = listed(fields);
  let clashes = [];
  /** `{ name, label, holds, options, made }`; `made` was added in this window, so its name may still be chosen. */
  let rows = fields.map((f) => ({ ...f, label: fieldLabel(f) }));
  const at = (w, i, what) => w.$(`[data-field="${i}"] [data-role="${what}"]`);

  const rowHtml = (r, i) => `<div class="s3p-field" data-field="${i}">
    <div class="s3p-pair">${input('label', T('fields.label'), r.label, { maxlength: 100 })}${select('holds', T('fields.holds'), HOLDS.map((h) => [h, T(`fields.${h}`)]), r.holds)}${btn('', { act: 'drop', icon: 'trash', variant: 'ghost', aria: T('fields.drop_what', { name: r.label || r.name }), title: T('fields.drop') })}</div>
    <div data-role="options-field"${r.holds === 'list' ? '' : ' hidden'}>${field(T('fields.options'), '<tf-tag-input data-role="options"></tf-tag-input>', T('fields.options_hint'))}</div>
    ${r.made ? input('name', T('fields.name'), r.name, { mono: true, maxlength: 64, hint: T('fields.name_hint') }) : hint(T('fields.header', { header: `x-amz-meta-${r.name}` }))}</div>`;
  function draw(w) {
    w.role('rows').innerHTML = rows.map(rowHtml).join('');
    rows.forEach((r, i) => { at(w, i, 'options').tags = r.options; });
    w.role('add').toggleAttribute('disabled', rows.length >= FIELDS_MAX);
  }
  /** Takes over what the fields of the window hold. */
  function read(w) {
    rows = rows.map((r, i) => ({ ...r, label: at(w, i, 'label').value.trim(), holds: at(w, i, 'holds').value, options: at(w, i, 'options').tags, name: r.made ? at(w, i, 'name').value.trim() : r.name }));
    return rows;
  }
  /** The usual words are left to the language of whoever reads them. */
  const asked = () => rows.map((r) => plain({ ...r, label: r.label === standardLabel(r.name) ? null : r.label }));
  const isChanged = () => JSON.stringify([...listed(asked())]) !== JSON.stringify([...base]);

  function problem(w) {
    let found = false;
    rows.forEach((r, i) => {
      const say = (what, message) => { mark(at(w, i, what), message); found ||= Boolean(message); };
      say('label', r.label ? '' : T('fields.no_label'));
      if (r.made) say('name', !isName(r.name) ? T('fields.wrong_name') : rows.findIndex((x) => x.name === r.name) !== i ? T('fields.twice') : '');
      if (r.holds === 'list' && !r.options.length) found = T('fields.no_options', { name: r.label });
    });
    return found;
  }

  function meet(w, theirs) {
    const merged = mergeMap(base, listed(asked()), listed(theirs));
    const shown = (json) => (json === undefined ? T('fields.gone') : words(JSON.parse(json)));
    const said = mergeMap(base, base, listed(theirs)).filter((m) => m.from === 'theirs').map((m) => (m.value === undefined ? T('fields.met_gone', { name: fieldLabel(JSON.parse(base.get(m.name))) }) : words(JSON.parse(m.value))));
    clashes = merged.filter((m) => m.from === 'clash').map((m, i) => ({ id: String(i), merged: m, what: fieldLabel(JSON.parse(m.mine ?? m.theirs)), theirs: shown(m.theirs), mine: shown(m.mine), chosen: '' }));
    base = listed(theirs);
    const lay = () => {
      rows = merged.map((m) => {
        const clash = clashes.find((c) => c.merged === m);
        const json = clash ? (clash.chosen ? decide(m, clash.chosen).value : m.theirs ?? m.mine) : m.value;
        return json === undefined ? null : JSON.parse(json);
      }).filter(Boolean).map((f) => ({ ...f, label: fieldLabel(f) }));
      draw(w);
    };
    const result = () => rows.filter((r) => !clashes.some((c) => !c.chosen && c.merged.name === r.name)).map(words);
    lay();
    w.met(meetingBox({ title: T('fields.met'), theirs: said, clashes, result: result(), then: T(clashes.length ? 'met.then_choose' : 'met.then') }));
    const box = w.role('met');
    box.onchange = () => {
      const chosen = choicesIn(box, clashes);
      for (const c of clashes) c.chosen = chosen[c.id];
      lay();
      box.querySelector('[data-role="met-result"]').innerHTML = resultHtml(result());
      w.sync();
    };
  }

  openWindow({
    title: T('fields.title'), subtitle, icon: 'edit', width: 640,
    body: `${hint(T('fields.what'))}<div class="stack" data-role="rows"></div>
      <div class="s3p-act"><tf-button size="sm" variant="ghost" icon="plus" data-act="add" data-role="add">${esc(T('fields.add'))}</tf-button></div>
      ${everywhere ? check('everywhere', T('fields.everywhere')) : ''}${hint(T('fields.stay'))}`,
    footer: cancelBtn() + btn(common('save'), { variant: 'primary', act: 'save', main: true }),
    wire(w) {
      draw(w);
      const edited = (e) => {
        const i = Number(e.target.closest('[data-field]').dataset.field);
        // The header takes its name from the label until somebody writes another one.
        const follows = rows[i].made && rows[i].name === nameFrom(rows[i].label);
        read(w);
        if (follows && e.target.dataset.role === 'label') { rows[i].name = nameFrom(rows[i].label); at(w, i, 'name').value = rows[i].name; }
        at(w, i, 'options-field').hidden = rows[i].holds !== 'list';
        w.sync();
      };
      for (const name of ['input', 'change']) w.role('rows').addEventListener(name, edited);
    },
    ready: (w) => (isChanged() || clashes.length > 0 || w.role('everywhere')?.checked === true) && !clashes.some((c) => !c.chosen),
    dirty: () => isChanged(),
    on: {
      add(w) {
        read(w);
        rows = [...rows, { name: '', label: '', holds: 'text', options: [], made: true }];
        draw(w);
        [...w.el.querySelectorAll('[data-role="label"] input')].at(-1)?.focus();
      },
      drop(w, b) {
        read(w);
        const i = Number(b.closest('[data-field]').dataset.field);
        rows = rows.filter((_, n) => n !== i);
        draw(w);
      },
      async save(w) {
        read(w);
        const wrong = problem(w);
        if (wrong) { if (typeof wrong === 'string') w.error(wrong); return; }
        const others = w.role('everywhere')?.checked === true;
        if (!isChanged() && !others) { w.close(); kept(); return; }
        const theirs = await save(asked(), others);
        if (!theirs) { w.close(); return; }
        meet(w, theirs);
      },
    },
  });
}
