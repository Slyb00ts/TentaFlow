// ===== File: lib/org-name.js - the name an organization is shown by, shared by every screen =====
//
// The default organization is seeded by a migration with an English name in
// the database. Every screen shows it in the reader's language instead; the
// name in the database stays as it is, the command line and the API use it.

import { I18n } from '/js/i18n.js';

export const DEFAULT_ORG_ID = 'org-default';

/** `name` of the organization `orgId`, or the default one by its name in the reader's language. */
export function orgDisplayName(orgId, name) {
  return orgId === DEFAULT_ORG_ID ? I18n.t('tentabus.orgs.default_name') : name;
}
