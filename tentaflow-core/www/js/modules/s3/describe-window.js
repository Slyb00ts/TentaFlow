// ===== File: modules/s3/describe-window.js - filling in the description of a file, and how it changed =====

import { T, fmtWhenAmong } from '/js/modules/s3/format.js';
import { KEEP_DAYS, fieldInput, fieldLabel, fits, typedValue, valueText } from '/js/modules/s3/describe-model.js';
import { decide, mergeMap } from '/js/modules/s3/merge.js';
import { btn, cancelBtn, choicesIn, closeBtn, common, esc, hint, mark, meetingBox, openWindow, resultHtml, text, vrow, vrows } from '/js/modules/s3/ui.js';

const same = (a, b) => a.size === b.size && [...a].every(([name, value]) => b.get(name) === value);

/**
 * `values` is a map of the fields that are filled in. `save(set)` gets
 * `[{ name, value }]` of what was changed here (`null` takes a value away)
 * and answers `null`, or the map as somebody else has left it since the window
 * opened. Then only what both changed waits for the person's choice.
 * `kept()` is called when nothing of this person's was left to save.
 */
export function openDescription({ subtitle, fields, values, save, kept }) {
  let base = values;
  let clashes = [];
  const control = (w, f) => w.role(`f:${f.name}`);
  const typed = (w) => new Map(fields.map((f) => [f.name, typedValue(f, control(w, f).value)]).filter(([, v]) => v));
  const said = (f, value) => (value === undefined ? T('common.none') : valueText(f, value));
  const changes = (mine) => fields.map((f) => f.name).filter((name) => mine.get(name) !== base.get(name)).map((name) => ({ name, value: mine.get(name) ?? null }));
  const line = (f, value) => `${fieldLabel(f)}: ${said(f, value)}`;

  function meet(w, theirs) {
    const merged = new Map(mergeMap(base, typed(w), theirs).map((m) => [m.name, m]));
    const known = fields.filter((f) => merged.has(f.name));
    const changed = known.filter((f) => base.get(f.name) !== theirs.get(f.name)).map((f) => line(f, theirs.get(f.name)));
    clashes = known.filter((f) => merged.get(f.name).from === 'clash').map((f, i) => ({ id: String(i), field: f, what: fieldLabel(f), theirs: said(f, theirs.get(f.name)), mine: said(f, merged.get(f.name).mine), chosen: '' }));
    base = theirs;
    const fill = (f, value) => { control(w, f).value = value ?? ''; };
    for (const f of known) if (merged.get(f.name).from !== 'clash') fill(f, merged.get(f.name).value);
    /** What the save will leave; a field still waiting for the choice is not said to be anything yet. */
    const result = () => known.filter((f) => merged.get(f.name).from !== 'nobody' && !clashes.some((c) => c.field === f && !c.chosen)).map((f) => line(f, typed(w).get(f.name)));
    w.met(meetingBox({ title: T('describe.met'), theirs: changed, clashes, result: result(), then: T(clashes.length ? 'met.then_choose' : 'met.then') }));
    const box = w.role('met');
    box.onchange = () => {
      const chosen = choicesIn(box, clashes);
      for (const c of clashes) {
        c.chosen = chosen[c.id];
        if (c.chosen) fill(c.field, decide(merged.get(c.field.name), c.chosen).value);
      }
      box.querySelector('[data-role="met-result"]').innerHTML = resultHtml(result());
      w.sync();
    };
  }

  openWindow({
    title: T('describe.title'), subtitle, icon: 'edit',
    body: `<div class="form-grid-2">${fields.map((f) => fieldInput(f, values.get(f.name) || '')).join('')}</div>${hint(T('describe.hint'))}`,
    footer: cancelBtn() + btn(common('save'), { variant: 'primary', act: 'save', main: true }),
    ready: (w) => (!same(typed(w), base) || clashes.length > 0) && !clashes.some((c) => !c.chosen),
    dirty: (w) => !same(typed(w), base),
    on: {
      async save(w) {
        const set = changes(typed(w));
        let wrong = false;
        for (const f of fields) {
          const one = set.find((s) => s.name === f.name);
          const bad = Boolean(one?.value) && !fits(f, one.value);
          wrong ||= bad;
          mark(control(w, f), bad ? T(`describe.not_${f.holds}`) : '');
        }
        if (wrong) return;
        if (!set.length) { w.close(); kept(); return; }
        const theirs = await save(set);
        if (!theirs) { w.close(); return; }
        meet(w, theirs);
      },
    },
  });
}

/** Every change of a description, the newest first; those of one save stand together. */
export function openHistory({ subtitle, fields, changes }) {
  const times = [...new Set(changes.map((c) => Number(c.atMs)))];
  const saves = [];
  for (const c of changes) {
    const last = saves.at(-1);
    if (last && last.atMs === c.atMs && last.by === c.by && last.versionId === c.versionId) last.all.push(c);
    else saves.push({ atMs: c.atMs, by: c.by, byName: c.byName, versionId: c.versionId, all: [c] });
  }
  const one = (c) => {
    // A field that was taken off the list of fields since keeps its name here.
    const f = c.name === KEEP_DAYS ? { name: c.name, label: T('keep.title'), holds: 'term' }
      : fields.find((x) => x.name === c.name) || { name: c.name, label: null, holds: 'text', options: [] };
    const was = c.old == null ? '' : valueText(f, c.old);
    const now = c.new == null ? '' : valueText(f, c.new);
    const what = was && now ? T('describe.changed', { was, now }) : now ? T('describe.added', { now }) : T('describe.removed', { was });
    return `<div>${esc(`${fieldLabel(f)}: ${what}`)}</div>`;
  };
  openWindow({
    title: T('describe.history'), subtitle, icon: 'history',
    body: saves.length ? vrows(...saves.map((s) => vrow([fmtWhenAmong(Number(s.atMs), times), s.byName || (s.by ? T('who.gone') : '')].filter(Boolean).join(', '), s.all.map(one).join('')))) : text(T('describe.no_history')),
    footer: closeBtn(),
  });
}
