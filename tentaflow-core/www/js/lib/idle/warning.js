// ============ File: lib/idle/warning.js - The window that asks whether anybody is still here. ============

import { escapeHtml } from '/js/utils.js';
import { I18n } from '/js/i18n.js';
import { showModalWindow } from '/js/lib/confirm-dialog.js';
import '/js/components/tf-button.js';

const t = (key, vars) => I18n.t(`idle.${key}`, vars);

/** See `startIdleWatch`. Closing the window any way but by "Log out now" means staying. */
export function showIdleWarning({ idleMs, stay, end }) {
  const win = document.createElement('tf-window');
  for (const [name, value] of Object.entries({ title: t('title'), icon: 'clock', buttons: 'close', width: '440', 'initial-x': 'center', 'initial-y': 'center' })) win.setAttribute(name, value);
  win.innerHTML = `
    <div slot="body" class="idle-warning">
      <p>${escapeHtml(t('nobody', { count: Math.max(1, Math.round(idleMs / 60_000)) }))} <span role="timer"></span></p>
      <p class="idle-lost">${escapeHtml(t('unsaved'))}</p>
    </div>
    <div slot="footer">
      <tf-button variant="ghost" data-action="end">${escapeHtml(t('end'))}</tf-button>
      <tf-button variant="primary" data-action="stay">${escapeHtml(t('stay'))}</tf-button>
    </div>`;
  let closed = false;
  const settle = showModalWindow(win, 'stay', (answer) => {
    if (closed) return;
    closed = true;
    (answer === 'end' ? end : stay)();
  });
  win.addEventListener('action', (e) => {
    if (['end', 'stay'].includes(e.detail?.action)) settle(e.detail.action);
  });
  return {
    left(ms) { win.querySelector('[role="timer"]').textContent = t('left', { count: Math.max(1, Math.ceil(ms / 1000)) }); },
    close() {
      if (closed) return;
      closed = true;
      settle('stay');
    },
  };
}
