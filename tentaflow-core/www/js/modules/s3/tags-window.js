// ===== File: modules/s3/tags-window.js - the labels of a file or a bucket, one line for each =====

import { T } from '/js/modules/s3/format.js';
import { decide, mergeMap } from '/js/modules/s3/merge.js';
import { btn, cancelBtn, choicesIn, common, hint, input, meetingBox, openWindow, resultHtml } from '/js/modules/s3/ui.js';

const rowHtml = (t, i) => `<div class="s3p-pair" data-pair>${input('tag-name', i ? '' : T('tags.name'), t.name, { aria: T('tags.name'), maxlength: 128 })}${input('tag-value', i ? '' : T('tags.value'), t.value, { aria: T('tags.value'), maxlength: 256 })}${btn('', { act: 'drop-tag', icon: 'trash', variant: 'ghost', aria: T('tags.remove'), title: T('tags.remove') })}</div>`;

const mapOf = (list) => new Map(list.map((t) => [t.name, t.value]));

/** What somebody else changed in the labels, one sentence each. */
export function tagChanges(before, after) {
  const [b, a] = [mapOf(before), mapOf(after)];
  const out = [];
  for (const [name, value] of a) if (!b.has(name)) out.push(T('tags.added', { tag: `${name}: ${value}` })); else if (b.get(name) !== value) out.push(T('tags.changed', { tag: `${name}: ${value}` }));
  for (const name of b.keys()) if (!a.has(name)) out.push(T('tags.removed', { name }));
  return out;
}

/**
 * `tags` are `[{ name, value }]`. `save(tags)` gets the whole new list and
 * answers `null`, or the labels somebody else has saved since the window
 * opened. Then the labels changed here are laid on theirs; a label both
 * changed is shown with both values and waits for the person's choice.
 * `kept()` is called when every clash went the other person's way and
 * nothing of this person's was left to save.
 */
export function openTags({ subtitle, tags, max, save, kept }) {
  const read = (w) => [...w.el.querySelectorAll('[data-pair]')].map((r) => ({ name: r.querySelector('[data-role="tag-name"]').value.trim(), value: r.querySelector('[data-role="tag-value"]').value.trim() }));
  const filled = (w) => read(w).filter((t) => t.name || t.value);
  const sign = (list) => JSON.stringify(list.map(({ name, value }) => ({ name, value })));
  /** What the form started from: the labels at the opening, then those met. */
  let base = tags;
  let was = sign(tags);
  let clashes = [];
  const draw = (w, rows) => {
    w.role('rows').innerHTML = rows.map(rowHtml).join('');
    w.role('add').toggleAttribute('disabled', rows.length >= max);
  };
  const problem = (list) => (list.some((t) => !t.name) ? 'tags.no_name' : new Set(list.map((t) => t.name)).size !== list.length ? 'tags.twice' : '');
  /** The labels after the save; one still waiting for the person's choice is not said to be anything yet. */
  const result = (w) => {
    const open = clashes.filter((c) => !c.chosen).map((c) => c.name);
    const now = filled(w).filter((t) => !open.includes(t.name));
    return now.length ? now.map((t) => `${t.name}: ${t.value}`) : open.length ? [] : [T('tags.met_none')];
  };

  function meet(w, mine, theirs) {
    const merged = mergeMap(mapOf(base), mapOf(mine), mapOf(theirs));
    clashes = merged.filter((m) => m.from === 'clash').map((m, i) => ({ id: String(i), name: m.name, merged: m, what: T('tags.what', { name: m.name }), theirs: m.theirs ?? T('met.removed'), mine: m.mine ?? T('met.removed'), chosen: '' }));
    const said = tagChanges(base, theirs);
    base = theirs;
    was = sign(theirs);
    const rowsNow = () => merged.map((m) => {
      const clash = clashes.find((c) => c.name === m.name);
      const value = clash ? (clash.chosen ? decide(m, clash.chosen).value : m.mine) : m.value;
      return value === undefined ? null : { name: m.name, value };
    }).filter(Boolean);
    draw(w, rowsNow());
    w.met(meetingBox({ title: T('tags.met'), theirs: said, clashes, result: result(w), then: T(clashes.length ? 'met.then_choose' : 'met.then') }));
    const box = w.role('met');
    box.onchange = () => {
      const chosen = choicesIn(box, clashes);
      for (const c of clashes) c.chosen = chosen[c.id];
      draw(w, rowsNow());
      box.querySelector('[data-role="met-result"]').innerHTML = resultHtml(result(w));
      w.sync();
    };
  }

  openWindow({
    title: T('tags.title'), subtitle, icon: 'edit',
    body: `<div class="stack" data-role="rows"></div><div class="s3p-act"><tf-button size="sm" variant="ghost" icon="plus" data-act="add-tag" data-role="add">${T('tags.add')}</tf-button></div>${hint(T('tags.hint', { n: max }))}`,
    footer: cancelBtn() + btn(common('save'), { variant: 'primary', act: 'save', main: true }),
    wire: (w) => draw(w, tags.length ? tags : [{ name: '', value: '' }]),
    ready: (w) => (JSON.stringify(filled(w)) !== was || clashes.length > 0) && !clashes.some((c) => !c.chosen),
    dirty: (w) => JSON.stringify(filled(w)) !== was,
    on: {
      'add-tag': (w) => {
        draw(w, [...read(w), { name: '', value: '' }]);
        [...w.el.querySelectorAll('[data-role="tag-name"] input')].at(-1)?.focus();
      },
      'drop-tag': (w, b) => {
        const rows = [...w.el.querySelectorAll('[data-pair]')];
        const at = rows.indexOf(b.closest('[data-pair]'));
        draw(w, read(w).filter((_, i) => i !== at));
      },
      async save(w) {
        const list = filled(w);
        const wrong = problem(list);
        if (wrong) { w.error(T(wrong)); return; }
        // Every clash went the other person's way: their labels stand, and nothing is left to save.
        if (sign(list) === was) { w.close(); kept?.(); return; }
        const theirs = await save(list);
        if (!theirs) { w.close(); return; }
        meet(w, list, theirs);
      },
    },
  });
}
