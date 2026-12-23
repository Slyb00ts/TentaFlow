// =============================================================================
// File: modules/org-structure/edit-ops.js
// Description: The operations of the editor's draft, and the draft as a list.
//   An operation is what `orgBatchRequest` takes: `{ kind, tempId?, ...fields }`
//   - `kind` is the write's request name without "Request" (`positionMove`,
//   `assign`, ...), and a creating operation carries a `tempId` ("tmp:...")
//   that later operations use wherever they need the id of what it makes.
//
//   The builders turn what the administrator did (a card dropped, a unit
//   removed, a list pasted) into operations against the structure they SEE.
//   Operations run in the order they were made, so a new one goes to the end
//   of the list; only what is certain to mean the same is folded: a field of a
//   thing the draft creates, and the same change made twice in a row.
//   Pure: no DOM, no transport, no texts of the interface.
// =============================================================================

import { fold } from '/js/modules/org-structure/structure.js';

const TEMP_PREFIX = 'tmp:';

const isTempId = (id) => typeof id === 'string' && id.startsWith(TEMP_PREFIX);

/** A new temporary id; random, so a resumed draft cannot give one out twice. */
export function tempId(kind) {
  const bytes = crypto.getRandomValues(new Uint8Array(8));
  return `${TEMP_PREFIX}${kind}${[...bytes].map((b) => b.toString(16).padStart(2, '0')).join('')}`;
}

// Which field of an operation holds its day; the kinds that are not here have none.
const DAY_FIELD = {
  unitCreate: 'validFrom', positionCreate: 'validFrom', reportingLineSet: 'validFrom', assign: 'validFrom',
  unitUpdate: 'from', unitMove: 'from', unitEnd: 'from', headSet: 'from', deputyHeadsSet: 'from',
  positionUpdate: 'from', positionMove: 'from', positionEnd: 'from', positionTransfer: 'from', functionalLineEnd: 'from',
  assignmentUpdate: 'from', assignmentEnd: 'from',
};

/** The day an operation has, or null for one without a day. */
export const dayOf = (op) => op[DAY_FIELD[op.kind]] ?? null;

/**
 * The operation dated `day`; an operation without a day stays as it is. A row of a file has a day of its own
 * (`ownDay`): it never comes before a later one, and an earlier one is kept where the draft may write into the
 * past (`past`), which moving the draft to another day than its `base` or planning it rules out. An operation
 * dated later than `base` without `ownDay` was read back from a plan and keeps its day the same way.
 */
export function withDay(op, day, { base = day, past = false } = {}) {
  const field = DAY_FIELD[op.kind];
  if (!field) return op;
  const own = op.ownDay ?? (op[field] > base ? op[field] : null);
  if (own > day) return { ...op, [field]: own };
  if (own && own < day && past && day === base) return { ...op, [field]: own, confirmBackdated: true };
  return { ...op, [field]: day, confirmBackdated: false };
}

// ---- fields of a unit, a position and an assignment -------------------------------------------

// The name a field has in the structure, and the wire name it is cleared by.
const UNIT_FIELDS = { name: 'name', code: 'code', shortName: 'short', typeId: 'typeId', color: 'color' };
const POSITION_FIELDS = { name: 'name', code: 'code', roleId: 'roleId', isStaff: 'staff' };
const CLEAR = { code: 'code', shortName: 'short_name', typeId: 'type_id', color: 'color', roleId: 'role_id' };

function updateOp(kind, idField, entity, patch, fields) {
  const op = { kind, [idField]: entity.id, clear: [] };
  let changed = false;
  for (const [key, value] of Object.entries(patch)) {
    const next = value === '' ? null : value ?? null;
    const before = entity[fields[key]] === '' ? null : entity[fields[key]] ?? null;
    if (before === next) continue;
    changed = true;
    if (next === null) op.clear.push(CLEAR[key]);
    else op[key] = next;
  }
  return changed ? [op] : [];
}

/** Field edits of a unit: `name`, `code`, `shortName`, `typeId`, `color`; an empty value clears the field. */
export const updateUnit = (s, unitId, patch) => updateOp('unitUpdate', 'unitId', s.unit(unitId), patch, UNIT_FIELDS);

/** Field edits of a position: `name`, `code`, `roleId`, `isStaff`. */
export const updatePosition = (s, positionId, patch) => updateOp('positionUpdate', 'positionId', s.position(positionId), patch, POSITION_FIELDS);

/** Type, share or the main flag of an assignment (as the structure lists it). */
export function updateAssignment(assignment, patch) {
  const own = { assignmentType: assignment.type, share: assignment.share, isPrimary: assignment.primary };
  const changed = Object.entries(patch).filter(([key, value]) => own[key] !== value);
  return changed.length ? [{ kind: 'assignmentUpdate', assignmentId: assignment.id, ...Object.fromEntries(changed) }] : [];
}

// ---- units ------------------------------------------------------------------------------------

/** A code no other unit has, made of the first letters of the name. `taken` collects codes given out in one go. */
export function codeFor(s, name, taken = new Set()) {
  const used = new Set([...s.units.values()].map((u) => u.code.toUpperCase()));
  const words = fold(name).split(/[^a-z0-9]+/).filter(Boolean);
  // The kind of the unit ("dzial", "team") says nothing, the words after it do.
  const said = words.length > 1 ? words.slice(1) : words;
  const base = (said.length > 1 ? said.slice(0, 4).map((w) => w.slice(0, 2)).join('') : (said[0] ?? 'u').slice(0, 4)).toUpperCase();
  let code = base;
  for (let i = 2; used.has(code) || taken.has(code); i += 1) code = `${base}${i}`;
  taken.add(code);
  return code;
}

/** The role of the catalog a position's name speaks of ("Glowny architekt" -> Architekt), or null. */
export function roleFor(s, title) {
  const words = (text) => fold(text).replace(/\(.*?\)/g, ' ').split(/[^\p{L}\p{N}]+/u).filter(Boolean);
  const own = words(title);
  // Endings differ ("handlowiec", "handlowca"), so a longer word is known by its first letters.
  const has = (word) => own.some((x) => (word.length < 4 ? x === word : x.startsWith(word.slice(0, 6))));
  const known = [...s.roles.values()].map((role) => ({ id: role.id, words: words(role.name) }));
  return known.filter((role) => role.words.length && role.words.every(has)).sort((a, b) => b.words.length - a.words.length)[0]?.id ?? null;
}

export const createUnit = (id, fields) => ({
  kind: 'unitCreate', tempId: id, name: fields.name, code: fields.code || null, shortName: fields.shortName || null,
  typeId: fields.typeId || null, parentUnitId: fields.parentId || null, color: fields.color || null,
});

export const createPosition = (id, fields) => ({
  kind: 'positionCreate', tempId: id, unitId: fields.unitId, name: fields.name, code: fields.code || null, roleId: fields.roleId || null,
  isStaff: Boolean(fields.staff), parentPositionId: fields.parentId || null,
});

export const moveUnit = (unitId, parentId) => [{ kind: 'unitMove', unitId, newParentUnitId: parentId || null }];

export const setOrder = (target, ids) => [{ kind: 'orderSet', target, ids }];

export const setDeputies = (unitId, positionIds) => [{ kind: 'deputyHeadsSet', unitId, positionIds }];

/** A position leads its unit; it stops being a deputy or outside the line first. Null leaves the unit without a head. */
export function setHead(s, unitId, positionId) {
  const ops = [];
  if (positionId) {
    const deputies = s.unit(unitId).deputyIds;
    if (deputies.includes(positionId)) ops.push(...setDeputies(unitId, deputies.filter((id) => id !== positionId)));
    if (s.position(positionId)?.staff) ops.push(...updatePosition(s, positionId, { isStaff: false }));
  }
  ops.push({ kind: 'headSet', unitId, headPositionId: positionId || null });
  return ops;
}

/** The deputies in their order and the head at once: each may take the place of the other. */
export function setLeaders(s, unitId, headId, deputyIds) {
  const u = s.unit(unitId);
  const same = (a, b) => a.length === b.length && a.every((x, i) => x === b[i]);
  const wanted = deputyIds.filter((id) => id !== headId);
  // The head of today cannot be a deputy before somebody else leads.
  const first = wanted.filter((id) => id !== u.headId || headId === u.headId);
  const ops = same(first, u.deputyIds) ? [] : setDeputies(unitId, first);
  if ((u.headId ?? null) !== (headId ?? null)) {
    if (s.position(headId)?.staff) ops.push(...updatePosition(s, headId, { isStaff: false }));
    ops.push({ kind: 'headSet', unitId, headPositionId: headId || null });
  }
  if (!same(wanted, first)) ops.push(...setDeputies(unitId, wanted));
  return ops;
}

// ---- positions ----------------------------------------------------------------------------------

/** The place of a position in its unit: `head`, `deputy`, `staff` or '' for everybody else. */
export const placeOf = (s, positionId) => (s.isHead(positionId) ? 'head' : s.isDeputy(positionId) ? 'deputy' : s.position(positionId).staff ? 'staff' : '');

/** Gives a position another place in its unit. */
export function setPlace(s, positionId, place) {
  const { unitId } = s.position(positionId);
  const now = placeOf(s, positionId);
  if (now === place) return [];
  if (place === 'head') return setHead(s, unitId, positionId);
  const others = s.unit(unitId).deputyIds.filter((id) => id !== positionId);
  return [
    ...(now === 'head' ? setHead(s, unitId, null) : []),
    ...(now === 'deputy' ? setDeputies(unitId, others) : []),
    ...(now === 'staff' ? updatePosition(s, positionId, { isStaff: false }) : []),
    ...(place === 'staff' ? updatePosition(s, positionId, { isStaff: true }) : []),
    ...(place === 'deputy' ? setDeputies(unitId, [...others, positionId]) : []),
  ];
}

export const transferPosition = (positionId, unitId) => [{ kind: 'positionTransfer', positionId, unitId }];

/** Who a position reports to; null = the default: the head of its unit, then the nearest head above. */
export const setLine = (positionId, parentId) => [{ kind: 'positionMove', positionId, newParentPositionId: parentId || null }];

/**
 * A card dropped on the new manager. Under a head of a unit the position joins that unit; under anybody else it
 * also keeps a line of its own. The head of a unit moves with the whole unit.
 */
export function setManager(s, positionId, managerId) {
  const position = s.position(positionId);
  const manager = s.position(managerId);
  const own = s.unit(position.unitId);
  const target = s.unit(manager.unitId);
  const leads = target.headId === managerId;
  if (own.headId === positionId) {
    if (!leads || target.id === own.id || s.subtree(own.id).includes(target.id)) return setLine(positionId, managerId);
    const ops = own.parentId === target.id ? [] : moveUnit(own.id, target.id);
    return position.parentIsDefault ? ops : [...ops, ...setLine(positionId, null)];
  }
  const ops = own.id === target.id ? [] : transferPosition(positionId, target.id);
  if (!leads) return [...ops, ...setLine(positionId, managerId)];
  // A transfer ends the line the position had.
  return own.id === target.id ? setLine(positionId, null) : ops;
}

export const addFunctionalLine = (positionId, parentId) => [{
  kind: 'reportingLineSet', positionId, parentPositionId: parentId, lineKind: 'functional', priority: 0,
}];

export const endFunctionalLine = (positionId, parentId) => [{ kind: 'functionalLineEnd', positionId, parentPositionId: parentId }];

/** Closes positions. Those who had a line of their own to one of them go back to the default manager first. */
export function closePositions(s, ids) {
  const closing = new Set(ids);
  const ops = [];
  for (const p of s.positions.values()) {
    if (p.parentId && !p.parentIsDefault && closing.has(p.parentId)) ops.push(...setLine(p.id, null));
  }
  for (const u of s.units.values()) if (u.headId && closing.has(u.headId)) ops.push({ kind: 'headSet', unitId: u.id, headPositionId: null });
  for (const id of ids) ops.push({ kind: 'positionEnd', positionId: id });
  return ops;
}

/** Removes a unit: `up` gives what is in it to the unit above, `all` closes the whole branch. */
export function removeUnit(s, unitId, mode) {
  const u = s.unit(unitId);
  if (mode === 'up' && u.parentId) {
    return [
      ...u.childIds.flatMap((id) => moveUnit(id, u.parentId)),
      ...u.positionIds.flatMap((id) => transferPosition(id, u.parentId)),
      { kind: 'unitEnd', unitId },
    ];
  }
  const branch = s.subtree(unitId);
  return [...closePositions(s, s.positionsIn(unitId, true)), ...branch.reverse().map((id) => ({ kind: 'unitEnd', unitId: id }))];
}

// ---- people on positions ----------------------------------------------------------------------------

export const subjectOf = (personKey) => {
  const at = personKey.indexOf(':');
  return { kind: personKey.slice(0, at), id: personKey.slice(at + 1) };
};

export const createExternal = (id, person) => ({ kind: 'externalPersonCreate', tempId: id, displayName: person.name, email: person.email || null, note: person.note || null });

/** Puts a person on a position instead of whoever holds it. `person` = the key of a person (`user:...`, `external:...`). */
export function assignPerson(s, positionId, person, { type = 'permanent', share = 1, primary = null, keep = false } = {}) {
  const held = s.position(positionId)?.assignments ?? [];
  const same = held.find((a) => a.key === person);
  const gone = keep ? [] : held.filter((a) => a !== same).map((a) => ({ kind: 'assignmentEnd', assignmentId: a.id }));
  if (same) {
    return [...gone, ...updateAssignment(same, { assignmentType: type, share, ...(primary === null ? {} : { isPrimary: primary }) })];
  }
  return [...gone, {
    kind: 'assign', tempId: tempId('a'), positionId, subject: subjectOf(person), assignmentType: type, share, isPrimary: primary,
  }];
}

export const freePosition = (s, positionId) => s.position(positionId).assignments.map((a) => ({ kind: 'assignmentEnd', assignmentId: a.id }));

/** The rest of a full-time post a person has left, or 1 when they have none. */
export const shareLeft = (s, person, exceptPosition = null) => {
  const left = Math.round((1 - s.load(person, exceptPosition)) * 100) / 100;
  return left >= 0.05 ? left : 1;
};

// ---- copies ------------------------------------------------------------------------------------------

/** The same position once more, vacant, right below the first one. */
export function copyPosition(s, positionId) {
  const p = s.position(positionId);
  const id = tempId('p');
  const own = s.unit(p.unitId).positionIds;
  const at = own.indexOf(positionId);
  return {
    id,
    ops: [
      createPosition(id, { ...p, code: null, parentId: p.parentIsDefault ? null : p.parentId }),
      ...setOrder('position', [...own.slice(0, at + 1), id, ...own.slice(at + 1)]),
    ],
  };
}

/** A branch once more, with vacancies instead of people; `name` is the name of the copied top unit. */
export function copyUnit(s, unitId, name) {
  const branch = s.subtree(unitId);
  const units = new Map(branch.map((id) => [id, tempId('u')]));
  const positions = new Map(s.positionsIn(unitId, true).map((id) => [id, tempId('p')]));
  const codes = new Set();
  const ops = [];
  for (const id of branch) {
    const u = s.unit(id);
    ops.push(createUnit(units.get(id), {
      name: id === unitId ? name : u.name, shortName: u.short, code: codeFor(s, u.name, codes), typeId: u.typeId, color: u.color,
      parentId: units.get(u.parentId) ?? u.parentId,
    }));
  }
  for (const id of branch) {
    const u = s.unit(id);
    for (const positionId of u.positionIds) ops.push(createPosition(positions.get(positionId), { ...s.position(positionId), code: null, unitId: units.get(id), parentId: null }));
    if (u.headId) ops.push({ kind: 'headSet', unitId: units.get(id), headPositionId: positions.get(u.headId) });
    if (u.deputyIds.length) ops.push(...setDeputies(units.get(id), u.deputyIds.map((x) => positions.get(x))));
  }
  // Lines of the branch's own are repeated once every position of it exists.
  for (const [from, to] of positions) {
    const p = s.position(from);
    if (!p.parentIsDefault && positions.has(p.parentId)) ops.push(...setLine(to, positions.get(p.parentId)));
  }
  return { id: units.get(unitId), ops };
}

// ---- the draft as a list -------------------------------------------------------------------------------

/** Every string in the fields of an operation: where the use of a temporary id is looked up. */
function mentions(op) {
  const found = [];
  const walk = (value) => {
    if (typeof value === 'string') found.push(value);
    else if (Array.isArray(value)) value.forEach(walk);
    else if (value && typeof value === 'object') Object.values(value).forEach(walk);
  };
  const { kind, tempId: own, ...fields } = op;
  walk(fields);
  return found;
}

/** The list without `index` and everything that (also indirectly) used what it created. */
export function withoutOp(ops, index) {
  const made = new Set([ops[index].tempId].filter(Boolean));
  return ops.filter((op, i) => {
    if (i === index) return false;
    if (i < index || !mentions(op).some((id) => made.has(id))) return true;
    if (op.tempId) made.add(op.tempId);
    return false;
  });
}

// An edit of something the draft itself creates is written into the operation creating it. A code is not:
// another operation in between may have given the old one away.
const CREATED_BY = {
  unitUpdate: { creator: 'unitCreate', id: 'unitId' },
  positionUpdate: { creator: 'positionCreate', id: 'positionId' },
};
const FIELD_OF_CLEAR = Object.fromEntries(Object.entries(CLEAR).map(([field, wire]) => [wire, field]));

function foldIntoCreator(ops, op) {
  const spec = CREATED_BY[op.kind];
  if (!spec || !isTempId(op[spec.id]) || 'code' in op || op.clear.includes('code')) return null;
  const at = ops.findIndex((x) => x.kind === spec.creator && x.tempId === op[spec.id]);
  // The creating operation keeps its own day.
  const { kind, clear, from, confirmBackdated, [spec.id]: id, ...fields } = op;
  // A type the draft created after the unit does not exist yet where the unit is made.
  const later = new Set(ops.slice(at).map((x) => x.tempId).filter(Boolean));
  if (at < 0 || mentions(fields).some((x) => later.has(x))) return null;
  const next = { ...ops[at], ...fields };
  for (const wire of clear) next[FIELD_OF_CLEAR[wire]] = null;
  return ops.map((x, i) => (i === at ? next : x));
}

// The whole of what these say is replaced when they are repeated.
const TARGET = {
  unitMove: ['unitId'], positionMove: ['positionId'], headSet: ['unitId'], deputyHeadsSet: ['unitId'], positionTransfer: ['positionId'], orderSet: ['target'],
};

function repeats(last, op) {
  const fields = TARGET[op.kind];
  if (!fields || last?.kind !== op.kind || !fields.every((f) => last[f] === op[f])) return false;
  return op.kind !== 'orderSet' || (last.ids.length === op.ids.length && op.ids.every((id) => last.ids.includes(id)));
}

/** `op` added to the draft. Returns a new list. */
export function addOp(ops, op) {
  const folded = foldIntoCreator(ops, op);
  if (folded) return folded;
  if (repeats(ops[ops.length - 1], op)) return [...ops.slice(0, -1), op];
  const ended = { unitEnd: op.unitId, positionEnd: op.positionId, assignmentEnd: op.assignmentId }[op.kind];
  if (isTempId(ended)) {
    // Something added and removed again leaves no trace, unless another change was made in between.
    const at = ops.findIndex((x) => x.tempId === ended);
    if (at >= 0 && withoutOp(ops, at).length === at) return ops.slice(0, at);
  }
  return [...ops, op];
}
