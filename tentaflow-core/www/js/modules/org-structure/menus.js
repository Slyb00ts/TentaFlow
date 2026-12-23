// =============================================================================
// File: modules/org-structure/menus.js
// Description: What the menus of the structure screen offer: of a unit, a
//   position, the day, adding, the view. Every entry calls the state (app.js)
//   or names an action of the screen, so a menu and a button do the same.
// =============================================================================

import { formatDay } from '/js/lib/date-format.js';
import { openActionMenu } from '/js/lib/actions/index.js';
import { unitColors } from '/js/components/org-chart/layout.js';
import { positionLabel } from '/js/modules/org-structure/diff.js';
import { copyPosition, copyUnit, placeOf, setPlace, transferPosition } from '/js/modules/org-structure/edit-ops.js';
import { et } from '/js/modules/org-structure/texts.js';

/** Opens a menu of the screen, under the caption `title` when it has one. */
export const openMenu = (anchor, items, title = '') => openActionMenu(anchor, [...(title ? [{ header: title }] : []), ...items.filter(Boolean)], '', { cls: 'os-menu' });

const LINE = { separator: true };

const act = (app, label, icon, name, id, extra = {}) => ({ label, icon, run: () => app.act(name, id), ...extra });

const openDetails = (app, kind, id) => ({
  label: et('details'), icon: 'info',
  run: () => {
    if (app.view === 'chart') app.show(kind, id);
    else app.select({ kind, id });
    app.screen.openPanel(true);
  },
});

function unitChoices(s, ids, run) {
  const colors = unitColors(s);
  return ids.map((id) => ({ label: s.unit(id).name, swatch: colors.get(id), run: () => run(id) }));
}

export function unitMenu(app, id) {
  const s = app.structure;
  const u = s.unit(id);
  const { edit, focus } = app.options;
  const common = [
    u.parentId && focus !== id && act(app, et('menu_branch'), 'focus', 'branch', id),
    act(app, et('menu_people'), 'table', 'unit-people', id),
    act(app, et('menu_export'), 'download', 'export', id),
  ];
  if (!edit) {
    return [
      openDetails(app, 'unit', id),
      app.isAdmin && !app.preview && !app.past && { label: et('menu_edit'), icon: 'edit', run: async () => { await app.startEdit(); if (app.structure.unit(id)) app.act('edit-unit', id); } },
      ...common,
    ].filter(Boolean);
  }
  const siblings = u.parentId ? s.unit(u.parentId).childIds : s.rootUnits;
  const at = siblings.indexOf(id);
  const targets = s.unitsInOrder().filter((x) => !s.unitMoveRefusal(id, x));
  return [
    act(app, et('menu_edit'), 'edit', 'edit-unit', id),
    act(app, et('menu_rename'), 'type', 'rename-unit', id, { shortcut: 'F2' }),
    LINE,
    act(app, et('add_position'), 'user-plus', 'new-position', id),
    act(app, et('menu_add_unit'), 'plus', 'add-child', id),
    { label: et('menu_move_under'), icon: 'move', title: et('new_parent_unit'), items: [...(u.parentId ? [{ label: et('top_level'), icon: 'arrow-up', run: () => app.moveUnitTo(id, null) }] : []), ...unitChoices(s, targets, (to) => app.moveUnitTo(id, to))] },
    at > 0 && { label: et('menu_before'), icon: 'arrow-left', run: () => app.shiftUnit(id, -1) },
    at < siblings.length - 1 && { label: et('menu_after'), icon: 'arrow-right', run: () => app.shiftUnit(id, 1) },
    { label: et('menu_copy_unit'), icon: 'copy', run: () => duplicateUnit(app, id) },
    LINE,
    ...common,
    LINE,
    act(app, et('menu_remove'), 'trash', 'remove-unit', id, { danger: true, shortcut: 'Del' }),
  ].filter(Boolean);
}

async function duplicateUnit(app, id) {
  const { name } = app.structure.unit(id);
  let copy = null;
  await app.change(et('done.unit_copied', { unit: name }), (s) => {
    const made = copyUnit(s, id, et('copy_name', { name }));
    copy = made.id;
    return made.ops;
  });
  if (copy && app.structure.unit(copy)) app.show('unit', copy);
}

async function duplicatePosition(app, id) {
  let copy = null;
  await app.change(et('done.position_new', { position: app.structure.position(id).name }), (s) => {
    const made = copyPosition(s, id);
    copy = made.id;
    return made.ops;
  });
  if (copy && app.structure.position(copy)) app.show('position', copy);
}

export function positionMenu(app, id) {
  const s = app.structure;
  const p = s.position(id);
  const holder = s.holder(id);
  const label = positionLabel(s, id, et);
  const place = placeOf(s, id);
  const { edit } = app.options;
  const account = holder?.key.startsWith('user:');
  const own = Boolean(holder) && s.isMe(holder.key);
  const live = !app.preview && !app.past;
  const put = (next) => app.change(et(`done.place_${next || 'member'}`, { position: label }), (now) => setPlace(now, id, next));
  return [
    ...(edit ? [
      { label: et('menu_mark'), icon: 'check-square', checked: app.multi.has(id), run: () => app.onMulti(id) },
      act(app, et(holder ? 'menu_person_change' : 'menu_person_assign'), 'user-plus', 'assign', id),
      holder && act(app, et('person_free'), 'user', 'free-position', id),
      act(app, et('menu_edit'), 'edit', 'edit-position', id),
      LINE,
      place !== 'head' && { label: et('menu_head'), icon: 'crown', run: () => put('head') },
      place !== 'head' && { label: et('menu_deputy'), icon: 'users', checked: place === 'deputy', run: () => put(place === 'deputy' ? '' : 'deputy') },
      place !== 'head' && { label: et('menu_staff'), icon: 'share', checked: place === 'staff', run: () => put(place === 'staff' ? '' : 'staff') },
      {
        label: et('menu_move_to'), icon: 'move', title: et('unit_new_title'),
        items: unitChoices(s, s.unitsInOrder().filter((x) => x !== p.unitId), (to) => app.change(et('done.position_moved', { position: label, unit: s.unit(to).name }), () => transferPosition(id, to))),
      },
      { label: et('menu_copy_position'), icon: 'copy', run: () => duplicatePosition(app, id) },
      LINE,
    ] : [openDetails(app, 'position', id)]),
    p.parentId && { label: et('menu_managers'), icon: 'arrow-up', run: () => app.show('position', id, { path: true }) },
    account && live && (app.isAdmin || own) && act(app, et('menu_absence'), 'calendar', 'add-absence', holder.key),
    account && live && (app.isAdmin || own) && act(app, et('menu_cover'), 'users', 'add-cover', holder.key),
    account && !edit && (app.isAdmin || own) && act(app, et('menu_who_sees'), 'eye', 'who-sees', holder.key),
    account && live && app.isAdmin && !edit && !app.departureOf(holder.key) && act(app, et('menu_departure'), 'move', 'departure', holder.key),
    ...(edit ? [LINE, act(app, et('menu_close'), 'trash', 'close-position', id, { danger: true, shortcut: 'Del' })] : []),
  ].filter(Boolean);
}

export const addMenu = (app) => [
  act(app, et('add_unit_menu'), 'sitemap', 'new-unit', app.unitInHand() ?? ''),
  act(app, et('add_position_menu'), 'briefcase', 'new-position', app.unitInHand() ?? ''),
  LINE,
  act(app, et('paste_menu'), 'list-bullets', 'paste', ''),
  act(app, et('import_menu'), 'upload', 'import', ''),
  act(app, et('template_menu'), 'layers', 'template', ''),
];

/** Today, the approved plans ahead, the last days something changed (`{ day, title }`), and any other day. */
export function dayMenu(app, changedDays) {
  const plans = [
    ...app.plans.filter((p) => p.state === 'applied').map((p) => ({ day: p.effectiveDate, name: p.name })),
    ...app.departures.map((x) => ({ day: x.date, name: et('departure_of', { person: app.personName(`user:${x.userId}`) }) })),
  ].filter((x) => x.day > app.today).sort((a, b) => a.day.localeCompare(b.day));
  return [
    { label: et('today_is', { date: formatDay(app.today) }), icon: 'calendar', run: () => app.showDay(null) },
    plans.length && { header: et('approved_plans') },
    ...plans.map(({ day, name }) => ({ label: `${formatDay(day)}: ${name}`, icon: 'forward', run: () => app.showDay(day) })),
    changedDays.length && { header: et('before') },
    ...changedDays.map(({ day, title }) => ({ label: `${formatDay(day)}: ${title}`, icon: 'history', run: () => app.showDay(day) })),
    LINE,
    act(app, et('other_day'), 'search', 'other-day', ''),
  ].filter(Boolean);
}

export function viewMenu(app) {
  const { options } = app;
  const levels = [['auto', 'detail_auto'], ['0', 'detail_names'], ['1', 'detail_faces'], ['2', 'detail_all']];
  return [
    { label: et('detail'), icon: 'layout-rows', items: levels.map(([value, key]) => ({ label: et(key), checked: String(options.detail) === value, run: () => app.setOption('detail', value) })) },
    { label: et('horizontal'), icon: 'layout-columns', checked: options.horizontal, run: () => app.setOption('horizontal') },
    { label: et('functional_lines'), icon: 'link', checked: options.functional, run: () => app.setOption('functional') },
    { label: et('open_to'), icon: 'layers', items: [1, 2, 3, 0].map((level) => ({ label: et(`open_to_${level || 'all'}`), run: () => app.openTo(level) })) },
    LINE,
    act(app, et('export_menu'), 'download', 'export', options.focus ?? ''),
  ];
}

/** Who leads the unit: one of its people, or a new position. */
export const headMenu = (app, unitId) => [
  ...app.structure.unit(unitId).positionIds.map((id) => ({
    label: positionLabel(app.structure, id, et), icon: 'user',
    run: () => app.change(et('done.place_head', { position: positionLabel(app.structure, id, et) }), (s) => setPlace(s, id, 'head')),
  })),
  LINE,
  act(app, et('head_new_menu'), 'plus', 'new-head', unitId),
];

/** A person without a position, as the list shows them. */
export function personMenu(app, key) {
  const account = key.startsWith('user:');
  const live = !app.preview && !app.past;
  const items = [
    app.isAdmin && live && act(app, et('menu_place'), 'user-plus', 'place-person', key),
    account && live && (app.isAdmin || app.structure.isMe(key)) && act(app, et('menu_absence'), 'calendar', 'add-absence', key),
    account && (app.isAdmin || app.structure.isMe(key)) && act(app, et('menu_who_sees'), 'eye', 'who-sees', key),
    account && live && app.isAdmin && !app.departureOf(key) && act(app, et('menu_departure'), 'move', 'departure', key),
  ].filter(Boolean);
  return items.length ? items : [{ label: et('no_actions'), icon: 'info', disabled: true, run() {} }];
}

/** Where to put a person dragged by nobody: the vacancies, or a new position. */
export function vacancyMenu(app, key) {
  const s = app.structure;
  const vacant = [...s.positions.values()].filter((p) => s.vacant(p.id)).slice(0, 12);
  return [
    ...(vacant.length ? vacant.map((p) => ({ label: `${p.name}, ${s.unit(p.unitId).name}`, icon: 'user', run: () => app.act('assign', p.id, null, { person: key }) })) : [{ label: et('no_vacancies'), icon: 'info', disabled: true }]),
    LINE,
    { label: et('add_position_window'), icon: 'plus', run: () => app.act('new-position', app.unitInHand(), null, { person: key }) },
  ];
}
