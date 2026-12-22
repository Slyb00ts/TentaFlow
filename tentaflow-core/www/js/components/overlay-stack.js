// =============================================================================
// File: overlay-stack.js - the one order of windows, dialogs and the update prompt
// Purpose: tf-window, tf-modal and the update prompt share one stack, the last
//          raised on top. It gives every overlay its paint layer, hands Escape
//          and Tab to the overlay painted on top (one key, one overlay), and
//          returns focus when an overlay that took it goes. Paint order and
//          keyboard order are one computation: the layers this module applies
//          and the page order, as the browser paints them.
//          An overlay provides `_layerFloor` (the lowest layer of its kind),
//          `_applyLayer(z)`, `_blocksPage()` (whether nothing under it may be
//          reached) and `_overlayKey(e)`; one that takes focus also provides
//          `_focusInto()` and `_closed()`.
// Example: openOverlay(dialog); topOverlay() === dialog; closeOverlay(dialog);
// =============================================================================

// Raise order, the last raised on top.
const stack = [];
const layers = new Map();
// Overlays that took focus, in the order they opened (`_openedAt`). One
// removed from the page keeps its entry until the task's microtask
// (`settleLeaving`), so a move to another parent keeps its place.
const opened = [];
// Overlays closed or taken out of the page in this task. Their focus return
// is settled once, in one microtask, so the result does not depend on the
// order they left in or on how each one left.
const leaving = new Set();
let openSeq = 0;

// Below the toasts and the connection overlay (9999): a window or dialog
// never covers what tells the user the app's state. A system dialog (the
// update prompt, tf-modal `system`) has its own floor above it (9998).
const LAYER_CEILING = 9997;

const FOCUSABLE = 'a[href], button:not([disabled]), input:not([disabled]):not([type="hidden"]), '
  + 'select:not([disabled]), textarea:not([disabled]), [contenteditable]:not([contenteditable="false"]), [tabindex]';

// The parent in the composed tree, through a shadow root to its host.
function parentOf(n) {
  return n.parentNode || (n.nodeType === 11 ? n.host ?? null : null);
}

// Whether `el` lies in `o`'s markup, also through shadow roots.
function holds(o, el) {
  for (let n = el && parentOf(el); n; n = parentOf(n)) if (n === o) return true;
  return false;
}

/** Whether `el` is `o` or lies in its markup, also through shadow roots
 *  (Node.contains stops at a shadow boundary). */
export function within(o, el) {
  return o === el || holds(o, el);
}

/** The focused element, looking through open shadow roots. */
export function deepActiveElement() {
  let active = document.activeElement;
  while (active?.shadowRoot?.activeElement) active = active.shadowRoot.activeElement;
  return active;
}

/** Where focus on `el` should come back to now that the overlay that took it
 *  closes: an item of a menu is gone (the menu closed when focus left it), so
 *  the menu's trigger stands in for it. A trigger shown only while its menu is
 *  open or its row has focus (a tree row's more button) can take no focus any
 *  more: the nearest shown, focusable element around it does. */
export function focusReturnOf(el) {
  let target = el;
  for (let n = el; n; n = parentOf(n)) {
    if (n.localName === 'tf-menu' && n.anchor) {
      target = n._anchorControl();
      break;
    }
  }
  const up = (n) => n.parentElement || (n.parentNode?.nodeType === 11 ? n.parentNode.host : null);
  for (let n = target; n; n = up(n)) {
    if (n.checkVisibility() && n.matches(FOCUSABLE)) return n;
  }
  return target;
}

// Layers come from the stack position, never from a counter, so reopening
// does not climb: each overlay sits on the lowest layer of its kind that is
// above the one under it, up to the ceiling, which only a kind with its own
// floor above it passes.
function relayer() {
  let next = 0;
  for (const o of stack) {
    const z = Math.max(o._layerFloor, Math.min(next, LAYER_CEILING));
    layers.set(o, z);
    o._applyLayer(z);
    next = z + 1;
  }
}

/** Puts `el` on top of every other overlay. An overlay paints inside the
 *  layer of one that holds it in its markup, so its holders rise with it, or
 *  a sibling of a holder would still cover it. */
export function raiseOverlay(el) {
  const group = stack.filter((o) => o !== el && holds(o, el));
  group.push(el);
  for (const o of group) {
    const i = stack.indexOf(o);
    if (i >= 0) stack.splice(i, 1);
  }
  stack.push(...group);
  relayer();
}

/** Takes `el` off the stack. */
export function dropOverlay(el) {
  const i = stack.indexOf(el);
  if (i < 0) return;
  stack.splice(i, 1);
  layers.delete(el);
  relayer();
}

/** Shown: in the page, rendered, and not inside a closed or closing (inert)
 *  overlay. One removed in this task keeps its place for a move, not its
 *  part in the page. */
function shownOverlay(el) {
  return el.isConnected && el.checkVisibility() && !el.closest('[inert]');
}

// Siblings paint by layer, an equal layer by page order: the browser's rule,
// so the ceiling, where layers meet, cannot split paint from keys.
function paintsBefore(a, b) {
  const byLayer = layers.get(a) - layers.get(b);
  if (byLayer) return byLayer;
  return a.compareDocumentPosition(b) & Node.DOCUMENT_POSITION_FOLLOWING ? -1 : 1;
}

// Shown overlays bottom to top as they paint. One nested in another's markup
// paints inside that one's layer, right after it and before its next sibling.
function paintOrder() {
  const shown = new Set(stack.filter(shownOverlay));
  const children = new Map([[null, []]]);
  for (const o of shown) children.set(o, []);
  for (const o of shown) {
    let holder = null;
    for (let n = parentOf(o); n && !holder; n = parentOf(n)) if (shown.has(n)) holder = n;
    children.get(holder).push(o);
  }
  const order = [];
  const visit = (list) => {
    list.sort(paintsBefore);
    for (const o of list) {
      order.push(o);
      visit(children.get(o));
    }
  };
  visit(children.get(null));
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
  return order.findLastIndex((o) => within(o, el)) >= blocker;
}

// An open popup menu holding focus takes Escape and Tab itself (tf-menu
// closes on them), and its listener may run after this module's.
function menuHoldsFocus() {
  for (let n = deepActiveElement(); n; n = parentOf(n)) {
    if (n.localName === 'tf-menu') return n.hasAttribute('open') && !n.classList.contains('tf-menu--inline');
  }
  return false;
}

// A key reaches only the top overlay. An isolated control can hand the
// key here at its event boundary instead of letting it reach document.
export function routeOverlayKey(e) {
  if ((e.key === 'Escape' || e.key === 'Tab') && !menuHoldsFocus()) topOverlay()?._overlayKey(e);
}
document.addEventListener('keydown', routeOverlayKey);

/** Overlays that took focus and have not closed, in the order they opened. */
export function openedOverlays() {
  return [...opened];
}

function lastOpened(list) {
  return list.reduce((a, b) => (!a || b._openedAt > a._openedAt ? b : a), null);
}

// Overlays that left in this task and have not come back.
function leftOverlays() {
  return [...leaving].filter((o) => o._closed());
}

// The return lists of `list`, the last opened first, each element once.
// Without the dedup a list built from lists that share entries would double
// with every replacement.
function chainOf(list, head = []) {
  const lists = [...list].sort((a, b) => b._openedAt - a._openedAt).map((o) => o._returnList);
  return [...new Set([...head, ...lists.flat()])];
}

// Where an overlay opening now returns focus, in order of preference: the
// element focused at the opening, then the return list of the overlay that
// element lies in. Captured at the opening, so removing controls or overlays
// later, in any order, only skips entries. With focus fallen to the body,
// the overlays closed in this task are being replaced and the one shown under
// it still knows its opener: their lists carry over, the last opened first.
function returnListFor(el, active) {
  if (active && active !== document.body && active.isConnected && !within(el, active)) {
    const holder = lastOpened([...opened, ...leaving].filter((o) => o !== el && within(o, active)));
    return chainOf(holder ? [holder] : [], [active]);
  }
  const under = opened.findLast((o) => o !== el && shownOverlay(o));
  return chainOf([...leftOverlays(), under].filter((o) => o && o !== el));
}

// Focus goes to the overlay on top, whichever opened last: one opened in the
// same task above this one, or one nested in it and opened before it.
function focusTop() {
  const top = topOverlay();
  if (top && opened.includes(top)) top._focusInto();
}

/** `el` opened and takes focus: it is raised, remembers where focus goes back
 *  (`opener` first when given, else the focused element), and focus moves to
 *  the overlay on top after the task that opened it (so content added with
 *  the opening is there to take it). */
export function openOverlay(el, opener = null) {
  const active = deepActiveElement();
  // Closed and opened again in one task: the close never settled, and focus
  // still inside (or fallen to the body) is no place to return to, so the
  // list stays. Focus moved elsewhere on purpose makes a new one.
  const reopened = leaving.has(el) && (!active || active === document.body || within(el, active));
  if (!reopened) el._returnList = returnListFor(el, opener ?? active);
  el._openedAt = ++openSeq;
  opened.push(el);
  raiseOverlay(el);
  queueMicrotask(focusTop);
}

function leave(el) {
  if (leaving.size === 0) queueMicrotask(settleLeaving);
  leaving.add(el);
}

/** `el` closed where it stands (it may still fade out): focus goes back. */
export function closeOverlay(el) {
  const i = opened.indexOf(el);
  if (i < 0) return;
  opened.splice(i, 1);
  leave(el);
}

/** `el` was taken out of the page: it keeps its entry until the task's end,
 *  so a move to another parent is not a close. */
export function detachOverlay(el) {
  if (opened.includes(el)) leave(el);
}

// Focus is restored once for the group that left in one task, from their
// lists, the last opened first (one opened while focus was on nothing has an
// empty list, and the one under it still knows its opener), and only where
// no overlay still shown covers it.
function settleLeaving() {
  // One moved to another parent, or opened again, is not leaving.
  const group = leftOverlays();
  leaving.clear();
  for (const o of group) {
    const i = opened.indexOf(o);
    if (i >= 0) opened.splice(i, 1);
    // A removed one kept its place for a move that did not happen.
    if (!o.isConnected) dropOverlay(o);
  }
  if (group.length === 0) return;
  const list = chainOf(group);
  const active = deepActiveElement();
  const inside = !!active && group.some((o) => within(o, active));
  // Focus that moved elsewhere on purpose while they left stays.
  if (active && active !== document.body && !inside) return;
  const target = list.map(focusReturnOf).find(reachable);
  if (target) {
    target.focus({ preventScroll: true });
    return;
  }
  // Nothing to return to, or it lies under an overlay still shown: focus must
  // not stay on a control of one that left.
  if (inside && typeof active.blur === 'function') active.blur();
  topBlocker()?._focusInto();
}
