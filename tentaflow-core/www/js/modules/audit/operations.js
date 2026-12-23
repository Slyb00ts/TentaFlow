// =============================================================================
// File: modules/audit/operations.js
// Purpose: The name of a refused operation in the audit log, which keeps the
//          name of the protocol. One nobody gave a place is shown by its own name.
// Example: operationName('ServiceListRequest') -> 'Serwisy: podgląd'
// =============================================================================

import { I18n } from '/js/i18n.js';
import { aboutOperation } from '/js/lib/operations.js';

export function operationName(request) {
  const { place, tried } = aboutOperation(request);
  if (!place) return String(request).replace(/Request$/, '');
  const name = I18n.t(place);
  return tried ? I18n.t(`audit.operation_${tried}`, { place: name }) : name;
}
