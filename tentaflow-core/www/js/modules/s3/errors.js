// ===== File: modules/s3/errors.js - what a refusal says to a person =====
//
// A refusal is worded from `reason.code` and `reason.params`
// (S3-7-KOMUNIKATY.md §7), never from the server's English message. That one
// is shown only under "Szczegóły techniczne", beside an unknown code.

import { T, fmtDay, fmtNumber, fmtSize } from '/js/modules/s3/format.js';

/** Every code of §7. `i18n-parity.test.js` keeps the list and the texts together. */
export const REASONS = [
  'role', 'not_administrator', 'other_organization', 'access_denied', 'no_such_bucket', 'no_such_key', 'no_such_version',
  'no_such_user', 'no_such_access_key', 'no_such_node', 'object_deleted', 'nothing_to_restore', 'delete_is_permanent',
  'confirm_required', 'legal_hold', 'retention', 'lock_unreadable', 'lock_off', 'lock_stays', 'lock_needs_versions',
  'versions_off', 'archive_only', 'customer_key', 'quota_exceeded', 'too_many', 'link_too_long', 'access_changed',
  'object_changed', 'plan_changed', 'work_unknown', 'policy_readable', 'cleanup_changed', 'tags_changed', 'cors_changed',
  'settings_unreadable', 'policy_invalid', 'invalid', 'bucket_name_taken', 'bucket_name_invalid', 'bucket_not_empty',
  'bucket_state', 'refused_by_settings', 'past_project_end', 'not_in_project', 'key_inactive', 'key_changed',
  'writes_paused', 'busy', 'not_running', 'node_unreachable', 'bucket_unreachable', 'internal',
  'folder_path', 'folder_is_file', 'folder_no_access', 'folder_read_only', 'folder_unreadable', 'folder_reserved', 'folder_in_use', 'folder_held', 'folder_other_store',
  'folder_without_store', 'folder_full', 'port_taken', 'port_forbidden', 'address_wrong', 'public_address', 'certificate_pair',
  'certificate_unreadable', 'keys_pending', 'start_failed',
  'search_stale', 'index_unavailable', 'index_file_failed', 'index_db_failed', 'index_db_missing', 'index_db_unusable',
  'field_unknown', 'field_value', 'description_too_long', 'fields_changed', 'transfer_changed', 'naming_changed', 'name_refused',
  'keeping_changed', 'keeping_removes', 'archive_silent', 'archive_gone', 'archive_denied', 'archive_full', 'archive_unversioned', 'archive_nobody', 'keeping_failed',
  'file_locked', 'file_sealed', 'file_damaged', 'copy_differs', 'copy_name_too_long', 'file_came_back', 'file_in_table', 'copy_refused',
  'tables_bucket',
];

/** What the browser itself meets on the way: no answer, or the storage's own refusal of a transfer. */
export const LOCAL_REASONS = ['offline', 'storage_unreachable', 'storage_refused', 'already_stored', 'file_damaged', 'checksum_missing', 'file_gone', 'unreachable_name', 'port_wrong'];

const PERMISSIONS = ['read', 'write', 'admin', 'keys'];
/** The fields a form names; the server's other spellings of them are in `FIELD_OF`. */
const FIELDS = ['name', 'buckets', 'prefixes', 'source_ips', 'tags', 'origins', 'methods', 'rules', 'days', 'subject', 'grant', 'date', 'project', 'owner', 'fields', 'naming', 'kinds', 'archive'];
const FIELD_OF = {
  expire_days: 'days', noncurrent_days: 'days', abort_uploads_days: 'days', max_age_secs: 'days', default_retention: 'days', mode: 'days',
  rule: 'rules', id: 'rules', grants: 'buckets', actions: 'buckets', until_ms: 'date', project_id: 'project', owner_access_key_id: 'owner',
};

/** An error of this page's own making, worded like the server's. */
export function localError(code, params = {}, message = '') {
  return Object.assign(new Error(message || code), { reason: { code, params } });
}

/** The code of a refusal; `offline` when no answer came at all, empty for one without a reason (and for a fault of the page). */
export function reasonCode(err) {
  if (err?.reason?.code) return err.reason.code;
  const fault = err instanceof TypeError || err instanceof ReferenceError;
  return err instanceof Error && err.reason === undefined && !fault ? 'offline' : '';
}

/** The access rules of a bucket do not read: the one refusal that has a repair. */
export const brokenRules = (err) => reasonCode(err) === 'settings_unreadable' && err.reason.params?.part === 'policy';

const DENIED = new Set(['role', 'not_administrator', 'other_organization', 'access_denied']);
const GONE = new Set(['no_such_bucket', 'no_such_key', 'no_such_version', 'object_deleted', 'no_such_access_key']);
/** The server has no such thing for this person: it was deleted, or belongs to an organization they have left. */
export const isGone = (err) => GONE.has(reasonCode(err));
/** What a page shows is not for this person any more. Any other refusal may pass by itself. */
export const isClosed = (err) => DENIED.has(reasonCode(err)) || isGone(err) || brokenRules(err)
  // The checks that stand before the store (session, application) refuse without a reason.
  || (!reasonCode(err) && ['PolicyDenied', 'AuthRequired', 'AppUnavailable'].includes(err?.code));

/** Whether the person runs the store: only they are told which node is silent. */
let admin = false;
export const viewerIsAdmin = (yes) => { admin = Boolean(yes); };
/** Whether the person runs the platform too: only they can open Mesh and look at the node. */
let platform = false;
export const viewerRunsPlatform = (yes) => { platform = Boolean(yes); };
/** What a store administrator does about a silent node: look at it in Mesh, or tell who can. */
export const nodeAdvice = () => T(platform ? 'error.node_check' : 'error.node_tell');

function wordsOf(code, p) {
  const day = p.until_ms ? fmtDay(Number(p.until_ms)) : '';
  switch (code) {
    case 'role': {
      const right = String(p.permission || '').replace(/^s3\./, '');
      return PERMISSIONS.includes(right) ? T(`error.role_${right}`) : T('error.role');
    }
    case 'retention': return T(p.mode === 'COMPLIANCE' ? 'error.retention_compliance' : 'error.retention', { day });
    case 'past_project_end': return T('error.past_project_end', { day });
    case 'link_too_long': return T('error.link_too_long', { days: Math.floor(Number(p.max_secs || 604800) / 86400) });
    case 'too_many': return T('error.too_many', { limit: p.limit || '' });
    case 'node_unreachable': return admin ? `${T('error.node_unreachable', { name: p.name || p.node || '' })} ${nodeAdvice()}` : T('error.part_silent');
    case 'keeping_removes': return T('error.keeping_removes', { n: Number(p.count || 0), count: fmtNumber(Number(p.count || 0)) });
    case 'already_stored': return p.name ? T('error.already_stored_as', { name: p.name }) : T('error.already_stored');
    case 'name_refused': return [T('error.name_refused', { example: p.example || '' }), p.values ? T('error.name_part', { part: p.part || '', values: p.values }) : ''].filter(Boolean).join(' ');
    case 'invalid': {
      const field = FIELD_OF[p.field] || p.field;
      if (!FIELDS.includes(field)) return T('error.invalid');
      const where = p.index != null && p.index !== '' ? ` ${T('error.invalid_index', { n: Number(p.index) + 1 })}` : '';
      return T('error.invalid_field', { field: T(`field.${field}`) }) + where;
    }
    default: return T(`error.${code}`, { ...p, size: p.size ? fmtSize(p.size) : '', need: p.need ? fmtSize(p.need) : '' });
  }
}

/** Codes whose sentence is too general to act on: the server's own words stand under it. */
const DETAILED = new Set(['internal', 'storage_refused', 'policy_invalid', 'settings_unreadable', 'folder_unreadable', 'certificate_unreadable', 'start_failed']);

/** `{ code, text, tech }`: the sentence to show, and the technical text for the details when the sentence does not say enough. */
export function explain(err) {
  const code = reasonCode(err);
  const params = err?.reason?.params || {};
  const known = REASONS.includes(code) || LOCAL_REASONS.includes(code);
  let text = known ? wordsOf(code, params) : T('error.unknown');
  if (params.bucket && !text.includes(params.bucket)) text = T('error.in_bucket', { bucket: params.bucket, text });
  if (params.outcome === 'unknown') text += ` ${T('error.outcome_unknown')}`;
  if (params.sessions_ended) text += ` ${T('error.sessions_ended')}`;
  return { code, text, tech: !known || DETAILED.has(code) ? String(err?.message || '') : '' };
}

export const errorText = (err) => explain(err).text;
