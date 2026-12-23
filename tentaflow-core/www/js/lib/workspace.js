// =============================================================================
// File: lib/workspace.js
// Description: What the screens with a side panel, a working area and details
//   (`css/org-structure-screen.css`) are made of: icons, buttons that name their
//   action, and the sheet the details become on a phone.
// =============================================================================

import { escapeAttr, escapeHtml } from '/js/utils.js';
import '/js/components/tf-button.js';

/** The width under which the frame is a phone's: a bottom bar, the details as a sheet. */
export const isPhone = () => typeof window.matchMedia === 'function' && window.matchMedia('(max-width: 767px)').matches;

export const icon = (id) => `<svg class="icon" aria-hidden="true"><use href="#i-${id}"/></svg>`;

/**
 * A `tf-button` that names its action; `id` is what the action is about. `only: 'icon'` leaves the label to the
 * tooltip, `narrow` does so where the tools have little room.
 */
export function button(act, label, {
  id = '', icon: sprite = '', variant = 'secondary', size = 'sm', title = '', disabled = false, only = '', narrow = false, count = null, menu = false, cls = '',
} = {}) {
  const attr = (name, value) => (value ? ` ${name}="${escapeAttr(value)}"` : '');
  return `<tf-button variant="${variant}" size="${size}" data-act="${act}"${attr('class', cls)}${attr('data-id', id)}${attr('icon', sprite)}${menu ? ' aria-haspopup="menu"' : ''}`
    + `${only === 'icon' ? ` aria-label="${escapeAttr(label)}" title="${escapeAttr(title || label)}"` : attr('title', title)}${narrow ? ` data-narrow aria-label="${escapeAttr(count === null ? label : `${label} ${count}`)}"${title ? '' : ` title="${escapeAttr(label)}"`}` : ''}${disabled ? ' disabled' : ''}>`
    + `${only === 'icon' ? '' : count === null ? escapeHtml(label) : `<span class="os-word">${escapeHtml(label)}</span><em>${count}</em>`}</tf-button>`;
}

/** The sheet of a phone follows the finger: up to see more, down to put it away. `root` carries `data-tall`. */
export function followSheet(panel, root, close) {
  let from = null;
  panel.addEventListener('pointerdown', (e) => {
    if (!e.target.closest('[data-role="grip"]')) return;
    from = e.clientY;
    e.target.setPointerCapture(e.pointerId);
  });
  panel.addEventListener('pointerup', (e) => {
    if (from === null) return;
    const by = e.clientY - from;
    from = null;
    const tall = 'tall' in root.dataset;
    if (by < -30 || (Math.abs(by) < 6 && !tall)) root.dataset.tall = '';
    else if (tall) delete root.dataset.tall;
    else if (by > 30) close();
  });
}
