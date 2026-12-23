// ===== File: lib/actions/menu.js - the "⋯" menu of every changeable item =====

import '/js/components/tf-menu.js';
import { deepActiveElement } from '/js/components/overlay-stack.js';
import { focusTarget } from './fields.js';

let current = null;

/**
 * Opens a menu under `anchor`. `items` = [{ label, icon, danger, disabled,
 * reason, hint, checked, shortcut, submenu, swatch, lead, run } | { separator: true } | { header }]; a disabled item must say why in
 * `reason` - it is shown under the label and as its tooltip, so nobody is left
 * guessing. `hint` is a second line, `checked` (true or false) a check mark. `subject` names
 * what the menu acts on (its heading), `header` a caption over the items after it. `submenu` says that the
 * item opens another menu, `swatch` is a color shown in place of an icon, `lead` an element there, `cls`
 * the screen whose sheet dresses the menu. An item with `items` leads to a menu of its own in the same
 * place, under the caption `title` (its label without one).
 *
 * Focus goes back to `anchor` before an item runs, so a window the item opens
 * remembers the anchor and returns to it. Returns the tf-menu element; opening
 * a menu on an anchor that already has one closes it instead.
 */
export function openActionMenu(anchor, items, subject, { cls = '' } = {}) {
  if (current) {
    const same = current.anchor === anchor;
    current.close();
    if (same) return null;
  }
  const menu = document.createElement('tf-menu');
  menu.className = cls;
  if (subject) menu.setAttribute('heading', subject);
  const runners = new Map();
  items.forEach((item, index) => {
    if (item.separator) {
      menu.appendChild(document.createElement('tf-menu-divider'));
      return;
    }
    if (item.header) {
      const caption = document.createElement('div');
      caption.className = 'tf-menu-label';
      caption.textContent = item.header;
      menu.appendChild(caption);
      return;
    }
    const el = document.createElement('tf-menu-item');
    el.setAttribute('label', item.label);
    el.setAttribute('action', String(index));
    if (item.icon) el.setAttribute('icon', item.icon);
    if (item.hint) el.setAttribute('hint', item.hint);
    if (item.shortcut) el.setAttribute('shortcut', item.shortcut);
    if (typeof item.checked === 'boolean') el.setAttribute('checked', String(item.checked));
    if (item.submenu || item.items) el.setAttribute('submenu', '');
    if (item.swatch) el.setAttribute('swatch', item.swatch);
    if (item.lead) el.lead = item.lead;
    if (item.danger) el.setAttribute('danger', '');
    if (item.disabled) {
      el.setAttribute('disabled', '');
      if (item.reason) el.setAttribute('hint', item.reason);
    }
    // The menu that is closing would take the next one with it.
    runners.set(String(index), item.items
      ? () => setTimeout(() => openActionMenu(anchor, [{ header: item.title ?? item.label }, ...item.items], '', { cls }), 0)
      : item.run);
    menu.appendChild(el);
  });
  // In the document BEFORE it opens: the panel is placed from its measured size, and its items only take
  // their real size once connected - opened first, it was placed by the width of empty items and stuck out
  // of the window at the right edge.
  document.body.appendChild(menu);
  menu.anchor = anchor;
  menu.setAttribute('open', '');
  current = menu;

  menu.addEventListener('close', () => {
    if (current === menu) current = null;
    // Focus that the menu lost to another overlay (the command palette) stays
    // there; only focus left on nothing goes back to the trigger.
    const active = deepActiveElement();
    const kept = active && active !== document.body;
    menu.remove();
    if (anchor.isConnected && !kept) focusTarget(anchor).focus?.();
  });
  // The menu emits `action` before it closes, with focus still on the item
  // about to go: a window the item opens would remember that item.
  menu.addEventListener('action', (e) => {
    if (anchor.isConnected) focusTarget(anchor).focus?.();
    runners.get(e.detail.action)?.();
  });
  menu.querySelector('tf-menu-item:not([disabled]) > .tf-menu-item')?.focus();
  return menu;
}
