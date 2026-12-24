// =============================================================================
// File: js/components/chart-tones.js
// Description: Colours of the series that carry no meaning of their own. Every
//              chart takes them in the same order (--tf-data-1 … 5), so a
//              second chart of the same data has the same colours. A series
//              that names its tone (success, critical …) keeps it.
// =============================================================================

export const DATA_TONES = ['data-1', 'data-2', 'data-3', 'data-4', 'data-5'];

export function withTones(list) {
  return (Array.isArray(list) ? list : []).map((item, i) => (
    item && !item.tone ? { ...item, tone: DATA_TONES[i % DATA_TONES.length] } : item
  ));
}
