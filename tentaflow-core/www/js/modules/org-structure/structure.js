// =============================================================================
// File: modules/org-structure/structure.js
// Description: One day of the structure as the editor draws it: the wire's flat
//   lists turned into units, positions and people that know each other. Built
//   anew from every answer of the server (the live structure, the preview of a
//   draft, a past day), never changed in place. Who reports to whom is the
//   server's answer (`primaryParentPositionId`); nothing here derives it again.
//   Pure: no DOM, no transport, no texts of the interface.
// =============================================================================

/** Stable identity of a person on the wire: a platform account or an external one. */
const subjectKey = (subject) => `${subject?.kind ?? ''}:${subject?.id ?? ''}`;

/** Two letters for the circle of a person without a photo. */
export function initials(name) {
  const words = String(name ?? '').trim().split(/\s+/).filter(Boolean);
  if (!words.length) return '';
  const last = words.length > 1 ? words[words.length - 1][0] : words[0][1] ?? '';
  return `${words[0][0]}${last}`.toUpperCase();
}

const PERSON_TONES = 8;
/** The tone of the circle of a person, 1 to 8. It follows the name, because a task names people without their account. */
export function toneOf(name) {
  let sum = 0;
  for (const letter of String(name ?? '')) sum = (sum * 31 + letter.codePointAt(0)) % 9973;
  return (sum % PERSON_TONES) + 1;
}

/** Text without letter case and accents, for searching. */
export function fold(text) {
  return String(text ?? '').toLowerCase().replace(/ł/g, 'l').normalize('NFD').replace(/[\u0300-\u036f]/g, '');
}

/** True when every typed word starts some word of `name`. */
export function startsWords(name, typed) {
  const words = fold(typed).split(/\s+/).filter(Boolean);
  const own = fold(name).split(/[\s\-_.@]+/);
  return words.length > 0 && words.every((w) => own.some((o) => o.startsWith(w)));
}

export class Structure {
  /**
   * @param {object} view the wire's structure view
   * @param {object} [extra]
   * @param {object[]} [extra.unitTypes]
   * @param {object[]} [extra.roles] roles of the catalog
   * @param {Iterable<string>} [extra.absent] ids of the users away on the day
   * @param {string|null} [extra.me] id of the signed-in user
   */
  constructor(view, { unitTypes = [], roles = [], absent = [], me = null } = {}) {
    this.view = view;
    this.at = view.at;
    this.unitTypes = unitTypes;
    this.types = new Map(unitTypes.map((x) => [x.id, x]));
    this.roles = new Map(roles.map((x) => [x.id, x]));
    this.absent = new Set(absent);
    this.me = me;

    this.units = new Map();
    this.positions = new Map();
    this.people = new Map();
    this.rootUnits = [];
    this.rootPositions = [];

    for (const u of view.units ?? []) {
      this.units.set(u.unitId, {
        id: u.unitId, name: u.name, short: u.shortName ?? '', code: u.code ?? '', typeId: u.typeId ?? null, color: u.color ?? null,
        parentId: u.parentUnitId ?? null, headId: u.headPositionId ?? null, deputyIds: [...(u.deputyHeadPositionIds ?? [])],
        validFrom: u.validFrom, childIds: [], positionIds: [],
      });
    }
    for (const u of this.units.values()) {
      if (u.parentId && !this.units.has(u.parentId)) u.parentId = null;
      if (u.parentId) this.units.get(u.parentId).childIds.push(u.id);
      else this.rootUnits.push(u.id);
    }
    for (const p of view.positions ?? []) {
      this.positions.set(p.positionId, {
        id: p.positionId, name: p.name, code: p.code ?? '', unitId: p.unitId, roleId: p.roleId ?? null, staff: Boolean(p.isStaff),
        manager: p.isManager ?? null, parentId: p.primaryParentPositionId ?? null, parentIsDefault: Boolean(p.parentIsDefault),
        functionalIds: [...(p.functionalParentPositionIds ?? [])], validFrom: p.validFrom, reportIds: [], assignments: [],
      });
      this.units.get(p.unitId)?.positionIds.push(p.positionId);
    }
    for (const p of this.positions.values()) {
      if (p.parentId && !this.positions.has(p.parentId)) p.parentId = null;
      if (p.parentId) this.positions.get(p.parentId).reportIds.push(p.id);
      else this.rootPositions.push(p.id);
    }
    for (const a of view.assignments ?? []) {
      const key = subjectKey(a.subject);
      const own = {
        id: a.id, positionId: a.positionId, key, subject: a.subject, name: a.displayName || '-', type: a.assignmentType,
        share: Number(a.share), primary: Boolean(a.isPrimary), from: a.validFrom, to: a.validTo ?? null,
      };
      if (!this.positions.has(a.positionId)) continue;
      this.positions.get(a.positionId).assignments.push(own);
      if (!this.people.has(key)) {
        this.people.set(key, { key, subject: a.subject, name: own.name, external: a.subject.kind === 'external', assignments: [] });
      }
      this.people.get(key).assignments.push(own);
    }
    const rank = (x, y) => Number(y.primary) - Number(x.primary) || y.share - x.share || (x.from < y.from ? -1 : 1);
    for (const p of this.positions.values()) p.assignments.sort(rank);
    for (const p of this.people.values()) p.assignments.sort(rank);
    // The chart of people keeps the order of the chart of units.
    const place = new Map(this.unitsInOrder().flatMap((id) => this.rows(id)).map((row, i) => [row.id, i]));
    const byPlace = (x, y) => place.get(x) - place.get(y);
    this.rootPositions.sort(byPlace);
    for (const p of this.positions.values()) p.reportIds.sort(byPlace);
  }

  get empty() { return this.units.size === 0; }

  unit(id) { return this.units.get(id) ?? null; }

  position(id) { return this.positions.get(id) ?? null; }

  person(key) { return this.people.get(key) ?? null; }

  /** The assignment that speaks for the position: the main one, then the bigger share. */
  holder(positionId) { return this.position(positionId)?.assignments[0] ?? null; }

  vacant(positionId) { return !this.holder(positionId); }

  isAway(key) { return key?.startsWith('user:') && this.absent.has(key.slice(5)); }

  isMe(key) { return Boolean(this.me) && key === `user:${this.me}`; }

  /** The position that stands for a person: the main one. */
  mainPosition(key) { return this.person(key)?.assignments[0]?.positionId ?? null; }

  load(key, exceptPosition = null) {
    const sum = (this.person(key)?.assignments ?? []).filter((a) => a.positionId !== exceptPosition).reduce((n, a) => n + a.share, 0);
    return Math.round(sum * 100) / 100;
  }

  isHead(positionId) {
    const p = this.position(positionId);
    return Boolean(p) && this.unit(p.unitId)?.headId === positionId;
  }

  isDeputy(positionId) {
    const p = this.position(positionId);
    return Boolean(p) && Boolean(this.unit(p.unitId)?.deputyIds.includes(positionId));
  }

  /** The unit and everything below it. */
  subtree(unitId) {
    const out = [];
    const seen = new Set();
    const pending = [unitId];
    while (pending.length) {
      const id = pending.pop();
      if (seen.has(id) || !this.units.has(id)) continue;
      seen.add(id);
      out.push(id);
      pending.push(...[...this.units.get(id).childIds].reverse());
    }
    return out;
  }

  /** Every unit from the top down, each with everything below it before the next one. */
  unitsInOrder() { return this.rootUnits.flatMap((id) => this.subtree(id)); }

  /** From the top unit down to this one. */
  path(unitId) {
    const out = [];
    const seen = new Set();
    let u = this.unit(unitId);
    while (u && !seen.has(u.id)) {
      seen.add(u.id);
      out.unshift(u);
      u = this.unit(u.parentId);
    }
    return out;
  }

  /** Everybody below a position along the main line. */
  below(positionId) {
    const out = [];
    const seen = new Set([positionId]);
    const pending = [...(this.position(positionId)?.reportIds ?? [])];
    while (pending.length) {
      const id = pending.shift();
      if (seen.has(id)) continue;
      seen.add(id);
      out.push(id);
      pending.push(...this.positions.get(id).reportIds);
    }
    return out;
  }

  /** The managers above a position, nearest first. */
  above(positionId) {
    const out = [];
    const seen = new Set([positionId]);
    let id = this.position(positionId)?.parentId;
    while (id && !seen.has(id)) {
      seen.add(id);
      out.push(id);
      id = this.position(id)?.parentId;
    }
    return out;
  }

  positionsIn(unitId, deep = false) {
    return (deep ? this.subtree(unitId) : [unitId]).flatMap((id) => this.unit(id)?.positionIds ?? []);
  }

  peopleIn(unitId, deep = true) {
    const keys = new Set();
    for (const id of this.positionsIn(unitId, deep)) for (const a of this.positions.get(id).assignments) keys.add(a.key);
    return keys;
  }

  vacanciesIn(unitId, deep = true) { return this.positionsIn(unitId, deep).filter((id) => this.vacant(id)); }

  /** The positions of a unit in the order of its card: head, deputies in their order, the rest. */
  rows(unitId) {
    const u = this.unit(unitId);
    const rows = [];
    if (u.headId && this.positions.has(u.headId)) rows.push({ id: u.headId, tag: 'head' });
    for (const id of u.deputyIds) if (this.positions.has(id)) rows.push({ id, tag: 'deputy' });
    const taken = new Set(rows.map((r) => r.id));
    for (const id of u.positionIds) if (!taken.has(id)) rows.push({ id, tag: this.positions.get(id).staff ? 'staff' : '' });
    return rows;
  }

  stats() {
    let vacancies = 0;
    for (const p of this.positions.values()) if (!p.assignments.length) vacancies += 1;
    return { units: this.units.size, positions: this.positions.size, people: this.people.size, vacancies };
  }

  /**
   * What needs a decision: `{ kind, id, unitId? , total?, standIn? }` with kind
   * `no_head`, `vacant_head`, `overbooked`, `no_primary` or `vacant_manager`.
   */
  warnings() {
    const out = [];
    for (const u of this.units.values()) {
      if (!u.headId || !this.positions.has(u.headId)) out.push({ kind: 'no_head', id: u.id });
      else if (this.vacant(u.headId)) {
        const deputy = u.deputyIds.map((id) => this.holder(id)).find(Boolean);
        out.push({ kind: 'vacant_head', id: u.headId, unitId: u.id, standIn: deputy?.name ?? null });
      }
    }
    for (const p of this.people.values()) {
      const total = this.load(p.key);
      if (total > 1.001) out.push({ kind: 'overbooked', id: p.key, total });
      if (p.assignments.filter((a) => a.primary).length !== 1) out.push({ kind: 'no_primary', id: p.key });
    }
    for (const p of this.positions.values()) {
      if (!p.parentIsDefault && p.parentId && this.vacant(p.parentId)) out.push({ kind: 'vacant_manager', id: p.id });
    }
    return out;
  }

  // ---- what a move may not do: the name of the reason, or null ----

  unitMoveRefusal(unitId, targetId) {
    if (unitId === targetId) return 'self_unit';
    if (this.unit(unitId).parentId === (targetId ?? null)) return 'already_here';
    if (targetId && this.subtree(unitId).includes(targetId)) return 'cycle_unit';
    return null;
  }

  managerRefusal(positionId, targetId) {
    if (positionId === targetId) return 'self_position';
    if (this.position(targetId).staff) return 'staff';
    if (this.position(positionId).parentId === targetId) return 'already_reports';
    if (this.below(positionId).includes(targetId)) return 'cycle_position';
    return null;
  }
}
