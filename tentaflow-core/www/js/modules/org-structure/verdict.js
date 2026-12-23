// =============================================================================
// File: modules/org-structure/verdict.js
// Description: What a card dropped on another one would do: `{ ok, text }` for
//   the note beside the pointer, with `label` + `ops` of the change, or `ask`
//   when a window has to be opened first. Pure apart from the texts of `t`.
// =============================================================================

import {
  assignPerson, moveUnit, setManager, setOrder, shareLeft, transferPosition,
} from '/js/modules/org-structure/edit-ops.js';
import { positionLabel } from '/js/modules/org-structure/diff.js';

/** `source` = `{ kind: 'unit'|'position'|'many'|'person', id }`, `target` = `{ kind: 'unit'|'position', id }`. */
export function dropVerdict(s, mode, source, target, t) {
  const refuse = (key) => ({ ok: false, text: t(`refusal.${key}`) });
  const unitId = target.kind === 'unit' ? target.id : s.position(target.id).unitId;
  const unit = s.unit(unitId);

  if (source.kind === 'unit') {
    const why = s.unitMoveRefusal(source.id, unitId);
    if (why) return refuse(why);
    const text = t('drop.under', { unit: unit.name });
    return { ok: true, text, label: t('done.unit_moved', { unit: s.unit(source.id).name, target: unit.name }), ops: () => moveUnit(source.id, unitId) };
  }

  if (source.kind === 'person') {
    if (target.kind === 'unit') return { ok: true, text: t('drop.new_position_in', { unit: unit.name }), ask: { window: 'position', unitId, person: source.id } };
    const position = s.position(target.id);
    if (position.assignments.some((a) => a.key === source.id)) return refuse('person_here');
    const holder = s.holder(target.id);
    if (holder) return { ok: true, text: t('drop.instead_of', { name: holder.name }), ask: { window: 'assign', positionId: target.id, person: source.id } };
    return {
      ok: true, text: t('drop.takes', { position: position.name }), label: t('done.assigned', { person: source.name, position: position.name }),
      ops: () => assignPerson(s, target.id, source.id, { share: shareLeft(s, source.id) }),
    };
  }

  if (source.kind === 'many') {
    const moving = source.id.filter((id) => s.position(id) && s.position(id).unitId !== unitId);
    if (!moving.length) return refuse('all_in_unit');
    const text = t('drop.many_to', { count: moving.length, unit: unit.name });
    return { ok: true, text, label: text, ops: () => moving.flatMap((id) => transferPosition(id, unitId)) };
  }

  const position = s.position(source.id);
  const label = positionLabel(s, source.id, t);
  if (target.kind === 'unit' || (mode === 'units' && position.unitId !== unitId)) {
    if (position.unitId === unitId) return refuse('in_unit');
    return {
      ok: true, text: t('drop.to_unit', { unit: unit.name }), label: t('done.position_moved', { position: label, unit: unit.name }),
      ops: () => transferPosition(source.id, unitId),
    };
  }
  if (mode === 'units') {
    if (source.id === target.id) return refuse('self_position');
    // Inside one card a drop changes the order; the head and the deputies have their own places on it.
    const order = unit.positionIds.filter((id) => id !== source.id);
    order.splice(order.indexOf(target.id), 0, source.id);
    return {
      ok: true, text: t('drop.before', { name: s.holder(target.id)?.name ?? s.position(target.id).name }), label: t('done.order'),
      ops: () => setOrder('position', order),
    };
  }
  const why = s.managerRefusal(source.id, target.id);
  if (why) return refuse(why);
  const manager = positionLabel(s, target.id, t);
  const below = s.below(source.id).length;
  return {
    ok: true, text: t('drop.manager', { manager }),
    label: below ? t('done.manager_with', { manager, count: below }) : t('done.manager', { manager }),
    ops: () => setManager(s, source.id, target.id),
  };
}

