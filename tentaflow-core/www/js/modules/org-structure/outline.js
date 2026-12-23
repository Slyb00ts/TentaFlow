// =============================================================================
// File: modules/org-structure/outline.js
// Description: A structure written as a list: indents make the tree, a line with
//   lines under it is a unit, any other line a position, and what stands after
//   a colon is the person. Pasted lists and the ready templates both come
//   through here and become operations of the draft. Pure.
// =============================================================================

import { UNIT_COLORS } from '/js/components/org-chart/layout.js';
import {
  codeFor, createPosition, createUnit, assignPerson, roleFor, setDeputies, shareLeft, tempId,
} from '/js/modules/org-structure/edit-ops.js';
import { parseSeat } from '/js/modules/org-structure/seat.js';
import { fold } from '/js/modules/org-structure/structure.js';

const indentOf = (line) => line.match(/^[\t ]*/)[0].replace(/\t/g, '  ').length;

/** The type whose name starts the name of a unit ("Dział Sprzedaży" -> Dział). */
const typeByName = (types, name) => types.find((x) => `${fold(name)} `.startsWith(`${fold(x.name)} `)) ?? null;

/**
 * The lines as entries in their order. A unit: `{ kind: 'unit', name, typeId, depth, parent, positions }`; a position:
 * `{ kind: 'position', name, who, person, matches, depth, parent, head, problem }` with `problem` `no_unit` or `no_name`.
 */
export function parseOutline(text, { types, people = [] }) {
  const lines = String(text).split('\n').filter((l) => l.trim());
  const out = [];
  const open = [];
  lines.forEach((line, i) => {
    const indent = indentOf(line);
    const words = line.trim().replace(/^[-*•]\s*/, '');
    while (open.length && open[open.length - 1].indent >= indent) open.pop();
    const parent = open[open.length - 1] ?? null;
    const type = typeByName(types, words);
    const hasBelow = lines[i + 1] !== undefined && indentOf(lines[i + 1]) > indent;
    if (type || hasBelow) {
      const unit = { kind: 'unit', name: words.replace(/:$/, ''), typeId: type?.id ?? null, indent, depth: open.length, parent, positions: [] };
      out.push(unit);
      open.push(unit);
      return;
    }
    const seat = parseSeat(words, people);
    const position = {
      kind: 'position', name: seat.title, who: seat.who, person: seat.person, matches: seat.person ? [] : seat.list, depth: open.length,
      parent, head: Boolean(parent) && !parent.positions.length, problem: !parent ? 'no_unit' : !seat.title ? 'no_name' : null,
    };
    out.push(position);
    parent?.positions.push(position);
  });
  return out;
}

/** The types a structure starts with when the organization has none yet; `t` names them. */
const DEFAULT_TYPES = [
  { key: 'company', icon: 'building' }, { key: 'division', icon: 'layers' }, { key: 'department', icon: 'briefcase' }, { key: 'team', icon: 'users' },
];

/** Operations making the default types, and the types as the structure would list them. */
export function defaultTypes(t) {
  const types = DEFAULT_TYPES.map(({ key, icon }) => ({ id: tempId('t'), name: t(`unit_type.${key}`), icon }));
  return { types, ops: types.map((x) => ({ kind: 'unitTypeCreate', tempId: x.id, name: x.name, icon: x.icon, color: null })) };
}

/** Which type a unit gets when its name does not say: a smaller one than its parent's, by the order of the dictionary. */
export function typeBelow(types, parentTypeId) {
  if (!types.length) return null;
  const at = types.findIndex((x) => x.id === parentTypeId);
  return types[Math.min(at + 1, types.length - 1)].id;
}

/**
 * Operations adding the parsed list under `parentId` (null = top). Answers the id of its first unit too. An
 * organization without unit types gets the default ones first; `t` names them.
 */
export function outlineOps(s, entries, { t, parentId = null, isDeputy = () => false }) {
  const units = entries.filter((x) => x.kind === 'unit');
  const ids = new Map(units.map((u) => [u, tempId('u')]));
  const typeIds = new Map();
  const codes = new Set();
  const { types, ops } = s.unitTypes.length ? { types: s.unitTypes, ops: [] } : defaultTypes(t);
  let branches = 0;
  for (const u of units) {
    const above = u.parent ? typeIds.get(u.parent) : s.unit(parentId)?.typeId ?? null;
    const typeId = (types.find((x) => x.id === u.typeId) ?? typeByName(types, u.name))?.id ?? typeBelow(types, above);
    typeIds.set(u, typeId);
    // Branches next to each other get different colors, what is below them inherits.
    const branch = u.depth === (parentId ? 0 : 1);
    ops.push(createUnit(ids.get(u), {
      name: u.name, code: codeFor(s, u.name, codes), typeId, parentId: u.parent ? ids.get(u.parent) : parentId,
      color: branch ? UNIT_COLORS[(branches += 1) % UNIT_COLORS.length] : null,
    }));
  }
  for (const u of units) {
    const made = u.positions.map((p) => ({ p, id: tempId('p') }));
    for (const { p, id } of made) ops.push(createPosition(id, { unitId: ids.get(u), name: p.name, roleId: roleFor(s, p.name) }));
    if (made.length) ops.push({ kind: 'headSet', unitId: ids.get(u), headPositionId: made[0].id });
    const deputies = made.slice(1).filter(({ p }) => isDeputy(p.name)).map(({ id }) => id);
    if (deputies.length) ops.push(...setDeputies(ids.get(u), deputies));
    for (const { p, id } of made) if (p.person) ops.push(...assignPerson(s, id, p.person.key, { share: shareLeft(s, p.person.key) }));
  }
  return { id: ids.get(units[0]), ops, units: units.length };
}

/** The ready structures; the text of each is a list in the language of the interface. */
export const TEMPLATES = ['small', 'departments', 'divisions'];
