// ============ File: project-studio-access.js - Project Studio UI projections of authoritative server access ============

export const PROJECT_AREAS = ['tasks', 'board', 'sprints', 'roadmap', 'modules', 'changelog', 'releases', 'tests', 'environments', 'repos', 'knowledge', 'docs', 'chat', 'security', 'security.confidential', 'settings'];
export const PERMISSION_LEVELS = ['none', 'read', 'write', 'admin'];

// Only original labels are translated; edited catalogue entries remain project data.
export const BUILTIN_FUNCTIONS = [
  ['pm', 'PM / Product Owner', 'Project planning and acceptance'],
  ['analyst', 'Analyst', 'Requirements and acceptance criteria'],
  ['designer', 'UI / UX Designer', 'Interface and experience design'],
  ['developer', 'Developer', 'Implementation and code review'],
  ['tester', 'Tester', 'Manual and automated testing'],
  ['security', 'Security', 'Security review and vulnerability triage'],
  ['devops', 'DevOps', 'Environments and delivery integrations'],
  ['release_manager', 'Release Manager', 'Release planning and approval'],
  ['observer', 'Observer / Client', 'Progress and published results'],
  ['customer', 'Customer', 'Reports faults, decides how serious they are and accepts repairs'],
].map(([functionId, name, description]) => ({ functionId, name, description, builtin: true }));

export function allowsArea(access, area, minimum = 'read') {
  const required = PERMISSION_LEVELS.indexOf(minimum);
  if (!access?.hasAccess || required < 1) return false;
  if ((access.archived || access.ended) && required > 1) return false;
  const grant = access.areas?.find((entry) => entry.area === area);
  return grant?.enabled === true && PERMISSION_LEVELS.indexOf(grant.level) >= required;
}

export function canCreateTask(access) {
  return access?.hasAccess === true && access?.canCreateTasks === true && !access.archived && !access.ended;
}

/**
 * On which side of the service reports a person is; the same rule as `Side::of` on the server. Whoever may
 * change tasks repairs, also when the project has its tasks switched off, so the grants of the functions
 * count and not the areas.
 */
export function serviceSide(access, catalogue = []) {
  if (!access?.hasAccess) return { customer: false, contractor: false, reads: false };
  const held = access.functions ?? [];
  const tasks = Math.max(0, ...catalogue.filter((entry) => held.includes(entry.functionId))
    .map((entry) => PERMISSION_LEVELS.indexOf(entry.grants?.find((grant) => grant.area === 'tasks')?.level)));
  const customer = held.includes('customer');
  const contractor = access.projectAdmin === true || tasks >= PERMISSION_LEVELS.indexOf('write');
  return { customer, contractor, reads: customer || contractor || access.appAdmin === true || tasks >= PERMISSION_LEVELS.indexOf('read') };
}

export function projectTabs(access, catalogue = []) {
  if (!access?.hasAccess) return [];
  const tabs = ['overview'];
  if (access.enabledModules?.includes('service') && serviceSide(access, catalogue).reads) tabs.push('service');
  for (const area of ['knowledge', 'tests', 'tasks', 'chat']) {
    if (allowsArea(access, area) || (area === 'tasks' && allowsArea(access, 'board'))) tabs.push(area);
    if (area === 'knowledge' && access.canReadLinkedNotes && allowsArea(access, area)) tabs.push('notes');
  }
  if (allowsArea(access, 'knowledge')) tabs.push('connections');
  tabs.push('members');
  if (allowsArea(access, 'settings')) tabs.push('settings');
  return tabs;
}

export function catalogueLabel(definition, field, translate) {
  const id = definition?.functionId;
  const original = BUILTIN_FUNCTIONS.find((entry) => entry.functionId === id);
  const text = String(definition?.[field] ?? '');
  return definition?.builtin && original?.[field] === text
    ? translate(`function_${id}_${field}`)
    : text;
}

export function memberGroup(member) {
  if (member.inherited) return 'inherited';
  if (member.active !== true) return 'expired';
  return member.expiresAt ? 'temporary' : 'people';
}

export function expiryToInstant(localValue, now = Date.now()) {
  if (!localValue) return null;
  const date = new Date(localValue);
  if (!Number.isFinite(date.getTime()) || date.getTime() <= now) throw new RangeError('Expiry must be in the future');
  return date.toISOString();
}

export function expiryToLocal(value) {
  if (!value) return '';
  const date = new Date(value);
  if (!Number.isFinite(date.getTime())) return '';
  const pad = (number) => String(number).padStart(2, '0');
  return `${date.getFullYear()}-${pad(date.getMonth() + 1)}-${pad(date.getDate())}T${pad(date.getHours())}:${pad(date.getMinutes())}:${pad(date.getSeconds())}`;
}
