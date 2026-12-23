// =============================================================================
// File: protocol/missing-right.js
// Description: The refusals any screen can meet, in the words of the reader: a
//       place they may not look at or change, a model or a flow they have no
//       right to, a change of an account nobody may make. The server gives the
//       code in `reason`, the screens show `message`.
// =============================================================================

import { aboutOperation } from '../lib/operations.js';

const MISSING = { no_right_to_model: 'model', no_right_to_flow: 'flow' };

/** Changes of accounts, groups and sign-in providers that are refused to everybody. */
const REFUSED = new Set(['last_administrator', 'built_in_group', 'role_group', 'sso_role_missing']);

/** Refusals of a process and of a task of a process. */
const PROCESS = new Set(['process_starter_only', 'process_task_not_open', 'not_in_organization']);

/** What the person may not do, where, and whom to ask: the owner or an administrator. */
function noRight(code, request, t) {
  const { place, tried } = aboutOperation(request);
  if (!place) return t('no_right.anything');
  const what = code === 'ask_owner' ? code : tried === 'view' ? 'see' : 'do';
  return t(`no_right.${what}`, { place: t(place) });
}

/** `error` with its message in the language of the page, when its reason is one of these. */
export function inWords(error, t, request) {
  const code = error?.reason?.code;
  if (code === 'no_right' || code === 'ask_owner') error.message = noRight(code, request, t);
  if (PROCESS.has(code)) error.message = t(`no_right.${code}`);
  if (REFUSED.has(code)) error.message = t(`ready_roles.refused.${code}`);
  const what = MISSING[code];
  if (what) {
    const name = error.reason.params?.[what] ?? '';
    error.message = name === '*' ? t(`no_right.every_${what}`) : t(`no_right.${what}`, { name });
  }
  return error;
}
