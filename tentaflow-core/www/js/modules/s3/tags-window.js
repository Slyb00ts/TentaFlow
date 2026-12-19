// ===== File: modules/s3/tags-window.js - the labels of a file or a bucket, one line for each =====

import { T } from '/js/modules/s3/format.js';
import { btn, cancelBtn, common, hint, input, metBox, openWindow } from '/js/modules/s3/ui.js';

const rowHtml = (t, i) => `<div class="s3p-pair" data-pair>${input('tag-name', i ? '' : T('tags.name'), t.name, { aria: T('tags.name'), maxlength: 128 })}${input('tag-value', i ? '' : T('tags.value'), t.value, { aria: T('tags.value'), maxlength: 256 })}${btn('', { act: 'drop-tag', icon: 'trash', variant: 'ghost', aria: T('tags.remove'), title: T('tags.remove') })}</div>`;

/**
 * `tags` are `[{ name, value }]`. `save(tags)` gets the whole new list and
 * answers `null`, or the labels somebody else has saved since the window
 * opened: they are shown then, and the next press replaces them knowingly.
 */
export function openTags({ subtitle, tags, max, save }) {
  const read = (w) => [...w.el.querySelectorAll('[data-pair]')].map((r) => ({ name: r.querySelector('[data-role="tag-name"]').value.trim(), value: r.querySelector('[data-role="tag-value"]').value.trim() }));
  const filled = (w) => read(w).filter((t) => t.name || t.value);
  const sign = (list) => JSON.stringify(list.map(({ name, value }) => ({ name, value })));
  let was = sign(tags);
  const draw = (w, rows) => {
    w.role('rows').innerHTML = rows.map(rowHtml).join('');
    w.role('add').toggleAttribute('disabled', rows.length >= max);
  };
  const problem = (list) => (list.some((t) => !t.name) ? 'tags.no_name' : new Set(list.map((t) => t.name)).size !== list.length ? 'tags.twice' : '');
  openWindow({
    title: T('tags.title'), subtitle, icon: 'edit',
    body: `<div class="stack" data-role="rows"></div><div class="s3p-act"><tf-button size="sm" variant="ghost" icon="plus" data-act="add-tag" data-role="add">${T('tags.add')}</tf-button></div>${hint(T('tags.hint', { n: max }))}`,
    footer: cancelBtn() + btn(common('save'), { variant: 'primary', act: 'save', main: true }),
    wire: (w) => draw(w, tags.length ? tags : [{ name: '', value: '' }]),
    ready: (w) => JSON.stringify(filled(w)) !== was,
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
        const theirs = await save(list);
        if (!theirs) { w.close(); return; }
        was = sign(theirs);
        w.met(metBox(T('tags.met'), theirs.length ? theirs.map((t) => `${t.name}: ${t.value}`) : [T('tags.met_none')], T('tags.met_again')));
      },
    },
  });
}
