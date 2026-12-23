// ===== File: lib/user-names.js - display names of the organisation's accounts, by account id =====
//
// Lists that carry only an account id (who started a run, who saved a version)
// read the name here with one request for the whole list. The roster is
// Admin-only: for everybody else the map is empty and the caller shows its
// neutral text, never the id.

import { I18n } from '/js/i18n.js';
import { ApiBinary } from '/js/protocol/api-binary-shim.js';

/**
 * The name the server sent beside an account id. For an account that is gone it
 * repeats the id, which is no name.
 */
export function personName(name, userId) {
  return name && name !== userId ? String(name) : I18n.t('references.unavailable.users');
}

/** Map account id -> name; empty when the caller may not read the roster. */
export async function loadUserNames() {
  const me = await ApiBinary.one('authMeRequest').catch(() => null);
  if (me?.role !== 'admin') return new Map();
  const resp = await ApiBinary.action('iamListUsersRequest').catch(() => null);
  return new Map((resp?.users ?? [])
    .map((user) => [user.id, user.displayName || user.username || user.email])
    .filter(([id, name]) => id && name));
}
