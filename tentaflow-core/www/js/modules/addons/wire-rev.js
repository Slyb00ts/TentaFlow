// =============================================================================
// File: modules/addons/wire-rev.js
// Description: Words Core's refusal of an addon built for another addon wire
//              revision. Core sends it with a stable
//              `addon_wire_rev_refused:<found|missing>:<expected>:` prefix
//              (enable toggle and panel open alike); any other text is not ours.
// =============================================================================

import { I18n } from '/js/i18n.js';

const REFUSAL = /addon_wire_rev_refused:(missing|-?\d+):(\d+):/;

/** Localized text of a wire revision refusal, or null for any other message. */
export function wireRevRefusalText(message) {
  const match = REFUSAL.exec(String(message ?? ''));
  if (!match) return null;
  const [, found, expected] = match;
  return found === 'missing'
    ? I18n.t('addon_wire_rev.missing', { expected })
    : I18n.t('addon_wire_rev.mismatch', { found, expected });
}
