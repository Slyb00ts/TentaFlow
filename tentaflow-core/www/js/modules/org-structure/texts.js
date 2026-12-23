// =============================================================================
// File: modules/org-structure/texts.js
// Description: The texts and small pieces of markup every part of the structure
//   screen uses the same way.
// =============================================================================

import { I18n } from '/js/i18n.js';
import { escapeHtml } from '/js/utils.js';
import { avatarHtml } from '/js/components/tf-org-chart.js';

/** A text of the structure screen (`org_structure.editor.*`). */
export const et = (key, params) => I18n.t(`org_structure.editor.${key}`, params);

/** Picture, name and one line under it: a person wherever one is listed. */
export function personHtml(app, person, note = '', { size = '' } = {}) {
  return `${avatarHtml(person, person && app.photo(person.key), size)}<span class="oc-who"><b>${escapeHtml(person?.name ?? et('vacancy'))}</b>`
    + `${note ? `<small>${escapeHtml(note)}</small>` : ''}</span>`;
}
