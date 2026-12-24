// =============================================================================
// Plik: lib/confirm-dialog.js
// Opis: Modal potwierdzenia na tf-window. Zastepuje window.confirm() ktorego
//       zachowanie w iOS WKWebView jest niestabilne. Zwraca Promise<boolean>.
//       Obsluguje warianty z peer summary card i lista konsekwencji (np. dla
//       "usun sparowanie") oraz prosty lead-only body dla zwyklych potwierdzen.
// Przyklad:
//   const ok = await confirmDialog({
//     title: 'Usunac parowanie?',
//     lead: 'Klucz zostanie usuniety.',
//     peer: { name: 'spark-001', id: 'b09b...' },
//     consequences: ['Sesja rozlaczona', 'Klucz usuniety'],
//     confirmLabel: 'Usun parowanie',
//     confirmIcon: 'trash',
//     variant: 'danger',
//   });
//   if (!ok) return;
// =============================================================================

import { I18n } from '/js/i18n.js';
import { escapeHtml, escapeAttr } from '/js/utils.js';
// The dialogs are tf-windows: their close, backdrop and focus come from it.
import '/js/components/tf-window.js';

const PEER_ICON_SVG = '<svg viewBox="0 0 24 24" stroke-linecap="round" stroke-linejoin="round"><rect x="4" y="4" width="16" height="16" rx="2" ry="2"/><rect x="9" y="9" width="6" height="6"/><line x1="9" y1="2" x2="9" y2="4"/><line x1="15" y1="2" x2="15" y2="4"/><line x1="9" y1="20" x2="9" y2="22"/><line x1="15" y1="20" x2="15" y2="22"/><line x1="20" y1="9" x2="22" y2="9"/><line x1="20" y1="14" x2="22" y2="14"/><line x1="2" y1="9" x2="4" y2="9"/><line x1="2" y1="14" x2="4" y2="14"/></svg>';

// Shows `win` as a modal window and settles once, with `cancelled` for every
// way it goes without a choice: Escape, the close button, the backdrop or
// anything else that takes the window out of the page (`closed`). A close is
// settled when it is accepted (`closing`), not after the animation, so input
// that reaches the window while it fades can no longer answer. `modal` makes
// tf-window trap Tab, block the command palette, return focus and own a
// backdrop that leaves with it. Returns `settle(result)` for the window's own
// choices.
export function showModalWindow(win, cancelled, resolve) {
  win.setAttribute('modal', '');
  let settled = false;
  const finish = (result) => {
    if (settled) return false;
    settled = true;
    resolve(result);
    return true;
  };
  const settle = (result) => {
    if (finish(result)) win.close(true);
  };
  win.addEventListener('closing', () => finish(cancelled));
  win.addEventListener('closed', () => finish(cancelled));
  document.body.append(win);
  // tf-window puts the backdrop of a modal window right before itself.
  win.previousElementSibling?.addEventListener('click', () => settle(cancelled));
  return settle;
}

const CHECK_BULLET_SVG = '<svg viewBox="0 0 24 24" stroke-linecap="round" stroke-linejoin="round"><polyline points="20 6 9 17 4 12"/></svg>';

/**
 * Pokazuje modal potwierdzenia i zwraca Promise<boolean>.
 * true = user potwierdzil, false = cancel/close/Esc.
 *
 * @param {Object}   opts
 * @param {string}   opts.title                - naglowek okna (obowiazkowy)
 * @param {string}   opts.lead                 - zdanie prowadzace w body
 * @param {Object}  [opts.peer]                - karta peera {name, id, icon?}
 * @param {string[]}[opts.consequences]        - lista konsekwencji (buletki)
 * @param {string}   opts.confirmLabel         - label przycisku potwierdzenia
 * @param {string}  [opts.cancelLabel]         - label przycisku cancel (domyslnie "Anuluj")
 * @param {string}  [opts.confirmIcon]         - 'trash' | 'check' lub undefined
 * @param {string}  [opts.variant='danger']    - 'danger' | 'primary'
 */
export function confirmDialog({
  title,
  lead,
  peer,
  consequences,
  confirmLabel,
  cancelLabel,
  confirmIcon,
  variant = 'danger',
} = {}) {
  return new Promise((resolve) => {
    const cancel = cancelLabel || I18n.t('common.cancel');

    const peerHtml = peer ? `
      <div class="confirm-dlg__peer">
        <div class="confirm-dlg__peer-ico">${PEER_ICON_SVG}</div>
        <div class="confirm-dlg__peer-meta">
          <div class="confirm-dlg__peer-name">${escapeHtml(peer.name || '')}</div>
          ${peer.id ? `<div class="confirm-dlg__peer-id">${escapeHtml(peer.id)}</div>` : ''}
        </div>
      </div>` : '';

    const consequencesHtml = Array.isArray(consequences) && consequences.length ? `
      <div class="confirm-dlg__consequences confirm-dlg__consequences--${variant}">
        ${consequences.map((c) => `
          <div class="confirm-dlg__item">
            ${CHECK_BULLET_SVG}
            <span>${escapeHtml(c)}</span>
          </div>`).join('')}
      </div>` : '';

    const win = document.createElement('tf-window');
    win.setAttribute('title', title || '');
    // Ikona w headerze tf-window - sprite id z #i-*. Dla danger uzywamy alert,
    // dla primary info. Unikamy drugiej ikony w body (wczesniej byla
    // dublowana - tf-window renderowal czerwona kropke obok tytulu, a my
    // wrzucalismy trojkat ostrzegawczy w srodek).
    win.setAttribute('icon', variant === 'primary' ? 'info' : 'alert');
    win.setAttribute('buttons', 'close');
    win.setAttribute('width', '460');
    win.setAttribute('initial-x', 'center');
    win.setAttribute('initial-y', 'center');
    win.classList.add('tf-window--confirm', `tf-window--confirm-${variant}`);

    const body = document.createElement('div');
    body.slot = 'body';
    body.className = 'confirm-dlg__body';
    body.innerHTML = `
      ${lead ? `<p class="confirm-dlg__lead">${escapeHtml(lead)}</p>` : ''}
      ${peerHtml}
      ${consequencesHtml}
    `;
    win.appendChild(body);

    const btnVariant = variant === 'primary' ? 'primary' : 'danger-solid';
    const foot = document.createElement('div');
    foot.slot = 'footer';
    foot.className = 'confirm-dlg__foot';
    foot.innerHTML = `
      <tf-button variant="ghost" data-action="cancel">${escapeHtml(cancel)}</tf-button>
      <tf-button variant="${btnVariant}"${confirmIcon ? ` icon="${escapeAttr(confirmIcon)}"` : ''} data-action="confirm">${escapeHtml(confirmLabel || I18n.t('common.ok'))}</tf-button>
    `;
    win.appendChild(foot);

    const settle = showModalWindow(win, false, resolve);
    win.addEventListener('action', (e) => {
      const a = e.detail?.action;
      if (a === 'cancel') settle(false);
      else if (a === 'confirm') settle(true);
    });
  });
}

/**
 * Asks for one line of text in the same window; resolves with the trimmed
 * text (a password as it was typed), or null on cancel, close, Escape or the
 * backdrop. Enter confirms;
 * the confirm button stays disabled while the field is empty.
 *
 * @param {Object}  opts
 * @param {string}  opts.title
 * @param {string}  opts.label         - label of the field
 * @param {string} [opts.type]         - 'text' | 'password' | 'number'
 * @param {string} [opts.initial]      - text the field starts with
 * @param {string} [opts.placeholder]
 * @param {string} [opts.hint]         - sentence under the field
 * @param {number} [opts.maxLength]
 * @param {string} [opts.icon]         - sprite id of the header icon
 * @param {string}  opts.confirmLabel
 * @param {string} [opts.cancelLabel]
 */
export function promptDialog({
  title, label, type = 'text', initial = '', placeholder, hint, maxLength, icon, confirmLabel, cancelLabel,
} = {}) {
  return new Promise((resolve) => {
    const win = document.createElement('tf-window');
    win.setAttribute('title', title || '');
    win.setAttribute('icon', icon || 'edit');
    win.setAttribute('buttons', 'close');
    win.setAttribute('width', '460');
    win.setAttribute('initial-x', 'center');
    win.setAttribute('initial-y', 'center');
    win.classList.add('tf-window--confirm', 'tf-window--confirm-primary');

    const body = document.createElement('div');
    body.slot = 'body';
    body.className = 'confirm-dlg__body';
    const input = document.createElement('tf-input');
    input.setAttribute('label', label || '');
    input.setAttribute('type', type);
    if (initial) input.setAttribute('value', initial);
    if (placeholder) input.setAttribute('placeholder', placeholder);
    if (hint) input.setAttribute('hint', hint);
    if (maxLength) input.setAttribute('maxlength', String(maxLength));
    input.setAttribute('autocomplete', type === 'password' ? 'new-password' : 'off');
    input.setAttribute('spellcheck', 'false');
    input.setAttribute('autofocus', '');
    body.append(input);
    win.appendChild(body);

    const foot = document.createElement('div');
    foot.slot = 'footer';
    foot.className = 'confirm-dlg__foot';
    const cancel = document.createElement('tf-button');
    cancel.setAttribute('variant', 'ghost');
    cancel.dataset.action = 'cancel';
    cancel.textContent = cancelLabel || I18n.t('common.cancel');
    const ok = document.createElement('tf-button');
    ok.setAttribute('variant', 'primary');
    ok.dataset.action = 'confirm';
    ok.toggleAttribute('disabled', !initial);
    ok.textContent = confirmLabel || I18n.t('common.ok');
    foot.append(cancel, ok);
    win.appendChild(foot);

    const settle = showModalWindow(win, null, resolve);
    const value = () => (type === 'password' ? input.value : input.value.trim());
    const submit = () => {
      if (value()) settle(value());
    };
    input.addEventListener('input', () => ok.toggleAttribute('disabled', !value()));
    input.addEventListener('keydown', (e) => {
      if (e.key === 'Enter' && !e.isComposing) {
        e.preventDefault();
        submit();
      }
    });
    win.addEventListener('action', (e) => {
      const a = e.detail?.action;
      if (a === 'cancel') settle(null);
      else if (a === 'confirm') submit();
    });
  });
}

export default confirmDialog;
