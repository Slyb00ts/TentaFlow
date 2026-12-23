// =============================================================================
// File: protocol/missing-right.js
// Description: The refusals any screen can meet, in the words of the reader: the
//       model or the flow somebody chose is one they have no right to. The
//       server names it in `reason`, the screens show `message`.
// =============================================================================

const MISSING = { no_right_to_model: 'model', no_right_to_flow: 'flow' };

/** `error` with its message in the language of the page, when it says what right is missing. */
export function inWords(error, t) {
  const what = MISSING[error?.reason?.code];
  if (what) {
    const name = error.reason.params?.[what] ?? '';
    error.message = name === '*' ? t(`no_right.every_${what}`) : t(`no_right.${what}`, { name });
  }
  return error;
}
