// =============================================================================
// File: modules/org-structure/restore.js
// Description: The operations that make the current structure look like an
//   earlier one. What still exists is changed back, what was closed is made
//   again (it gets a new identity, its history stays closed), what has come
//   since is closed. Pure.
// =============================================================================

import {
  createPosition, createUnit, setDeputies, setLine, subjectOf, tempId, transferPosition, updateAssignment, updatePosition, updateUnit,
} from '/js/modules/org-structure/edit-ops.js';

const same = (a, b) => a.length === b.length && a.every((x, i) => x === b[i]);

/** From the structure `now` back to `then`, both as `Structure`. */
export function restoreOps(now, then) {
  const units = new Map([...then.units.keys()].map((id) => [id, now.unit(id) ? id : tempId('u')]));
  const positions = new Map([...then.positions.keys()].map((id) => [id, now.position(id) ? id : tempId('p')]));
  const topDown = then.unitsInOrder();
  const gone = [...now.positions.keys()].filter((id) => !then.position(id));
  const ops = [];

  // Nobody leads, stands in or has a line of their own while things move; the old ones are set at the end.
  for (const u of now.units.values()) {
    const old = then.unit(u.id);
    if (u.headId && u.headId !== old?.headId) ops.push({ kind: 'headSet', unitId: u.id, headPositionId: null });
    if (u.deputyIds.length && !same(u.deputyIds, old?.deputyIds ?? [])) ops.push(...setDeputies(u.id, []));
  }
  for (const p of now.positions.values()) {
    const old = then.position(p.id);
    if (!p.parentIsDefault && (!old || old.parentIsDefault || old.parentId !== p.parentId)) ops.push(...setLine(p.id, null));
    for (const id of p.functionalIds) if (!old?.functionalIds.includes(id)) ops.push({ kind: 'functionalLineEnd', positionId: p.id, parentPositionId: id });
  }

  for (const id of topDown) {
    const old = then.unit(id);
    const parentId = units.get(old.parentId) ?? null;
    if (!now.unit(id)) ops.push(createUnit(units.get(id), { name: old.name, shortName: old.short, code: old.code, typeId: now.types.has(old.typeId) ? old.typeId : null, parentId, color: old.color }));
  }
  // A unit may have to leave its own branch first, so everything that changes its place goes through the top.
  const moved = topDown.filter((id) => now.unit(id) && (now.unit(id).parentId ?? null) !== (then.unit(id).parentId ?? null));
  for (const id of moved) if (now.unit(id).parentId) ops.push({ kind: 'unitMove', unitId: id, newParentUnitId: null });
  for (const id of moved) if (then.unit(id).parentId) ops.push({ kind: 'unitMove', unitId: id, newParentUnitId: units.get(then.unit(id).parentId) });

  for (const old of then.positions.values()) {
    const p = now.position(old.id);
    const roleId = now.roles.has(old.roleId) ? old.roleId : null;
    if (!p) {
      ops.push(createPosition(positions.get(old.id), { unitId: units.get(old.unitId), name: old.name, code: old.code, roleId, staff: old.staff }));
      continue;
    }
    if (p.unitId !== old.unitId) ops.push(...transferPosition(p.id, units.get(old.unitId)));
    ops.push(...updatePosition(now, p.id, { name: old.name, code: old.code, roleId, isStaff: old.staff }));
  }

  // Everybody leaves before anybody takes a place, so no share or main position is counted twice.
  const again = [];
  for (const old of then.positions.values()) {
    const held = now.position(old.id)?.assignments ?? [];
    for (const a of held) if (!old.assignments.some((x) => x.key === a.key)) ops.push({ kind: 'assignmentEnd', assignmentId: a.id });
    for (const a of old.assignments) {
      const own = held.find((x) => x.key === a.key);
      if (own) again.push(...updateAssignment(own, { assignmentType: a.type, share: a.share, isPrimary: a.primary }));
      else again.push({ kind: 'assign', tempId: tempId('a'), positionId: positions.get(old.id), subject: subjectOf(a.key), assignmentType: a.type, share: a.share, isPrimary: a.primary });
    }
  }
  for (const id of gone) ops.push({ kind: 'positionEnd', positionId: id });
  for (const root of now.rootUnits) for (const id of now.subtree(root).reverse()) if (!then.unit(id)) ops.push({ kind: 'unitEnd', unitId: id });
  // Losing the main position comes before gaining it.
  ops.push(...again.sort((a, b) => Number(a.isPrimary === true) - Number(b.isPrimary === true)));

  // Codes and names last: another unit may have held them until now.
  for (const id of topDown) {
    const old = then.unit(id);
    const u = now.unit(id);
    const to = (list) => list.map((x) => positions.get(x));
    if (u) ops.push(...updateUnit(now, id, { name: old.name, shortName: old.short, code: old.code, typeId: now.types.has(old.typeId) ? old.typeId : null, color: old.color }));
    if (old.headId && u?.headId !== old.headId) ops.push({ kind: 'headSet', unitId: units.get(id), headPositionId: positions.get(old.headId) });
    if (old.deputyIds.length && !same(u?.deputyIds ?? [], old.deputyIds)) ops.push(...setDeputies(units.get(id), to(old.deputyIds)));
  }
  for (const old of then.positions.values()) {
    const p = now.position(old.id);
    if (!old.parentIsDefault && old.parentId && (!p || p.parentIsDefault || p.parentId !== old.parentId)) ops.push(...setLine(positions.get(old.id), positions.get(old.parentId)));
    for (const id of old.functionalIds) {
      if (!p?.functionalIds.includes(id)) ops.push({ kind: 'reportingLineSet', positionId: positions.get(old.id), parentPositionId: positions.get(id), lineKind: 'functional', priority: 0 });
    }
  }
  return ops;
}
