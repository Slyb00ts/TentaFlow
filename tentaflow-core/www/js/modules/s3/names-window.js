// ===== File: modules/s3/names-window.js - the windows about names of files: the rules of a bucket, and where files go that are being sent =====

import { T } from '/js/modules/s3/format.js';
import { goodName, isFolder, namesText, partProblems, suggestedParts } from '/js/modules/s3/names-model.js';
import { btn, cancelBtn, check, common, esc, hint, input, mark, meetingBox, note, openWindow, select, setting, text, toggle } from '/js/modules/s3/ui.js';

const PARTS_MAX = 8;
const rowHtml = (part, i) => `<div class="s3p-pair is-names" data-part="${i}">${input('label', i ? '' : T('names.part'), part.label, { aria: T('names.part'), maxlength: 60 })}
  <div class="field">${i ? '' : `<label>${esc(T('names.values'))}</label>`}<tf-tag-input data-role="values" dedupe aria-label="${esc(T('names.values'))}"></tf-tag-input></div>
  ${btn('', { act: 'drop', icon: 'trash', variant: 'ghost', aria: T('names.drop_what', { name: part.label }), title: T('names.drop') })}</div>`;

/**
 * The rules of one bucket. `save(naming, everywhere)` answers `null`, or the
 * rules somebody else has saved since the window opened: they are shown, and
 * a second press puts these in their place. `everywhere`: the person may give
 * the same rules to the other buckets with images.
 */
export function openNames({ subtitle, naming, kind, everywhere, save }) {
  let parts = naming.parts.length ? naming.parts : suggestedParts(kind);
  let was = JSON.stringify(naming);
  let touched = false;
  const at = (w, i, what) => w.$(`[data-part="${i}"] [data-role="${what}"]`);
  const asked = (w) => ({ enabled: w.role('on').checked, parts });

  function showGood(w) {
    // Beside the values that are allowed "anything" would say the opposite.
    parts.forEach((p, i) => at(w, i, 'values').setAttribute('placeholder', p.values.length ? '' : T('names.anything')));
    w.role('good').innerHTML = parts.length ? note(`${esc(T('names.good'))} <b class="s3p-long">${esc(goodName(parts))}</b><br>${esc(T('names.refused'))} ${esc(T('names.stay'))}`) : '';
  }
  function draw(w) {
    w.role('rows').innerHTML = parts.map(rowHtml).join('');
    parts.forEach((p, i) => { at(w, i, 'values').tags = p.values; });
    w.role('add').toggleAttribute('disabled', parts.length >= PARTS_MAX);
    showGood(w);
  }
  const read = (w) => { touched = true; parts = parts.map((_, i) => ({ label: at(w, i, 'label').value.trim(), values: at(w, i, 'values').tags })); };
  const showOn = (w) => { w.role('rules').hidden = !w.role('on').checked; };

  openWindow({
    title: T('names.title'), subtitle, icon: 'edit', width: 640,
    body: `${setting(toggle('on', naming.enabled, T('names.on')), T('names.on'), '')}
      <div class="stack" data-role="rules"><div class="stack" data-role="rows"></div>
      <div class="s3p-act"><tf-button size="sm" variant="ghost" icon="plus" data-act="add" data-role="add">${esc(T('names.add'))}</tf-button></div>
      <div data-role="good" aria-live="polite"></div></div>
      ${everywhere ? check('everywhere', T('names.everywhere')) : ''}`,
    footer: cancelBtn() + btn(common('save'), { variant: 'primary', act: 'save', main: true }),
    wire(w) {
      draw(w);
      showOn(w);
      w.role('on').addEventListener('change', () => { touched = true; showOn(w); });
      for (const name of ['input', 'change']) w.role('rows').addEventListener(name, () => { read(w); showGood(w); w.sync(); });
    },
    ready: (w) => (JSON.stringify(asked(w)) !== was || w.role('everywhere')?.checked === true) && (parts.length > 0 || !w.role('on').checked),
    // The suggestion is not the person's work, so closing loses nothing.
    dirty: (w) => touched && JSON.stringify(asked(w)) !== was,
    on: {
      add(w) {
        read(w);
        parts = [...parts, { label: '', values: [] }];
        draw(w);
        w.sync();
        at(w, parts.length - 1, 'label').querySelector('input')?.focus();
      },
      drop(w, b) {
        read(w);
        const i = Number(b.closest('[data-part]').dataset.part);
        parts = parts.filter((_, n) => n !== i);
        draw(w);
        w.sync();
      },
      async save(w) {
        read(w);
        const wrong = partProblems(parts);
        parts.forEach((_, i) => mark(at(w, i, 'label'), wrong[i] || ''));
        if (Object.keys(wrong).length) return;
        const theirs = await save(asked(w), w.role('everywhere')?.checked === true);
        if (!theirs) { w.close(); return; }
        was = JSON.stringify(theirs);
        w.met(meetingBox({ title: T('names.met'), theirs: [namesText(theirs)], then: T('met.then') }));
      },
    },
  });
}

const CHOICE = 'choice';
/** Files sent into a folder that is not named as the bucket wants: the missing parts are picked, not typed into names. */
export function openPlace({ bucket, base, left, count, go }) {
  const at = (w, i) => w.role(`${CHOICE}-${i}`);
  const folder = (w) => base + left.map((_, i) => `${at(w, i).value.trim()}/`).join('');
  const whole = (w) => left.every((_, i) => isFolder(at(w, i).value));
  openWindow({
    title: T('names.where'), subtitle: bucket, icon: 'folder', width: 480,
    body: `${text(T('names.where_text'))}${left.map((p, i) => (p.values.length
      ? select(`${CHOICE}-${i}`, p.label, [...(p.values.length > 1 ? [['', T('names.pick')]] : []), ...p.values.map((v) => [v, v])], p.values.length > 1 ? '' : p.values[0])
      : input(`${CHOICE}-${i}`, p.label, '', { maxlength: 100 }))).join('')}<div data-role="goes" aria-live="polite"></div>`,
    footer: cancelBtn() + btn(T('names.send', { n: count }), { variant: 'primary', act: 'send', main: true }),
    wire(w) {
      const show = () => { w.role('goes').innerHTML = whole(w) ? hint(T('names.goes', { folder: folder(w) })) : ''; w.sync(); };
      for (const name of ['input', 'change']) w.role('content').addEventListener(name, show);
      show();
    },
    ready: whole,
    on: {
      send(w) {
        const to = folder(w);
        w.close();
        go(to);
      },
    },
  });
}
