// =============================================================================
// File: modules/addons/wire-rev.js
// Description: Words Core's refusal of an addon built for another addon wire
//              revision. Core sends it with a stable
//              `addon_wire_rev_refused:<found|missing|duplicate>:<expected>:` prefix
//              (package upload, enable toggle and panel open alike); any other
//              text is not ours. A package has two more refusals of its own:
//              code for the browser, which only bundled addons may carry, and a
//              flow block with a port of an unknown type
//              (`addon_port_type_refused:[block, port, type, known types]`).
// =============================================================================

import { I18n } from '/js/i18n.js';

const REFUSAL = /addon_wire_rev_refused:(missing|duplicate|-?\d+):(\d+):/;
const PORT_TYPE = /addon_port_type_refused:(\[.*\])/s;

/** Localized text of a wire revision refusal, or null for any other message. */
export function wireRevRefusalText(message) {
  const match = REFUSAL.exec(String(message ?? ''));
  if (!match) return null;
  const [, found, expected] = match;
  return I18n.t(`addon_wire_rev.${/\d/.test(found) ? 'mismatch' : found}`, { found, expected });
}

/** Localized text of a refused package, or null for any other message. */
export function packageRefusalText(message) {
  const portType = PORT_TYPE.exec(String(message ?? ''));
  if (portType) {
    const [block, port, type, known] = JSON.parse(portType[1]);
    return I18n.t('addon_wire_rev.port_type', { block, port, type, known });
  }
  if (String(message ?? '').includes('client_code_bundled_only')) return I18n.t('addon_wire_rev.client_code');
  return wireRevRefusalText(message);
}
