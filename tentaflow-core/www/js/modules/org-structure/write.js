// =============================================================================
// File: modules/org-structure/write.js
// Description: One write of the structure outside the draft (an absence, a
//   cover, a unit type): a refusal of a rule becomes a sentence of the
//   interface, and a change dated before today is confirmed once and repeated
//   with `confirmBackdated`.
// =============================================================================

import { ApiBinary } from '/js/protocol/api-binary-shim.js';
import { I18n } from '/js/i18n.js';
import { dateFormatHint, formatDay } from '/js/lib/date-format.js';
import { openConfirmWindow } from '/js/lib/actions/index.js';

const wt = (key, params) => I18n.t(`org_structure.write.${key}`, params);

/** The sentence for a write the server refused; a code this build has no sentence for still says which rule. */
export function writeErrorText(error) {
  const code = String(error?.code ?? '');
  const key = `org_structure.write.errors.${code}`;
  const text = I18n.t(key, { format: dateFormatHint(), date: error?.date ? formatDay(error.date) : '' });
  return text && text !== key ? text : wt('error_unknown', { code: code || error?.message || '-' });
}

function askBackdated(date) {
  return new Promise((resolve) => {
    let confirmed = false;
    const win = openConfirmWindow({
      kind: 'archive',
      title: wt('backdated_title'),
      subject: wt('backdated_subject', { date: formatDay(date) }),
      consequence: wt('backdated_note'),
      submitLabel: wt('backdated_confirm'),
      onSubmit: async () => { confirmed = true; },
    });
    win.addEventListener('closed', () => resolve(confirmed));
  });
}

/** Sends one write. A refusal is thrown as an Error with the sentence to show and the rule's `code`. */
export async function orgWrite(kind, payload) {
  let body = await ApiBinary.one(kind, payload);
  if (!body.ok && body.error?.code === 'backdated_confirmation_required' && !payload.confirmBackdated) {
    if (!(await askBackdated(body.error.date ?? payload.from ?? payload.validFrom ?? ''))) throw new Error(wt('backdated_declined'));
    body = await ApiBinary.one(kind, { ...payload, confirmBackdated: true });
  }
  if (!body.ok) throw Object.assign(new Error(writeErrorText(body.error)), { code: body.error?.code });
  return body;
}
