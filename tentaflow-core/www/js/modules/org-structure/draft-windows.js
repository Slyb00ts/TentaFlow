// =============================================================================
// File: modules/org-structure/draft-windows.js
// Description: The windows about the draft as a whole: what it changes and from
//   when it holds, what needs attention, a pasted list, a ready structure, and
//   leaving without saving.
// =============================================================================

import { escapeAttr, escapeHtml } from '/js/utils.js';
import { addDays, formatDay } from '/js/lib/date-format.js';
import '/js/components/tf-window.js';
import '/js/components/tf-textarea.js';
import { removeUnit } from '/js/modules/org-structure/edit-ops.js';
import { shareText } from '/js/modules/org-structure/diff.js';
import { choiceInput, dateInput, formGrid, selectInput, textInput, unitOptions } from '/js/modules/org-structure/form.js';
import { outlineOps, parseOutline, TEMPLATES, defaultTypes } from '/js/modules/org-structure/outline.js';
import { button, icon } from '/js/lib/workspace.js';
import { et } from '/js/modules/org-structure/texts.js';
import { block, hint, need, openForm } from '/js/modules/org-structure/windows.js';

const OP_ICON = { '+': 'plus', '~': 'edit', '-': 'minus' };

/** The heading of a part of a view or a window, with a count after it. */
export const section = (sprite, title, count = null) => `<h3 class="os-section">${icon(sprite)}${escapeHtml(title)}${count === null ? '' : `<em>${count}</em>`}</h3>`;

export const emptyHtml = (sprite, title, text = '') => `<div class="os-empty">${icon(sprite)}${title ? `<b>${escapeHtml(title)}</b>` : ''}${text ? `<span>${escapeHtml(text)}</span>` : ''}</div>`;

/** One line of a list of changes, problems or warnings; `note` and `action` are markup. */
export const rowHtml = (op, sprite, title, note, action = '') => `<div class="os-change" data-op="${op}"><span class="os-op">${icon(sprite)}</span>`
  + `<span class="os-change-text"><b>${escapeHtml(title)}</b>${note ? `<small>${note}</small>` : ''}</span>${action}</div>`;

/** The differences as rows; `show` adds a button that leads to the changed card. */
export function changesHtml(list, { show = false } = {}) {
  if (!list.length) return emptyHtml('check-circle', et('no_changes'));
  return `<div class="os-changes">${list.map((x) => {
    const note = x.op === '+' ? escapeHtml(x.now)
      : x.op === '-' ? escapeHtml(et('was', { value: x.was }))
        : x.was || x.now ? `<s>${escapeHtml(x.was)}</s> ${icon('arrow-right')} ${escapeHtml(x.now)}` : '';
    const target = x.kind === 'type' ? '' : `${x.kind}:${x.id}:${x.unitId ?? ''}`;
    return rowHtml(x.op, OP_ICON[x.op], x.text, note, show && target ? button('show-change', et('show'), { id: target, variant: 'ghost' }) : '');
  }).join('')}</div>`;
}

/** What a warning says, why it matters and what helps. */
function warningText(app, w) {
  const s = app.structure;
  const unit = w.unitId ? s.unit(w.unitId)?.name : s.unit(w.id)?.name;
  const params = { unit, position: s.position(w.id)?.name, person: s.person(w.id)?.name, share: shareText(w.total ?? 0, et), standIn: w.standIn };
  const why = w.kind === 'vacant_head' ? (w.standIn ? 'warn_vacant_head_deputy' : 'warn_vacant_head_why') : `warn_${w.kind}_why`;
  return { title: et(`warn_${w.kind}`, params), why: et(why, params) };
}

/** A window that only shows something; actions inside close it. `left` is markup at the start of the footer. */
export function openPlain({ title, sprite, html, width = 760, left = '', act }) {
  const win = document.createElement('tf-window');
  for (const [name, value] of Object.entries({ title, icon: sprite, buttons: 'close', modal: '', draggable: '', width, 'min-width': 320, 'initial-x': 'center', 'initial-y': 'center', sheet: '' })) win.setAttribute(name, String(value));
  win.classList.add('os-window');
  win.innerHTML = `<div slot="body">${html}</div><div slot="footer">${left}<span class="os-spacer"></span>${button('done', et('ready'), { variant: 'primary', size: 'md' })}</div>`;
  win.addEventListener('click', (e) => {
    const target = e.target.closest('[data-act]');
    if (!target) return;
    win.close(true);
    if (target.dataset.act !== 'done') act(target.dataset.act, target.dataset.id);
  });
  document.body.appendChild(win);
  return win;
}

export function changesWindow(app) {
  return openPlain({
    title: et(app.preview ? 'plan_changes' : 'draft_changes'), sprite: 'diff', html: changesHtml(app.changes, { show: true }),
    act: (_, target) => {
      const [kind, id, unitId] = splitTarget(target);
      if (app.exists({ kind, id })) app.show(kind, id);
      else if (unitId) app.show('unit', unitId);
    },
  });
}

// Ids of the draft have a colon of their own ("tmp:...").
function splitTarget(target) {
  const at = target.indexOf(':');
  const [, id, unitId] = target.slice(at).match(/^:((?:tmp:)?[^:]*):(.*)$/);
  return [target.slice(0, at), id, unitId];
}

export function warningsWindow(app) {
  const s = app.structure;
  const list = s.warnings();
  const editing = app.options.edit;
  const fix = { no_head: 'pick_head', vacant_head: 'person_assign', overbooked: 'show', no_primary: 'show', vacant_manager: 'show' };
  return openPlain({
    title: et('warnings_window'), sprite: 'alert',
    html: list.length ? `<div class="os-changes">${list.map((w, i) => {
      const { title, why } = warningText(app, w);
      return rowHtml('!', 'alert', title, escapeHtml(why), button('fix', et(editing ? fix[w.kind] : 'show'), { id: String(i) }));
    }).join('')}</div>` : emptyHtml('check-circle', et('no_warnings')),
    act: (_, index) => {
      const w = list[Number(index)];
      const kind = { no_head: 'unit', overbooked: 'person', no_primary: 'person' }[w.kind] ?? 'position';
      app.show(kind, w.id);
      if (editing && w.kind === 'no_head') app.act('edit-unit', w.id);
      if (editing && w.kind === 'vacant_head') app.act('assign', w.id);
    },
  });
}

/** What changes, from when, and what the structure warns about. */
export function saveWindow(app, anchor = null) {
  const { plan, changes } = app;
  const warnings = app.structure.warnings();
  const tomorrow = addDays(app.today, 1);
  const when = choiceInput([
    ...(plan ? [] : [{ value: 'now', title: et('when_now', { date: formatDay(app.today) }), text: et('when_now_text') }]),
    { value: 'later', title: et('when_later'), text: et(app.soleAdmin ? 'when_later_alone' : 'when_later_text') },
  ], plan ? 'later' : 'now', et('from_when'), () => { later.hidden = when.value !== 'later'; });
  const day = dateInput(plan && plan.effectiveDate > app.today ? plan.effectiveDate : null, { min: tomorrow });
  const name = textInput(plan?.name ?? '', { placeholder: et('plan_name_placeholder') });
  const note = document.createElement('tf-textarea');
  note.setAttribute('rows', '3');
  note.setAttribute('value', plan?.note ?? '');
  const later = block('');
  later.append(formGrid([[et('day'), day], [et('plan_name'), name], [et('plan_note'), note]]));
  later.hidden = !plan;

  const left = block(section('diff', et('what_changes'), changes.length) + changesHtml(changes), 'os-col');
  const right = block('', 'os-col');
  right.append(
    block(section('calendar', et('from_when'))), when, later,
    block(section('alert', et('warnings_title'), warnings.length) + (warnings.length
      ? `<ul class="os-list">${warnings.map((w) => { const { title, why } = warningText(app, w); return `<li>${escapeHtml(title)}<small>${escapeHtml(why)}</small></li>`; }).join('')}</ul><div class="os-hint">${escapeHtml(et('warnings_do_not_block'))}</div>`
      : `<div class="os-hint">${escapeHtml(et('no_warnings'))}</div>`)),
  );
  const columns = block('', 'os-columns is-save');
  columns.append(left, right);
  return openForm({
    title: plan ? et('save_plan_title', { name: plan.name }) : et('save_title'), icon: 'check', size: 'lg', anchor,
    submitLabel: () => et(when.value === 'later' ? 'send_for_approval' : 'save_now'),
    extras: plan ? [{ id: 'draft', label: et('save_as_draft'), submit: true }] : [], sections: [columns],
    submit: async (way) => {
      if (when.value === 'now') {
        await app.saveNow();
        return;
      }
      need(day.value && day.value > app.today, 'later_day_needed');
      need(name.value.trim(), 'plan_name_needed');
      await app.savePlan({ name: name.value.trim(), day: day.value, note: note.value.trim() || null, submit: way !== 'draft' });
    },
  });
}

/** Leaves the editor: with nothing changed at once, otherwise the draft is thrown away or kept for later. */
export function discardWindow(app, anchor = null) {
  const count = app.changes.length;
  if (!count) {
    app.endEdit();
    return null;
  }
  const { ops } = app.draft;
  const { plan } = app;
  return openForm({
    title: et('discard_title'), icon: 'alert', size: 'sm', anchor, submitLabel: et('discard'), submitVariant: 'danger',
    extras: [{ id: 'later', label: et('leave_for_later'), submit: true }], sections: [block(`<p>${escapeHtml(et('discard_text', { count }))}</p>`)],
    submit: async (way) => {
      const keep = way === 'later';
      await app.endEdit({ keep });
      if (keep) app.toast(et('kept_for_later'));
      else app.toast(et('discarded'), 'info', { label: et('undo'), onClick: (toast) => { toast.dismiss(); app.startEdit(plan ? { ...plan, ops } : { ops }); } });
    },
  });
}

// ---- a list and the ready structures ----------------------------------------------------------------------

function outlineHtml(entries, typeName, { people = false } = {}) {
  return entries.map((x) => {
    let tags = '';
    if (x.head) tags += people ? `<i class="os-tag">${escapeHtml(et('tag_head'))}</i>` : '';
    if (x.kind === 'unit') tags += people ? `<i class="os-tag">${escapeHtml(typeName(x))}</i>` : '';
    else if (people) {
      if (x.person) tags += `<i class="os-tag is-person">${escapeHtml(x.person.name)}</i>`;
      else if (x.who) {
        const why = x.matches.length ? et('typed_ambiguous', { name: x.who }) : et('typed_unknown', { name: x.who });
        tags += `<i class="os-tag is-warn" title="${escapeAttr(why)}">${escapeHtml(x.who)}?</i>`;
      } else tags += `<i class="os-tag">${escapeHtml(et('vacancy'))}</i>`;
    }
    const sprite = x.kind === 'unit' ? 'sitemap' : x.head && people ? 'crown' : 'user';
    return `<div class="os-line${x.problem ? ' is-bad' : ''}" style="padding-left:${x.depth * 18}px">${icon(sprite)}<span>${escapeHtml(x.name)}</span>${tags}${x.problem ? `<small>${escapeHtml(et(`outline_${x.problem}`))}</small>` : ''}</div>`;
  }).join('');
}

/** The types a list is read with: the organization's, or those it will get. */
const typesOf = (s) => (s.unitTypes.length ? s.unitTypes : defaultTypes(et).types);

export function pasteWindow(app, anchor = null) {
  const s = app.structure;
  const types = typesOf(s);
  const people = app.people();
  let entries = [];
  const text = document.createElement('tf-textarea');
  text.className = 'os-paste-text';
  for (const [name, value] of Object.entries({ rows: 12, placeholder: et('paste_placeholder'), 'aria-label': et('list'), spellcheck: 'false' })) text.setAttribute(name, String(value));
  const under = selectInput([['', et('top_level')], ...unitOptions(s)], app.unitInHand() ?? '');
  const preview = block('', 'os-preview');
  const draw = () => {
    entries = parseOutline(text.value, { types, people });
    const units = entries.filter((x) => x.kind === 'unit').length;
    const bad = entries.filter((x) => x.problem).length;
    preview.innerHTML = entries.length
      ? `${outlineHtml(entries, (x) => types.find((y) => y.id === x.typeId)?.name ?? et('type_auto'), { people: true })}<div class="os-hint">${escapeHtml([et('units_count', { count: units }), et('positions_count', { count: entries.length - units }), bad ? et('to_fix', { count: bad }) : ''].filter(Boolean).join(', '))}</div>`
      : emptyHtml('list-bullets', '', et('paste_empty'));
  };
  text.addEventListener('input', draw);
  draw();
  const left = block('', 'os-col');
  left.append(hint(et('paste_hint')), text, formGrid([[et('add_under'), under]]));
  const right = block(section('eye', et('preview')), 'os-col');
  right.append(preview);
  const columns = block('', 'os-columns');
  columns.append(left, right);
  return openForm({
    title: et('paste_title'), icon: 'list-bullets', size: 'lg', anchor, submitLabel: et('add_to_structure'), sections: [columns],
    canSubmit: () => entries.some((x) => x.kind === 'unit') && !entries.some((x) => x.problem),
    extras: [{ id: 'sample', label: et('insert_sample'), run: () => { text.value = et('paste_sample'); text.dispatchEvent(new Event('input', { bubbles: true })); } }],
    submit: async () => {
      let first = null;
      const units = entries.filter((x) => x.kind === 'unit').length;
      await app.change(et('done.from_list', { count: units }), (now) => {
        const made = outlineOps(now, entries, { t: et, parentId: under.value || null });
        first = made.id;
        return made.ops;
      }, { strict: true });
      app.show('unit', first);
      app.screen.fit();
    },
  });
}

export function templateWindow(app, anchor = null) {
  const s = app.structure;
  const types = typesOf(s);
  const linesOf = (id) => parseOutline(et(`template.${id}.outline`), { types });
  const preview = block('', 'os-preview');
  const draw = () => { preview.innerHTML = outlineHtml(linesOf(which.value), () => ''); };
  const which = choiceInput(TEMPLATES.map((id) => ({ value: id, title: et(`template.${id}.name`), text: et(`template.${id}.about`) })), TEMPLATES[2], et('template_title'), draw);
  draw();
  const mode = s.empty ? null : choiceInput([
    { value: 'add', title: et('template_add'), text: et('template_add_text') },
    { value: 'replace', title: et('template_replace'), text: et('template_replace_text') },
  ], 'add', et('current_structure'));
  const left = block('', 'os-col');
  left.append(...[which, mode && block(`<h3 class="os-section">${escapeHtml(et('current_structure'))}</h3>`).firstElementChild, mode, hint(et('template_hint'))].filter(Boolean));
  const right = block(section('eye', et('preview')), 'os-col');
  right.append(preview);
  const columns = block('', 'os-columns');
  columns.append(left, right);
  return openForm({
    title: et('template_title'), icon: 'layers', size: 'lg', anchor, submitLabel: et('template_load'), sections: [columns],
    submit: async () => {
      let first = null;
      await app.change(et('done.template', { name: et(`template.${which.value}.name`) }), (now) => {
        const deputy = et('template.deputy_word');
        const made = outlineOps(now, linesOf(which.value), { t: et, isDeputy: (name) => name.startsWith(deputy) });
        first = made.id;
        return [...(mode?.value === 'replace' ? now.rootUnits.flatMap((id) => removeUnit(now, id, 'all')) : []), ...made.ops];
      }, { strict: true });
      app.show('unit', first);
      app.screen.fit();
    },
  });
}

/** Asks for a day to show the structure of. */
export function dayWindow(app, anchor = null) {
  const day = dateInput(app.day);
  return openForm({
    title: et('day_title'), icon: 'calendar', size: 'sm', anchor, submitLabel: et('show'), sections: [formGrid([[et('day'), day]])],
    submit: async () => {
      need(day.value, 'day_needed');
      app.showDay(day.value);
    },
  });
}
