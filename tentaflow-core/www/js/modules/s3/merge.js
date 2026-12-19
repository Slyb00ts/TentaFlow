// ===== File: modules/s3/merge.js - two people changed one thing: what each did, and what a second save makes of it =====
//
// A window keeps what the person saw (`base`). When somebody else saved first,
// the change made here is taken as a difference against `base` and laid on
// what is there now (`theirs`). Where both changed the same field or entry,
// nothing is decided for the person: both values are shown and they choose.

/**
 * One value: `{ value, from }`, `from` being `nobody`, `mine`, `theirs`,
 * `both` (the same change twice) or `clash` (two different ones; `value`
 * waits for a choice, `mine` and `theirs` are the two).
 */
export function mergeValue(base, mine, theirs, same = Object.is) {
  if (same(mine, theirs)) return { value: mine, from: same(mine, base) ? 'nobody' : 'both' };
  if (same(mine, base)) return { value: theirs, from: 'theirs' };
  if (same(theirs, base)) return { value: mine, from: 'mine' };
  return { value: undefined, from: 'clash', mine, theirs };
}

/** A clash once the person has chosen: `choice` is `mine` or `theirs`. */
export const decide = (merged, choice) => (merged.from !== 'clash' ? merged : { ...merged, value: choice === 'mine' ? merged.mine : merged.theirs, chosen: choice });

/**
 * Named values (labels: name to value; `undefined` = absent), each merged
 * on its own: `[{ name, ...mergeValue }]` in the order of `theirs`, then of
 * `mine`.
 */
export function mergeMap(base, mine, theirs) {
  const names = [...new Set([...theirs.keys(), ...mine.keys(), ...base.keys()])];
  return names.map((name) => ({ name, ...mergeValue(base.get(name), mine.get(name), theirs.get(name)) }));
}

/**
 * A set of words (addresses of pages): what this person added or took away
 * is done on what is there now. Two such changes never clash.
 */
export function mergeSet(base, mine, theirs) {
  const [b, m] = [new Set(base), new Set(mine)];
  const added = mine.filter((x) => !b.has(x));
  const dropped = new Set(base.filter((x) => !m.has(x)));
  return [...new Set([...theirs.filter((x) => !dropped.has(x)), ...added])];
}
