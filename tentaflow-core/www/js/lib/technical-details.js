// =============================================================================
// File: lib/technical-details.js
// Purpose: What the server said in its own words, folded under the sentence the
//          page tells instead of it. Only for a sentence that leaves something out.
// Example: const fold = technicalDetails(message);
//          if (fold) alert.appendChild(fold);
// =============================================================================

import { I18n } from '/js/i18n.js';
import { technicalDetail } from '/js/protocol/server-words.js';

/** A closed fold with the text of the server behind `message`; null when the message says all there is. */
export function technicalDetails(message) {
  const text = technicalDetail(message);
  if (!text) return null;
  const fold = document.createElement('details');
  fold.className = 'technical-details';
  const label = document.createElement('summary');
  label.textContent = I18n.t('common.technical_details');
  const said = document.createElement('div');
  said.className = 'technical-details__text';
  said.lang = 'en';
  said.textContent = text;
  fold.append(label, said);
  return fold;
}
