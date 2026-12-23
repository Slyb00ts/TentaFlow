// ===== File: modules/s3/units-model.js - buckets for the units of a hospital or an institute: which ones, for whom, and who gets into those that are there =====
//
// Every unit gets a bucket for images and one for descriptions, open to its
// group only; two more hold the data of projects and what is passed on. What
// was chosen lives in the address of the page, so work broken off half-way
// goes on from there. A bucket that is there already is never made again or
// changed.

import { T } from '/js/modules/s3/format.js';
import { accessRows } from '/js/modules/s3/access-model.js';
import { isBucketName } from '/js/modules/s3/bucket-model.js';
import { nameFrom } from '/js/modules/s3/fields-window.js';

/** Instead of the id of a group: one to be made, and none. */
export const NEW_GROUP = 'new';
export const NOBODY = '';

/** `{ units: [{ label, group }], projects, passedOn }`; `group: null` = not chosen, so the proposed one. */
export const suggestedLayout = () => ({ units: T('units.suggested').split(',').map((s) => ({ label: s.trim(), group: null })), projects: NOBODY, passedOn: NOBODY });

/** The layout as the address keeps it, and back; the suggestion for an address that holds none. */
export const layoutText = ({ units, projects, passedOn }) => JSON.stringify([units.map((u) => (u.group == null ? [u.label] : [u.label, u.group])), projects, passedOn]);
export function layoutFrom(text) {
  try {
    const [units, projects, passedOn] = JSON.parse(text);
    return { units: units.map(([label, group = null]) => ({ label: String(label), group })), projects: String(projects), passedOn: String(passedOn) };
  } catch {
    return suggestedLayout();
  }
}

export const groupName = (label) => T('units.group_name', { unit: label });
/** The group a unit gets: the chosen one, or the one already called after the unit, or a new one. */
export const groupOf = (unit, groups) => unit.group ?? groups.find((g) => g.name === groupName(unit.label.trim()))?.id ?? NEW_GROUP;

/** The buckets, in the order they are made: `[{ name, template, group, unit }]`, `unit` the place of the unit on the list. */
export function bucketsFor(layout, groups) {
  const named = (label, what) => [nameFrom(label), T(what)].join('-');
  return [
    ...layout.units.flatMap((u, i) => {
      const group = groupOf(u, groups);
      return [
        { name: named(u.label, 'units.images'), template: 'dicom', group, unit: i },
        { name: named(u.label, 'units.descriptions'), template: 'descriptions', group, unit: i },
      ];
    }),
    { name: T('units.projects'), template: 'projects', group: layout.projects, unit: null },
    { name: T('units.passed_on'), template: 'export', group: layout.passedOn, unit: null },
  ];
}

/** Units that cannot get a bucket: `{ [index]: message }`. */
export function unitProblems(units) {
  const out = {};
  const slugs = units.map((u) => nameFrom(u.label));
  slugs.forEach((slug, i) => {
    if (!slug || !isBucketName(`${slug}-${T('units.descriptions')}`)) out[i] = T('units.no_label');
    else if (slugs.indexOf(slug) !== i) out[i] = T('units.twice');
  });
  return out;
}

/**
 * Who gets into a bucket that is there already: `{ names, asWanted }`. `asWanted` when that is `group` and nobody
 * else. `admins` (a set of ids) see every bucket anyway, and whoever is only kept out does not get in.
 */
export function whoGetsIn(access, bucket, group, admins) {
  const isAdmin = (r) => (r.kind === 'owner' ? admins.has(access.owner.replace('user:', '')) : r.type === 'user' && admins.has(r.subjectId));
  const rows = accessRows(access, bucket).filter((r) => r.level !== 'deny' && !(r.level === 'mixed' && !r.allow.length) && !isAdmin(r));
  const isGroup = (r) => r.kind === 'grant' && r.type === 'group' && r.subjectId === group;
  const nameOf = (r) => (r.kind === 'rule' ? T(r.who.includes('*') ? 'units.everybody' : 'units.by_rule') : r.name || T('units.somebody'));
  return { names: [...new Set(rows.map(nameOf))], asWanted: rows.every(isGroup) && (group === NOBODY || rows.some(isGroup)) };
}
