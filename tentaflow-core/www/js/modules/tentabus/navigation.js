// =============================================================================
// File: modules/tentabus/navigation.js
// Description: History for moves made inside the screen. Repaints and section
// picks only rewrite the address (`Router.replaceParams`); a tab picked on the
// strip or the breadcrumb, or a move from a card, an alert, a link or a row
// into another tab or view, leaves one entry behind, so Back returns to where
// the reader was.
// =============================================================================

const sameParams = (a, b) => {
  const key = (params) => new URLSearchParams(Object.entries(params || {}).filter(([, v]) => v != null && v !== '').sort()).toString();
  return key(a) === key(b);
};

/**
 * Wraps a context's `go(action, ...)`. The handler runs as before, and it may
 * move through several states on the way (a tab, then a topic on it), each of
 * which the screen writes with `replaceParams`. When it ended on another
 * address, the starting one is put back and the final one pushed: exactly one
 * entry per move, none for an action that opens a window or changes nothing.
 * A `back` action and a section pick (the section menu is the page's own tab
 * strip) only replace, so neither stacks entries. A move that hands on to
 * another wrapped `go` is still one move: only the outermost call writes.
 */
const REPLACE_ONLY = new Set(['back', 'section']);
let depth = 0;

export function intoView(go, router) {
  return function intoViewGo(action, ...rest) {
    if (depth > 0 || REPLACE_ONLY.has(action?.kind)) return go.call(this, action, ...rest);
    const from = router.currentParams();
    depth += 1;
    let result;
    try {
      result = go.call(this, action, ...rest);
    } finally {
      depth -= 1;
    }
    const to = router.currentParams();
    if (!sameParams(from, to)) {
      router.replaceParams(from);
      router.pushParams(to);
    }
    return result;
  };
}
