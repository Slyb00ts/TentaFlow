// =============================================================================
// File: modules/org-structure/windows.js
// Description: The windows that change one thing of the draft: a unit, a
//   position, who holds it, and what goes away. Each is a form over the shared
//   action window and ends in ONE change of the draft, so one undo takes it back.
// =============================================================================

import { escapeHtml } from '/js/utils.js';
import { openFormWindow } from '/js/lib/actions/form-window.js';
import { positionLabel, shareText } from '/js/modules/org-structure/diff.js';
import {
  assignPerson, closePositions, codeFor, createExternal, createPosition, createUnit, moveUnit, placeOf, removeUnit, roleFor, setDeputies, setHead,
  setLeaders, setLine, setPlace, shareLeft, subjectOf, tempId, transferPosition, updatePosition, updateUnit,
} from '/js/modules/org-structure/edit-ops.js';
import {
  assignmentTypes, choiceInput, colorInput, formGrid, managerOptions, parseShare, personInput, roleOptions, selectInput, textInput, toggleInput,
  typeOptions, unitOptions,
} from '/js/modules/org-structure/form.js';
import { unitColors } from '/js/components/org-chart/layout.js';
import { squareJpeg } from '/js/modules/org-structure/photos.js';
import { button } from '/js/lib/workspace.js';
import { et } from '/js/modules/org-structure/texts.js';

/** A window's refusal in the words of the screen; the window shows it and stays open. */
export const need = (condition, key, params) => { if (!condition) throw new Error(et(key, params)); };

export const hint = (text) => Object.assign(document.createElement('div'), { className: 'os-hint', textContent: text });

export const block = (html, cls = '') => Object.assign(document.createElement('div'), { innerHTML: html, className: cls });

const listOf = (lines) => block(`<ul class="os-list">${lines.map((x) => `<li>${escapeHtml(x)}</li>`).join('')}</ul>`);

/** The shared action window with the sizes of this screen. */
export function openForm({ size = '', sections, submit, submitLabel, ...rest }) {
  return openFormWindow({
    width: { sm: 460, lg: 1040 }[size] ?? 760, cls: size === 'lg' ? 'os-window is-lg' : 'os-window', sheet: true, submitIcon: null, cancelVariant: 'secondary',
    sections: sections.filter(Boolean), collect: () => null, submitLabel, onSubmit: (_, way) => submit(way), ...rest,
  });
}

// ---- unit -----------------------------------------------------------------------------------------

/** A position the way it is looked for among its neighbours: who holds it, then its name. */
const holderFirst = (s, id) => `${s.holder(id)?.name ?? et('vacancy')} · ${s.position(id).name}`;

/** The deputies of a unit in their order: up, away, one more. */
function deputiesInput(s, unitId) {
  const el = document.createElement('div');
  el.className = 'os-deputies';
  let ids = [...s.unit(unitId).deputyIds];
  let head = s.unit(unitId).headId;
  const draw = () => {
    ids = ids.filter((id) => id !== head);
    el.innerHTML = ids.map((id, i) => `<div class="os-deputy"><b>${i + 1}.</b><span>${escapeHtml(positionLabel(s, id, et))}</span>`
      + `${button('up', et('earlier'), { id, icon: 'chevron-up', variant: 'ghost', only: 'icon', disabled: !i })}${button('drop', et('deputy_remove'), { id, icon: 'x', variant: 'ghost', only: 'icon' })}</div>`).join('');
    const free = s.unit(unitId).positionIds.filter((id) => !ids.includes(id) && id !== head);
    const add = selectInput([['', et('deputy_add')], ...free.map((id) => [id, holderFirst(s, id)])], '', (id) => { ids.push(id); draw(); });
    add.toggleAttribute('disabled', !free.length);
    add.setAttribute('aria-label', et('deputy_add'));
    el.append(add);
  };
  el.addEventListener('click', (e) => {
    const act = e.target.closest('[data-act]');
    if (!act) return;
    e.stopPropagation();
    const at = ids.indexOf(act.dataset.id);
    const [id] = ids.splice(at, 1);
    if (act.dataset.act === 'up') ids.splice(at - 1, 0, id);
    draw();
  });
  Object.defineProperty(el, 'value', { get: () => ids });
  el.leads = (id) => { head = id; draw(); };
  draw();
  return el;
}

/** Changes a unit, or adds one under `parentId`. */
export function unitWindow(app, id = null, { parentId = null, anchor = null } = {}) {
  const s = app.structure;
  const u = id ? s.unit(id) : { name: '', short: '', code: '', typeId: null, parentId, color: null, headId: null };
  const NEW = '+';
  let ownCode = Boolean(id);
  const name = textInput(u.name, { placeholder: et('unit_name_placeholder') });
  const short = textInput(u.short, { placeholder: et('short_name_placeholder') });
  const type = selectInput(u.typeId ? typeOptions(s) : [['', et('type_auto')], ...typeOptions(s)], u.typeId);
  const parent = selectInput([['', et('top_level')], ...unitOptions(s, new Set(id ? s.subtree(id) : []))], u.parentId);
  const code = textInput(u.code);
  const color = colorInput(u.color, unitColors(s).get(id ?? parentId), et('color'));
  const own = id ? u.positionIds.map((x) => [x, holderFirst(s, x)]) : [];
  const head = selectInput(id ? [['', et('no_head')], ...own, [NEW, et('head_new')]] : [[NEW, et('head_create')], ['', et('head_later')]], id ? u.headId : NEW);
  const deputies = id ? deputiesInput(s, id) : null;
  name.addEventListener('input', () => { if (!ownCode) code.value = name.value.trim() ? codeFor(s, name.value) : ''; });
  code.addEventListener('input', () => { ownCode = true; });
  head.addEventListener('change', () => deputies?.leads(head.value === NEW ? null : head.value || null));

  return openForm({
    title: id ? et('unit_title', { unit: u.name }) : et('unit_new_title'), icon: 'sitemap', anchor, submitLabel: et(id ? 'save_fields' : 'unit_add'),
    sections: [formGrid([
      [et('name'), name],
      [et('short_name'), short, et('short_name_hint')],
      [et('type'), type],
      [et('under_unit'), parent],
      [et('code'), code, et('code_hint')],
      [et('color'), color],
      [et('head'), head],
      deputies && [et('deputies'), deputies, et('deputies_hint')],
    ])],
    submit: async () => {
      const fields = { name: name.value.trim(), shortName: short.value.trim(), code: code.value.trim().toUpperCase(), color: color.value };
      const under = parent.value || null;
      need(fields.name, 'name_needed');
      need(fields.code, 'code_needed');
      need(![...s.units.values()].some((x) => x.id !== id && x.code.toUpperCase() === fields.code), 'code_taken', { code: fields.code });
      const unitId = id ?? tempId('u');
      const headId = head.value === NEW ? tempId('p') : head.value || null;
      await app.change(et(id ? 'done.changed' : 'done.unit_added', { name: fields.name }), (now) => {
        const made = head.value === NEW ? [createPosition(headId, { unitId, name: et('head_position'), roleId: roleFor(now, et('head_position')) })] : [];
        if (!id) return [createUnit(unitId, { ...fields, typeId: type.value || app.typeUnder(under), parentId: under }), ...made, ...(headId ? [{ kind: 'headSet', unitId, headPositionId: headId }] : [])];
        return [
          ...updateUnit(now, id, { ...fields, typeId: type.value || null }), ...(under === u.parentId ? [] : moveUnit(id, under)), ...made,
          ...setLeaders(now, id, headId, deputies.value),
        ];
      }, { select: { kind: 'unit', id: unitId }, strict: true });
    },
  });
}

// ---- position --------------------------------------------------------------------------------------

const places = () => ['', 'head', 'deputy', 'staff'].map((x) => [x, et(`place_${x || 'member'}`)]);

/** Changes a position, or adds one; `preset` = `{ unitId, name, place, reportsTo, person }`. */
export function positionWindow(app, id = null, preset = {}, anchor = null) {
  const s = app.structure;
  const p = id ? s.position(id) : { name: preset.name ?? '', roleId: null, unitId: preset.unitId || s.rootUnits[0], parentIsDefault: !preset.reportsTo, parentId: preset.reportsTo ?? null };
  if (!p.unitId) {
    app.toast(et('unit_first'), 'warning');
    return null;
  }
  let ownRole = Boolean(id);
  const name = textInput(p.name, { placeholder: et('position_name_placeholder') });
  const role = selectInput(roleOptions(s), p.roleId ?? roleFor(s, p.name), () => { ownRole = true; });
  const unit = selectInput(unitOptions(s), p.unitId);
  const before = id ? placeOf(s, id) : '';
  const place = selectInput(places(), id ? before : preset.place ?? '');
  const reports = selectInput([['', et('manager_default')], ...managerOptions(s, new Set(id ? [id, ...s.below(id)] : []))], p.parentIsDefault ? '' : p.parentId);
  const count = id ? null : textInput('1', { type: 'number', min: 1, max: 30, step: 1 });
  const person = id ? null : personInput(app, { value: preset.person ?? null, none: et('leave_vacancy'), external: true, freeFirst: true });
  name.addEventListener('input', () => { if (!ownRole) role.value = roleFor(s, name.value) ?? ''; });

  return openForm({
    title: id ? et('position_title', { position: p.name }) : et('position_new_title'), icon: 'briefcase', anchor, submitLabel: et(id ? 'save_fields' : 'position_add'),
    sections: [formGrid([
      [et('name'), name],
      [et('role'), role, et('role_hint')],
      [et('unit'), unit],
      [et('place'), place],
      [et('reports_to'), reports],
      count && [et('how_many'), count],
      person && [et('person'), person],
    ])],
    submit: async () => {
      const title = name.value.trim();
      const many = id ? 1 : Math.max(1, Math.min(30, Math.round(Number(count.value)) || 1));
      need(title, 'position_name_needed');
      need(many === 1 || !person.value, 'one_person_one_position');
      need(many === 1 || place.value !== 'head', 'one_head');
      const line = reports.value || null;
      const unitId = unit.value;
      if (id) {
        await app.change(et('done.changed', { name: title }), (now) => {
          const moved = unitId !== p.unitId;
          const ops = [...updatePosition(now, id, { name: title, roleId: role.value || null }), ...(moved ? transferPosition(id, unitId) : [])];
          if (moved) {
            // A move to another unit ends the leading of the old one and the line of its own.
            const staff = place.value === 'staff';
            ops.push(...updatePosition(now, id, { isStaff: staff }));
            if (place.value === 'head') ops.push({ kind: 'headSet', unitId, headPositionId: id });
            if (place.value === 'deputy') ops.push(...setDeputies(unitId, [...now.unit(unitId).deputyIds, id]));
            return line ? [...ops, ...setLine(id, line)] : ops;
          }
          const was = p.parentIsDefault ? null : p.parentId;
          return [...ops, ...setPlace(now, id, place.value), ...(line === was ? [] : setLine(id, line))];
        }, { select: { kind: 'position', id }, strict: true });
        return;
      }
      const ids = Array.from({ length: many }, () => tempId('p'));
      await app.change(many > 1 ? et('done.positions_new', { count: many, position: title }) : et('done.position_new', { position: title }), (now) => [
        ...ids.map((x) => createPosition(x, { unitId, name: title, roleId: role.value || null, staff: place.value === 'staff', parentId: line })),
        ...(place.value === 'head' ? setHead(now, unitId, ids[0]) : []),
        ...(place.value === 'deputy' ? setDeputies(unitId, [...now.unit(unitId).deputyIds, ...ids]) : []),
        ...(person.value ? assignPerson(now, ids[0], person.value, { share: shareLeft(now, person.value) }) : []),
      ], { select: { kind: 'position', id: ids[0] }, strict: true });
    },
  });
}

// ---- who holds a position -----------------------------------------------------------------------------

/** A person without an account; `done({ key, name, op })` gets who was entered. */
function externalWindow(done) {
  const name = textInput('');
  const email = textInput('', { type: 'email' });
  const company = textInput('');
  return openForm({
    title: et('external_title'), icon: 'user', size: 'sm', submitLabel: et('add'),
    sections: [formGrid([[et('full_name'), name], [et('email'), email], [et('company'), company]]), hint(et('external_note'))],
    submit: async () => {
      const full = name.value.trim();
      const address = email.value.trim();
      need(full.split(/\s+/).length > 1, 'full_name_needed');
      need(!address || /^\S+@\S+\.\S+$/.test(address), 'email_wrong');
      const id = tempId('x');
      done({ key: `external:${id}`, name: full, note: company.value.trim(), op: createExternal(id, { name: full, email: address, note: company.value.trim() }) });
    },
  });
}

/** Puts a person on a position; the one who holds it goes the same day. */
export function assignWindow(app, positionId, { person = null, anchor = null } = {}) {
  const s = app.structure;
  const p = s.position(positionId);
  const holder = s.holder(positionId);
  const added = new Map();
  const isMain = (key) => !(s.person(key)?.assignments ?? []).some((a) => a.primary && a.positionId !== positionId);
  const shareInput = (n) => String(n).replace('.', ',');
  const share = textInput(shareInput(holder?.share ?? (person ? shareLeft(s, person, positionId) : 1)), { inputmode: 'decimal' });
  const type = selectInput(assignmentTypes(), 'permanent');
  const main = toggleInput(!person || isMain(person), et('main_position_of'));
  const over = document.createElement('tf-alert');
  over.setAttribute('tone', 'warning');
  over.hidden = true;
  const sum = () => {
    const total = who.value ? Math.round((s.load(who.value, positionId) + (parseShare(share.value) ?? 0)) * 100) : 0;
    over.hidden = total <= 100;
    if (total > 100) over.setAttribute('message', et('overbooked_note', { person: added.get(who.value)?.name ?? app.personName(who.value), share: shareText(total / 100, et) }));
  };
  const who = personInput(app, {
    value: person, external: true, freeFirst: true, skip: holder ? [holder.key] : [],
    changed: (key) => {
      main.toggleAttribute('checked', isMain(key));
      if (!holder) share.value = shareInput(shareLeft(s, key, positionId));
      sum();
    },
  });
  share.addEventListener('input', sum);
  sum();
  return openForm({
    title: et(holder ? 'assign_change_title' : 'assign_title', { position: p.name }), icon: 'user-plus', anchor,
    submitLabel: et(holder ? 'person_change_submit' : 'person_assign_submit'),
    note: holder ? { tone: 'info', text: et('assign_note', { person: holder.name }) } : null,
    extras: [{
      id: 'external', label: et('external_add'), icon: 'plus',
      run: () => externalWindow((x) => {
        added.set(x.key, x);
        who.add(x);
        type.value = 'contractor';
      }),
    }],
    sections: [formGrid([
      [et('person'), who],
      [et('assignment_kind'), type],
      [et('job_share'), share],
      ['', main, et('main_position_hint')],
    ]), over],
    submit: async () => {
      need(who.value, 'person_needed');
      const part = parseShare(share.value);
      need(part, 'share_range');
      const key = who.value;
      const newcomer = added.get(key);
      await app.change(et('done.assigned', { person: newcomer?.name ?? app.personName(key), position: p.name }), (now) => [
        ...(newcomer ? [newcomer.op] : []),
        ...assignPerson(now, positionId, key, { type: type.value, share: part, primary: main.checked || !now.person(key) }),
      ], { select: { kind: 'position', id: positionId }, strict: true });
    },
  });
}

// ---- several positions at once ---------------------------------------------------------------------------

/** One choice for the positions `ids`: `options` as in a select, `build(structure, ids, value)` the operations. */
export function choiceWindow(app, { ids, title, icon, label, options, submitLabel, done, build, anchor, after }) {
  const choice = selectInput(options, options[0]?.[0]);
  return openForm({
    title, icon, size: 'sm', anchor, submitLabel, sections: [formGrid([[label, choice]])],
    submit: async () => {
      await app.change(done(ids.length, choice.value), (now) => build(now, ids, choice.value), { strict: true });
      after();
    },
  });
}

// ---- what goes away ------------------------------------------------------------------------------------------

export function removeUnitWindow(app, unitId, anchor = null) {
  const s = app.structure;
  const u = s.unit(unitId);
  const units = s.subtree(unitId).length - 1;
  const positions = s.positionsIn(unitId, true).length;
  const people = s.peopleIn(unitId).size;
  const run = (mode, strict) => app.change(et('done.unit_removed', { unit: u.name }), (now) => removeUnit(now, unitId, mode), { strict });
  if (!units && !positions) {
    run('all', false);
    return null;
  }
  const mode = choiceInput([
    ...(u.parentId ? [{ value: 'up', title: et('remove_up'), text: et('remove_up_text', { unit: s.unit(u.parentId).name }) }] : []),
    { value: 'all', title: et('remove_all'), text: et(people ? 'remove_all_text' : 'remove_all_nobody') },
  ], u.parentId ? 'up' : 'all', et('remove_unit_title', { unit: u.name }));
  return openForm({
    title: et('remove_unit_title', { unit: u.name }), icon: 'trash', anchor, submitLabel: et('remove_unit'), submitVariant: 'danger',
    sections: [
      block(`<p>${escapeHtml(et('remove_unit_what', { units: et('units_count', { count: units }), positions: et('positions_count', { count: positions }), people: et('people_count', { count: people }) }))}</p>`),
      mode,
    ],
    submit: () => run(mode.value, true).then(() => null),
  });
}

export function closePositionsWindow(app, ids, anchor = null) {
  const s = app.structure;
  const one = ids.length === 1 ? s.position(ids[0]) : null;
  const held = ids.filter((id) => s.holder(id));
  const reports = new Set(ids.flatMap((id) => s.position(id).reportIds).filter((id) => !ids.includes(id))).size;
  const run = (strict) => app.change(one ? et('done.position_closed', { position: one.name }) : et('done.positions_closed', { count: ids.length }), (now) => closePositions(now, ids), { strict });
  if (one && !held.length && !reports) {
    run(false);
    return null;
  }
  const lines = one ? held.map((id) => {
    const holder = s.holder(id);
    return et(s.person(holder.key).assignments.length > 1 ? 'close_loses_one' : 'close_loses', { person: holder.name });
  }) : ids.map((id) => positionLabel(s, id, et));
  if (reports) lines.push(et('close_reports', { count: reports }));
  return openForm({
    title: one ? et('close_title', { position: one.name }) : et('close_many_title', { count: ids.length }), icon: 'trash', size: 'sm', anchor,
    submitLabel: et(one ? 'close_submit' : 'close_many_submit'), submitVariant: 'danger', sections: [listOf(lines)],
    submit: async () => {
      await run(true);
      app.multi.clear();
    },
  });
}

// ---- photo -------------------------------------------------------------------------------------------------------

/** Lets a picture be chosen and saves its middle as the photo of a person. */
export function choosePhoto(app, key) {
  const input = document.createElement('input');
  input.type = 'file';
  input.accept = 'image/png,image/jpeg,image/webp';
  input.addEventListener('change', async () => {
    let image;
    try {
      image = await squareJpeg(input.files[0]);
    } catch {
      app.toast(et('photo_unreadable'), 'warning');
      return;
    }
    await savePhoto(app, key, image);
  });
  input.click();
}

/** `image` = the bytes, or null to remove the photo. */
export async function savePhoto(app, key, image) {
  try {
    await app.send('orgPhotoSetRequest', { subject: subjectOf(key), image });
    await app.reload();
    app.toast(et(image ? 'photo_saved' : 'photo_removed'), 'success');
  } catch (err) {
    app.fail(err);
  }
}
