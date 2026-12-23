// =============================================================================
// File: modules/org-structure/seat.js
// Description: A position typed as text, the same way on a card of the chart and
//   in a pasted list. Pure.
// =============================================================================

import { fold, startsWords } from '/js/modules/org-structure/structure.js';

/**
 * "Tester: Ewa Wisniewska" = the name of a position and who takes it. `person` is set only when the text
 * points at exactly one of `people`; nobody is taken by a guess.
 */
export function parseSeat(text, people) {
  const colon = text.indexOf(':');
  const title = (colon < 0 ? text : text.slice(0, colon)).trim();
  const who = colon < 0 ? '' : text.slice(colon + 1).trim();
  const list = who ? people.filter((p) => startsWords(p.name, who)) : [];
  const exact = list.filter((p) => fold(p.name) === fold(who));
  const person = exact.length === 1 ? exact[0] : list.length === 1 ? list[0] : null;
  return { title, who, list, person, exact: exact.length === 1 };
}
