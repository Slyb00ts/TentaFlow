// =============================================================================
// Plik: modules/update-overlay.js
// Opis: Okno "Nowa wersja aplikacji" - systemowy tf-modal (nad oknami i dialogami). Pojawia
//       sie gdy handshake WS wykryje, ze front nie zgadza sie z backendem (zmiana
//       zasobow lub twardy mismatch protokolu po aktualizacji backendu/addonu).
//       "Odśwież" robi pelny hard-reload (kasuje service worker + cache), zeby
//       uzytkownik nie musial tego robic recznie. "Później" pomija (poza sesja).
//       Twardy mismatch ma mocniejszy wariant "Wymagana aktualizacja".
// Przyklad: init() wywolywane raz z app.js; potem sam reaguje na lifecycle event.
// =============================================================================

import { ApiBinary } from '/js/protocol/api-binary-shim.js';
import { I18n } from '/js/i18n.js';
import '/js/components/tf-modal.js';
import '/js/components/tf-button.js';

let mounted = false;
let el = null;
// Dismiss trzymany per hash serwera - pominiecie jednej wersji nie ukrywa okna
// dla kolejnej, nowszej wersji.
let dismissedHash = null;
let currentServerHash = null;

function escapeHtml(s) {
  return String(s ?? '').replace(/[&<>"']/g, (c) => (
    { '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;', "'": '&#39;' }[c]
  ));
}

function shortHash(h) {
  return String(h ?? '').slice(0, 8) || '-';
}

// A system tf-modal: above every window and dialog on the overlay stack, it
// takes focus and the keyboard while shown, and a menu open under it closes
// as focus leaves it (a menu in the top layer would otherwise stay above the
// prompt and still take a pick).
function build() {
  el = document.createElement('tf-modal');
  el.className = 'update-overlay';
  el.setAttribute('system', '');
  el.setAttribute('no-close', '');
  el.setAttribute('size', 'sm');
  el.innerHTML = `
    <span slot="title-icon" class="update-overlay-dot"></span>
    <div slot="body" class="update-overlay-body">
      <div class="update-overlay-icon">
        <svg viewBox="0 0 24 24" aria-hidden="true">
          <g class="arrow">
            <line x1="12" y1="3" x2="12" y2="15"></line>
            <polyline points="7 10 12 15 17 10"></polyline>
          </g>
          <path d="M4 17v2a2 2 0 0 0 2 2h12a2 2 0 0 0 2-2v-2"></path>
        </svg>
      </div>
      <div class="update-overlay-heading"></div>
      <div class="update-overlay-desc"></div>
      <div class="update-overlay-vercmp">
        <div class="spin">
          <svg viewBox="0 0 50 50" aria-hidden="true">
            <circle class="track" cx="25" cy="25" r="20"/>
            <circle class="fill" cx="25" cy="25" r="20"/>
          </svg>
        </div>
        <div class="info">
          <div class="l1"></div>
          <div class="l2">
            <span class="old"></span>
            <span class="arrow2">→</span>
            <span class="new"></span>
          </div>
        </div>
      </div>
    </div>
    <div slot="footer" class="update-overlay-foot">
      <tf-button size="sm" variant="ghost" data-action="dismiss">${escapeHtml(I18n.t('update.later'))}</tf-button>
      <tf-button size="sm" variant="primary" icon="refresh" data-action="reload" autofocus>${escapeHtml(I18n.t('update.reload'))}</tf-button>
    </div>
  `;
  document.body.appendChild(el);

  el.querySelector('[data-action="reload"]').addEventListener('click', () => hardReload());
  el.querySelector('[data-action="dismiss"]').addEventListener('click', () => {
    dismissedHash = currentServerHash;
    hide();
  });
  // Escape or the backdrop on an update that is not required: "Later".
  el.addEventListener('close', (e) => {
    if (e.target === el) dismissedHash = currentServerHash;
  });
}

function show(info) {
  if (!el) return;
  const required = !!info?.required;
  el.classList.toggle('required', required);
  el.toggleAttribute('no-dismiss', required);
  const title = required ? I18n.t('update.title_required') : I18n.t('update.title');
  el.setAttribute('title', title);
  el.querySelector('.update-overlay-heading').textContent = title;
  el.querySelector('.update-overlay-desc').textContent = required
    ? I18n.t('update.desc_required')
    : I18n.t('update.desc');
  el.querySelector('.update-overlay-vercmp .l1').textContent = required
    ? I18n.t('update.cmp_required')
    : I18n.t('update.cmp');
  el.querySelector('.update-overlay-vercmp .old').textContent = shortHash(info?.current);
  el.querySelector('.update-overlay-vercmp .new').textContent = shortHash(info?.server);
  el.setAttribute('open', '');
}

function hide() {
  el?.removeAttribute('open');
}

/** Pelny hard-reload: usun NASZ service worker + cache, potem przeladuj z sieci.
 *  Filtrujemy po scriptURL (/sw.js) i prefiksie 'tentaflow-', zeby nie ruszac
 *  ewentualnych innych SW/cache na tym samym originie. */
async function hardReload() {
  try {
    if ('serviceWorker' in navigator) {
      const regs = await navigator.serviceWorker.getRegistrations();
      await Promise.all(
        regs
          .filter((r) => {
            const url = r.active?.scriptURL || r.installing?.scriptURL || r.waiting?.scriptURL || '';
            return url.endsWith('/sw.js');
          })
          .map((r) => r.unregister()),
      );
    }
    if (window.caches) {
      const keys = await caches.keys();
      await Promise.all(
        keys.filter((k) => k.startsWith('tentaflow-')).map((k) => caches.delete(k)),
      );
    }
  } catch { /* ignore - reload i tak pobierze swiezy front */ }
  window.location.reload();
}

/** Wspolny handler - zrodlo sygnalu (handshake WS albo DOM event) nie ma znaczenia. */
function handleUpdate(info) {
  currentServerHash = info?.server ?? null;
  // Twardy mismatch pokazujemy zawsze; miekki pomijamy jesli user go odrzucil
  // dla tego samego hasha serwera.
  if (!info?.required && currentServerHash && currentServerHash === dismissedHash) {
    return;
  }
  show(info);
}

/** init() - podpina sie do ApiBinary lifecycle ('update-available') oraz do DOM
 *  eventu 'tf:update-available' (druga, niezalezna od WS sciezka sygnalu). */
export function init() {
  if (mounted) return;
  mounted = true;
  build();

  ApiBinary.onLifecycle((ev) => {
    if (ev.type === 'update-available') handleUpdate(ev.info);
  });
  window.addEventListener('tf:update-available', (ev) => handleUpdate(ev.detail));
}

/** Destroy - do testow / HMR. */
export function destroy() {
  if (!mounted) return;
  el?.remove();
  el = null;
  mounted = false;
}
