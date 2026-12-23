// =============================================================================
// File: protocol/missing-right.js
// Description: The refusals any screen can meet, in the words of the reader: the
//       model or the flow somebody chose is one they have no right to, or the
//       change of an account is one nobody may make. The server names it in
//       `reason`, the screens show `message`.
// =============================================================================

const MISSING = { no_right_to_model: 'model', no_right_to_flow: 'flow' };

/** Changes of accounts, groups and sign-in providers that are refused to everybody. */
const REFUSED = new Set(['last_administrator', 'built_in_group', 'role_group', 'sso_role_missing']);

/** `error` with its message in the language of the page, when its reason is one of these. */
export function inWords(error, t) {
  const code = error?.reason?.code;
  if (REFUSED.has(code)) error.message = t(`ready_roles.refused.${code}`);
  const what = MISSING[code];
  if (what) {
    const name = error.reason.params?.[what] ?? '';
    error.message = name === '*' ? t(`no_right.every_${what}`) : t(`no_right.${what}`, { name });
  }
  return error;
}
