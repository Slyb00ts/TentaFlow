// ===== File: modules/s3/units-make.js - making the buckets of the units: their groups, what the groups may do, and the buckets =====
//
// Every step finds what an earlier press has already made, so work that broke
// off is finished by pressing again and nothing is there twice.

import { ApiBinary } from '/js/protocol/api-binary-shim.js';
import { placeOf } from '/js/modules/s3/bucket-model.js';
import { errorText } from '/js/modules/s3/errors.js';
import { T } from '/js/modules/s3/format.js';
import { NEW_GROUP, bucketsFor, groupName, groupOf } from '/js/modules/s3/units-model.js';

/** What a group needs in the application before a bucket can be of any use to it. */
const NEEDED = ['s3.read', 's3.write'];

/** Makes the groups that are not there and writes into `layout` which one each unit has; answers `Map(id -> name)` of all that are used. */
async function readyGroups(layout, groups) {
  for (const unit of layout.units) {
    unit.group = groupOf(unit, groups);
    if (unit.group !== NEW_GROUP) continue;
    const name = groupName(unit.label.trim());
    unit.group = null;
    const { groupId } = await ApiBinary.action('iamCreateGroupRequest', { name, description: '' });
    unit.group = groupId;
    groups.push({ type: 'group', id: groupId, name, members: 0 });
  }
  const used = [...layout.units.map((u) => u.group), layout.projects, layout.passedOn].filter(Boolean);
  return new Map(used.map((id) => [id, groups.find((g) => g.id === id)?.name || '']));
}

/** Lets the groups into the application. What an administrator has forbidden stays forbidden, and is answered: `[{ name, text }]`. */
async function letIn(addonId, used) {
  const [{ rows }, visibility] = await Promise.all([ApiBinary.one('addonPermissionMatrixRequest', { addonId }), ApiBinary.one('addonVisibilityListRequest', { addonId })]);
  // As long as nobody is chosen everybody sees the application, and the first one chosen would hide it from the rest.
  const chosen = visibility.rows.some((r) => r.visible);
  const forbidden = [];
  for (const [groupId, name] of used) {
    if (chosen && !visibility.rows.some((r) => r.groupId === groupId && r.visible)) await ApiBinary.action('addonVisibilitySetRequest', { addonId, groupId, visible: true });
    const modeOf = (id) => rows.find((r) => r.subjectType === 'group' && r.subjectId === groupId && r.permissionId === id)?.grantMode;
    if (NEEDED.some((id) => modeOf(id) === 'deny')) forbidden.push({ name, text: T('units.forbidden') });
    for (const permissionId of NEEDED.filter((id) => !['allow', 'deny'].includes(modeOf(id)))) {
      await ApiBinary.action('addonPermissionSetRequest', { addonId, subjectType: 'group', subjectId: groupId, permissionId, grantMode: 'allow' });
    }
  }
  return forbidden;
}

/**
 * Makes everything `layout` asks for that `known` (`{ groups, nodes, there }`) does not have, and adds it there.
 * Answers `{ made, failed: [{ name, text }] }`; throws when the groups could not be made ready, before any bucket.
 * `wanted()` says whether to go on: whoever left the page has stopped it.
 */
export async function makeUnits({ api, layout, known, wanted, onStep }) {
  const used = await readyGroups(layout, known.groups);
  const failed = used.size ? await letIn(api.instanceId, used) : [];
  const missing = bucketsFor(layout, known.groups).filter((b) => !known.there.has(b.name));
  let made = 0;
  for (const [i, b] of missing.entries()) {
    if (!wanted()) break;
    onStep(i + 1, missing.length);
    try {
      await api.slow('SpaceCreate', { spec: {
        template: b.template, name: b.name, projectId: null, quotaBytes: 0, groupId: b.group || null, ownerAccessKeyId: null,
        nodeId: placeOf(known.nodes, b.template, '').nodeId, objectLock: false, defaultRetention: null,
      } });
      known.there.add(b.name);
      made += 1;
    } catch (err) {
      failed.push({ name: b.name, text: errorText(err) });
    }
  }
  return { made, failed };
}
