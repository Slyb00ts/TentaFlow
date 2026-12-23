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

/** The sentence for this reason in the language of the page; empty when it is not one of these. */
function wordsOf(reason, t, request) {
  const code = reason?.code;
  if (code === 'no_right' || code === 'ask_owner') return noRight(code, request, t);
  if (PROCESS.has(code)) return t(`no_right.${code}`);
  if (REFUSED.has(code)) return t(`ready_roles.refused.${code}`);
  const what = MISSING[code];
  if (!what) return '';
  const name = reason.params?.[what] ?? '';
  return name === '*' ? t(`no_right.every_${what}`) : t(`no_right.${what}`, { name });
}

/**
 * `error` with its message in the language of the page, when its reason is one of these. The reason
 * is then used up: a screen that words reasons of its own would take it for one it does not know.
 */
export function inWords(error, t, request) {
  const words = wordsOf(error?.reason, t, request);
  if (words) Object.assign(error, { message: words, reason: null });
  return error;
}
