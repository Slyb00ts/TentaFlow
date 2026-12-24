// =============================================================================
// File: modules/audit/words.js
// Purpose: What an audit entry says, in words. The log keeps action codes and
//          JSON; the screen shows what happened, to whom, from what to what and
//          why. An action without words of its own gets them from operations.js.
// Example: whatHappened(entry) -> 'Nieudane logowanie'
//          whatAbout(entry)    -> 'anna · złe hasło · 12 razy'
// =============================================================================

import { I18n } from '/js/i18n.js';
import { ROLES, roleName } from '/js/lib/ready-roles.js';
import { eventName, operationName } from '/js/modules/audit/operations.js';

const t = (key, vars) => I18n.t(`audit.${key}`, vars);

/** Action code -> key of its name under `audit.what`. */
const WHAT = {
  'user.login': 'login',
  'user.logout': 'logout',
  'user.logout_idle': 'idle_end',
  'user.login_failed': 'login_failed',
  'user.password_change': 'password_change',
  'user.second_factor_on': 'second_factor_on',
  'user.second_factor_off': 'second_factor_off',
  'user.second_factor_codes': 'second_factor_codes',
  'user.recovery_code_used': 'recovery_code_used',
  'sso.login': 'sso_login',
  'sso.login_refused': 'sso_refused',
  'sso.user_created': 'user_create',
  'sso.provider.create': 'sso_provider_create',
  'sso.provider.delete': 'sso_provider_delete',
  'apikey.login': 'key_used',
  'apikey.refused': 'key_refused',
  's3.login': 's3_key_used',
  's3.login_failed': 's3_key_refused',
  's3.object.refused': 'denied',
  's3.object.describe': 'file_described',
  's3.bucket.fields': 'file_fields',
  'access.denied': 'denied',
  'iam.user.create': 'user_create',
  'iam.user.update': 'user_update',
  'iam.user.role': 'user_role',
  'iam.user.block': 'user_block',
  'iam.user.unblock': 'user_unblock',
  'iam.user.delete': 'user_delete',
  'iam.user.password_reset': 'password_reset',
  'iam.user.groups': 'user_groups',
  'iam.user.second_factor_clear': 'second_factor_clear',
  'iam.group.create': 'group_create',
  'iam.group.update': 'group_update',
  'iam.group.delete': 'group_delete',
  'iam.permission.set': 'right_set',
  'iam.permission.clear': 'right_clear',
  'org.member.add': 'member_add',
  'org.member.role': 'member_role',
  'org.member.remove': 'member_remove',
  'org.created': 'org_create',
  'org.deleted': 'org_delete',
  'apikey.create': 'key_create',
  'apikey.delete': 'key_delete',
  'apikey.rotate': 'key_rotate',
  'apikey.scope.set': 'right_set',
  'apikey.scope.clear': 'right_clear',
  'bus.acl.set': 'right_set',
  's3.acl.set': 'right_set',
  's3.acl.clear': 'right_clear',
  addon_permission_set: 'right_set',
  addon_permission_default_set: 'right_default',
  addon_visibility_set: 'app_visibility',
  addon_admin_only_set: 'app_visibility',
  'alias.visibility.set': 'model_visibility',
  'model.visibility.set': 'model_visibility',
  'ml_studio.member': 'right_set',
  'ml_studio.grant': 'right_set',
  'tentaquant.share': 'right_set',
  'tentavm.host.grant': 'right_set',
  'camera.share': 'right_set',
  's3.key.create': 's3_key_create',
  's3.key.delete': 's3_key_delete',
  's3.key.rotate': 's3_key_rotate',
  's3.key.rotate_out': 's3_key_rotate',
  's3.key.disable': 's3_key_off',
  's3.key.enable': 's3_key_on',
  'alias.consumer.grant': 'right_set',
  'alias.consumer.revoke': 'right_clear',
  'model.consumer.grant': 'right_set',
  'model.consumer.revoke': 'right_clear',
  'addon.access.approve': 'right_set',
  'addon.access.deny': 'denied',
  'code_studio.workspace_member_set': 'right_set',
  'code_studio.admin_member_self_add': 'right_set',
  'code_studio.creator_grant_set': 'right_set',
  'code_studio.workspace_member_remove': 'right_clear',
  'project_studio.creator_grant.added': 'right_set',
  'project_studio.creator_grant.removed': 'right_clear',
  'project_studio.member.removed': 'right_clear',
  'project_studio.ownership_transferred': 'owner_change',
  'api.site.add': 'site_add',
  'api.site.remove': 'site_remove',
  'api.address.allow': 'address_allow',
  'api.address.forbid': 'address_forbid',
  'api.address.remove': 'address_remove',
  'api.requests.keep': 'requests_kept',
  'audit.data_actions.off': 'data_actions_off',
  'audit.data_actions.on': 'data_actions_on',
  'audit.export': 'log_export',
  'audit.cleanup': 'log_cleanup',
  'ai.completion': 'model_answer',
  'flow_run.request_started': 'flow_start',
  'mesh.network_config.update': 'network_change',
  'alerts.recipient.set': 'alerts_who',
  'alerts.recipient.remove': 'alerts_who_less',
  'mail.server.set': 'mail_server',
  'mail.server.remove': 'mail_server_off',
  'mail.sent': 'mail_sent',
  'mail.given_up': 'mail_given_up',
  'takeout.start': 'takeout_start',
  'takeout.pause': 'takeout_pause',
  'takeout.resume': 'takeout_resume',
  'takeout.stop': 'takeout_stop',
  'takeout.end': 'takeout_end',
};

/** Actions this file knows whose details are a sentence of the server that belongs under the name. */
const TELLING = new Set(['mesh.network_config.update']);

/** Reasons the server writes as codes, with words under `audit.reason`. */
const REASONS = new Set([
  'wrong_password', 'wrong_current_password', 'unknown_login', 'account_off', 'too_many_attempts',
  'too_many_from_address', 'no_account', 'invalid_answer', 'unknown_key', 'no_key', 'key_off', 'address',
  'owner_off', 'check_failed', 'wrong_secret', 'expired', 'no_right', 'not_signed_in',
  'many_different', 'wrong_code', 'used_code', 'too_many_codes',
]);

/** Values of a right that have words under `audit.level`. */
const LEVELS = new Set(['allow', 'deny', 'inherit', 'mixed', 'admin', 'power_user', 'user', 'private', 'restricted', 'public', 'owner', 'editor', 'viewer', 'lab']);

/** The details of an entry as an object; text that is no object stays text. */
export function detailsOf(entry) {
  const raw = entry?.details;
  if (raw == null || raw === '') return {};
  try {
    const parsed = JSON.parse(raw);
    if (parsed && typeof parsed === 'object' && !Array.isArray(parsed)) return parsed;
  } catch { /* plain text */ }
  return { text: String(raw) };
}

export function whatHappened(entry) {
  const key = WHAT[entry.action];
  return key ? t(`what.${key}`) : eventName(entry.action) || entry.action;
}

export function reasonOf(details) {
  if (!details.reason) return '';
  return REASONS.has(details.reason) ? t(`reason.${details.reason}`) : String(details.reason);
}

function level(value) {
  if (value == null || value === '') return t('level.none');
  if (typeof value === 'boolean') return t(value ? 'level.yes' : 'level.no');
  if (ROLES.includes(value)) return roleName(value);
  return LEVELS.has(value) ? t(`level.${value}`) : String(value);
}

/** The old and the new value, when the entry is about a change. */
export function changeOf(details) {
  const change = details.role?.to !== undefined ? details.role : details.level;
  if (change && typeof change === 'object') return { from: level(change.from), to: level(change.to) };
  for (const name of ['grant_mode', 'visible', 'admin_only']) {
    if (`${name}_new` in details) return { from: level(details[`${name}_old`]), to: level(details[`${name}_new`]) };
  }
  return null;
}

/** The person, group, key or thing an entry is about, by name when it has one. */
export function subjectOf(entry, details) {
  if (TELLING.has(entry.action)) return '';
  const name = details.username || details.name || details.subject_name || details.group_name;
  if (name) return String(name);
  const [kind, ...rest] = String(entry.resource ?? '').split(':');
  const id = rest.join(':');
  if (kind === 'operation') return operationName(id);
  if (kind === 'takeout') return String(details.folder ?? '');
  if (kind === 'api_requests') return details.keep_days ? t('requests.days', { count: details.keep_days }) : t('tab_requests');
  if (kind === 'data_actions') return '';
  if (['auth', 'login', 'many', 'user', 'apikey', 's3_key'].includes(kind) && !id) return '';
  return id || kind;
}

/** What a changed right is a right to, by name. */
function rightTo(entry, details) {
  if (details.resource_name) return String(details.resource_name);
  if (!details.subject) return '';
  // The rights of a key are written under the key.
  const about = String(entry.resource ?? '').startsWith('apikey:') ? details.resource : entry.resource;
  // An id of several parts ends with the name.
  const id = String(about ?? '').split('\u001f').pop().replace(/^[a-z0-9_]+:/, '');
  return id === '*' ? t('every') : id;
}

/** Which right of a module or a topic a change is about. */
function whichRight(details) {
  if (details.permission_id === '*') return t('every_right');
  return details.permission_name || details.permission_id || (details.right !== '*' && details.right) || '';
}

/** The person or thing and, of a changed right, what it is a right to. */
export function aboutOf(entry, details) {
  return [subjectOf(entry, details), rightTo(entry, details), whichRight(details)].filter(Boolean).join(' · ');
}

/** One line under the name of what happened. */
export function whatAbout(entry) {
  const details = detailsOf(entry);
  const change = changeOf(details);
  const count = Number(details.count ?? 1);
  const names = (list) => (Array.isArray(list) && list.length ? list.join(', ') : '');
  return [
    subjectOf(entry, details),
    // What was tried with a thing the person may not use.
    entry.action === 'access.denied' && details.operation ? operationName(details.operation) : '',
    rightTo(entry, details),
    typeof details.role === 'string' ? level(details.role) : '',
    names(details.added) && t('added', { names: names(details.added) }),
    names(details.removed) && t('removed', { names: names(details.removed) }),
    whichRight(details),
    change ? `${change.from} → ${change.to}` : '',
    details.previous_access_ended ? t('previous_access_ended') : '',
    details.left === undefined ? '' : t('codes_left', { count: details.left }),
    reasonOf(details),
    count > 1 ? t('times', { count }) : '',
    // Written for the program, so it stands here only where nothing else says what happened.
    details.text && (TELLING.has(entry.action) || !(WHAT[entry.action] || eventName(entry.action))) ? details.text : '',
  ].filter(Boolean).join(' · ');
}

export function whoDidIt(entry) {
  if (entry.userName) return entry.userName;
  if (entry.userId != null) return t('who_deleted');
  const { by } = detailsOf(entry);
  if (by) return t('who_key', { name: by });
  if (entry.addonId) return entry.addonId;
  return entry.ipAddress ? '-' : t('who_system');
}
