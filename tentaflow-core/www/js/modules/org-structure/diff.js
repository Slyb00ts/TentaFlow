// =============================================================================
// File: modules/org-structure/diff.js
// Description: What changed between two pictures of the structure (structure.js),
//   in the words of the screen: the list the editor shows before saving and the
//   dots on the changed cards. Pure apart from the texts it asks `t` for.
// =============================================================================

import { I18n } from '/js/i18n.js';

const sameList = (a, b) => a.length === b.length && a.every((x, i) => x === b[i]);

/** "Architekt (Anna Nowak)" or "Architekt (wakat)". */
export function positionLabel(s, id, t) {
  const p = s.position(id);
  if (!p) return t('none');
  return `${p.name} (${s.holder(id)?.name ?? t('vacancy')})`;
}

/** "0,5 etatu", "1 etat" in the language of the interface. */
export function shareText(share, t) {
  const count = Math.round(share * 100) / 100;
  return count % 1 ? t('share_part', { share: count.toLocaleString(I18n.getLanguage()) }) : t('share_whole', { count });
}

/**
 * The differences as `{ op: '+'|'~'|'-', kind: 'unit'|'position'|'type', id, unitId, text, was, now }`;
 * `kind` and `id` say what to show, `unitId` the unit to show when the thing itself is gone.
 */
export function diffStructures(a, b, t) {
  const out = [];
  const unitName = (s, id) => s.unit(id)?.name ?? t('top_level');
  const typeName = (s, id) => s.types.get(id)?.name ?? t('none');
  const roleName = (s, id) => s.roles.get(id)?.name ?? t('none');
  const yesNo = (value) => t(value ? 'yes' : 'no');
  const list = (s, ids) => ids.map((id) => positionLabel(s, id, t)).join(', ') || t('none');
  const add = (op, kind, id, unitId, key, name, was = '', now = '') => out.push({ op, kind, id, unitId, text: t(`diff.${key}`, { name }), was, now });

  // Things are listed the way the chart shows them, from the top of each branch down.
  const unitsOf = (s) => s.unitsInOrder().map((id) => s.unit(id));
  const positionsOf = (s) => [...s.rootPositions, ...unitsOf(s).flatMap((u) => u.positionIds)].map((id) => s.position(id));

  for (const type of b.types.values()) if (!a.types.has(type.id)) add('+', 'type', type.id, null, 'type_new', type.name);
  for (const u of unitsOf(b)) {
    const o = a.unit(u.id);
    const change = (key, was, now) => { if (was !== now) add('~', 'unit', u.id, u.id, key, u.name, was || t('none'), now || t('none')); };
    if (!o) {
      add('+', 'unit', u.id, u.id, 'unit_new', u.name, '', t('diff.under', { unit: unitName(b, u.parentId) }));
      continue;
    }
    change('unit_name', o.name, u.name);
    change('unit_short', o.short, u.short);
    if (o.parentId !== u.parentId) change('unit_moved', unitName(a, o.parentId), unitName(b, u.parentId));
    if (o.typeId !== u.typeId) change('unit_type', typeName(a, o.typeId), typeName(b, u.typeId));
    if (o.headId !== u.headId) change('unit_head', positionLabel(a, o.headId, t), positionLabel(b, u.headId, t));
    if (!sameList(o.deputyIds, u.deputyIds)) add('~', 'unit', u.id, u.id, 'unit_deputies', u.name, list(a, o.deputyIds), list(b, u.deputyIds));
    change('unit_code', o.code, u.code);
    if (o.color !== u.color) add('~', 'unit', u.id, u.id, 'unit_color', u.name);
  }
  for (const u of unitsOf(a)) if (!b.unit(u.id)) add('-', 'unit', u.id, u.parentId, 'unit_closed', u.name, unitName(a, u.parentId));

  for (const p of positionsOf(b)) {
    const o = a.position(p.id);
    if (!o) {
      add('+', 'position', p.id, p.unitId, 'position_new', p.name, '', unitName(b, p.unitId));
      continue;
    }
    const change = (key, was, now, name = positionLabel(b, p.id, t)) => { if (was !== now) add('~', 'position', p.id, p.unitId, key, name, was || t('none'), now || t('none')); };
    change('position_name', o.name, p.name, p.name);
    change('position_code', o.code, p.code);
    if (o.unitId !== p.unitId) change('position_moved', unitName(a, o.unitId), unitName(b, p.unitId));
    if (o.roleId !== p.roleId) change('position_role', roleName(a, o.roleId), roleName(b, p.roleId));
    change('position_staff', yesNo(o.staff), yesNo(p.staff));
    // The new manager of a position that changed its unit follows from the unit.
    if (o.unitId === p.unitId && o.parentId !== p.parentId) change('position_manager', positionLabel(a, o.parentId, t), positionLabel(b, p.parentId, t));
    if (!sameList(o.functionalIds, p.functionalIds)) change('position_functional', list(a, o.functionalIds), list(b, p.functionalIds));
  }
  for (const p of positionsOf(a)) if (!b.position(p.id)) add('-', 'position', p.id, p.unitId, 'position_closed', p.name, unitName(a, p.unitId));

  for (const p of positionsOf(b)) {
    const before = a.position(p.id)?.assignments ?? [];
    const terms = (x) => [t(`assignment_${x.type}`), shareText(x.share, t), x.primary ? t('main') : ''].filter(Boolean).join(', ');
    for (const x of p.assignments) {
      const o = before.find((y) => y.key === x.key);
      if (!o) add('+', 'position', p.id, p.unitId, 'person_takes', `${x.name}: ${p.name}`, '', terms(x));
      else if (terms(o) !== terms(x)) add('~', 'position', p.id, p.unitId, 'person_terms', `${x.name}, ${p.name}`, terms(o), terms(x));
    }
    for (const o of before) if (!p.assignments.some((x) => x.key === o.key)) add('-', 'position', p.id, p.unitId, 'person_leaves', `${o.name}: ${p.name}`, terms(o));
  }
  return out;
}
