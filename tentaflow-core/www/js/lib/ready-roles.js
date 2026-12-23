// =============================================================================
// File: lib/ready-roles.js
// Description: The ready roles in the words of the reader. The server names a
//       role by a key. The groups that come with the product have the same ids on
//       every node (`auth/ready_roles.rs`), so any screen that knows the id of a
//       group can name it here; the stored names are in one language.
// =============================================================================

import { I18n } from '/js/i18n.js';
import { escapeHtml } from '/js/utils.js';

/** In the order an administrator is offered them, the widest one last. */
export const ROLES = ['analyst', 'researcher', 'biobank_operator', 'auditor', 'administrator'];

/** The group that keeps what everybody could do before the roles. */
export const PREVIOUS_ACCESS = '00000000-0000-4000-8000-000000000002';

/** Id of a group that comes with the product -> its name under `ready_roles`. */
const BUILT_IN = {
  [PREVIOUS_ACCESS]: 'previous_access',
  '00000000-0000-4000-8000-000000000011': 'analyst',
  '00000000-0000-4000-8000-000000000012': 'researcher',
  '00000000-0000-4000-8000-000000000013': 'biobank_operator',
  '00000000-0000-4000-8000-000000000014': 'auditor',
};

export const roleName = (key) => I18n.t(`ready_roles.${key || 'none'}`);

export const roleSays = (key) => I18n.t(`ready_roles.${key || 'none'}_desc`);

/** The name of a group; one that comes with the product is said in the language of the page. */
export const groupName = ({ id, name }) => (BUILT_IN[id] ? roleName(BUILT_IN[id]) : name);

export const groupSays = ({ id, description }) => (BUILT_IN[id] ? roleSays(BUILT_IN[id]) : description || '');

export const isBuiltIn = ({ id }) => id in BUILT_IN;

/** Whether the group is the one of a ready role: it is given and taken with the role. */
export const isRoleGroup = (group) => isBuiltIn(group) && group.id !== PREVIOUS_ACCESS;

/**
 * What an administrator should know after the update: how many people still do
 * what everybody could, and that this includes every new model and flow.
 */
export function previousAccessNote(groups) {
  const count = Number(groups.find((g) => g.id === PREVIOUS_ACCESS)?.memberCount ?? 0);
  if (!count) return '';
  return `<p class="perm-header-hint">${escapeHtml(I18n.t('ready_roles.previous_access_count', { count }))}
    <a href="#/users?group=${PREVIOUS_ACCESS}">${escapeHtml(I18n.t('ready_roles.previous_access_open'))}</a></p>`;
}

/** The role of the signed-in person, as `authMeRequest` answers. */
export function sessionRole(me) {
  if (me?.readyRole) return roleName(me.readyRole);
  return I18n.t(me?.role === 'power_user' ? 'users.role_power' : 'role.user');
}
