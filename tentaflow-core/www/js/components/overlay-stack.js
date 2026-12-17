// =============================================================================
// File: overlay-stack.js - the one order of windows and dialogs
// Purpose: tf-window and tf-modal share one stack, the last raised on top. It
//          gives every overlay its paint layer and decides which one takes
//          Escape and Tab and where focus may return, so a window opened from
//          a dialog paints above it and owns the keyboard until it goes.
//          An overlay provides `_layerFloor` (the lowest layer of its kind),
//          `_applyLayer(z)` and `_blocksPage()` (whether nothing under it may
//          be reached).
// Example: raiseOverlay(win); topOverlay() === win; dropOverlay(win);
// =============================================================================

const stack = [];

// Below the update overlay (9998), the toasts and the connection overlay
// (9999): an overlay never covers what tells the user the app's state.
export const LAYER_CEILING = 9997;

// Layers come from the stack position, never from a counter, so reopening
// does not climb: each overlay sits on the lowest layer of its kind that is
// above the one under it.
function relayer() {
  let next = 0;
  for (const o of stack) {
    const z = Math.min(Math.max(o._layerFloor, next), LAYER_CEILING);
    o._applyLayer(z);
    next = z + 1;
  }
}

/** Puts `el` on top of every other window and dialog. */
export function raiseOverlay(el) {
  const i = stack.indexOf(el);
  if (i >= 0) stack.splice(i, 1);
  stack.push(el);
  relayer();
}

/** Takes `el` off the stack. */
export function dropOverlay(el) {
  const i = stack.indexOf(el);
  if (i < 0) return;
  stack.splice(i, 1);
  relayer();
}

/** Shown: rendered, and not inside a closed or closing (inert) overlay. */
export function shownOverlay(el) {
  return el.checkVisibility() && !el.closest('[inert]');
}

// Shown overlays bottom to top as they paint, where only the last place of
// each counts. One nested in another's markup paints inside that one's
// layer, so it is listed again after its holder whatever order they were
// raised in.
function paintOrder() {
  const shown = stack.filter(shownOverlay);
  const order = [];
  const visit = (o) => {
    order.push(o);
    for (const n of shown) if (n !== o && o.contains(n)) visit(n);
  };
  for (const o of shown) visit(o);
  return order;
}

/** The overlay painted on top, the one that takes Escape and Tab. */
export function topOverlay() {
  return paintOrder().at(-1) ?? null;
}

/** The highest overlay that keeps everything under it out of reach. */
export function topBlocker() {
  return paintOrder().findLast((o) => o._blocksPage()) ?? null;
}

/** Whether the user can reach `el`: shown, and not under a blocking overlay. */
export function reachable(el) {
  if (!shownOverlay(el)) return false;
  const order = paintOrder();
  const blocker = order.findLastIndex((o) => o._blocksPage());
  if (blocker < 0) return true;
  return order.findLastIndex((o) => o.contains(el)) >= blocker;
}
