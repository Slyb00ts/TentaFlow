// =============================================================================
// Plik: tf-window.js
// Opis: Komponent <tf-window> - pelne okno z draggable/resizable, przyciskami
//       close/min/max/collapse, slotami body/footer/actions, wariantem
//       transparent (glass). Metoda statyczna TfWindow.open(opts) tworzy
//       okno programowo i zwraca Promise rozwiazujacy sie po finalnym
//       zamknieciu okna.
//
//       Eventy:
//         'action'        - cancelable; detail.action zawiera nazwe akcji.
//                           preventDefault() anuluje domyslne zamkniecie.
//         'close-request' - cancelable; emitowany PRZED zamknieciem.
//                           preventDefault() zatrzymuje close flow.
//
//       Metody: win.close(force=false) - wymusza zamkniecie, z force=true
//       pomija event close-request.
//
//       Event `closed` - fired once the window has left the document, however
//       it went (close(), Escape, a router clearing the screen, remove()), so
//       the code that opened it can release what it held.
//
//       Event `closing` - fired once the close is accepted, before the closing
//       animation. From then on the window is inert: no click, key or field
//       inside it acts any more, so an answer read from it must be settled here.
//
//       `cls` of TfWindow.open/choose/confirm - class of the window, naming the
//       screen whose sheet dresses it (`os-window`).
//
//       The `modal` attribute puts a dimmed, blurred backdrop behind the
//       window for as long as it is in the document: the page underneath is
//       shown but out of reach, and the backdrop leaves with the window
//       however it closes. Tab and Shift+Tab stay inside a modal window;
//       it takes focus when it opens and gives it back once its close is
//       accepted, through the overlay stack (overlay-stack.js).
//
//       Property `opener` - the element a modal window gives focus back to,
//       set before it is added to the page when it is not the focused one
//       (a button a click did not focus, as Safari leaves it).
//
//       The `sheet` attribute - on a phone (<= 640px) the window docks to the
//       bottom edge as a bottom sheet instead of floating in the middle. Pure
//       CSS (controls.css, `:host([sheet])`), so there is no JS logic here.
//
//       The `flush` attribute - the body has no padding and does not scroll: its
//       content fills it edge to edge and scrolls on its own (tf-wizard).
//
// Przyklad: async confirm save
//   win.addEventListener('action', async (e) => {
//     if (e.detail.action !== 'save') return;
//     e.preventDefault(); // zatrzymaj auto-close
//     try {
//       await api.save(...);
//       win.close(true); // zamknij po sukcesie
//     } catch (err) {
//       showError(err); // zostaw okno otwarte
//     }
//   });
// =============================================================================

import { adoptControlsInto, adoptScopedSheetsInto, injectSpriteIntoShadow } from './shared-styles.js';
import { Sfx } from '/js/lib/sfx.js';
import { I18n } from '/js/i18n.js';
import { escapeHtml } from '/js/utils.js';
import { raiseOverlay, dropOverlay, openOverlay, closeOverlay, detachOverlay, openedOverlays } from './overlay-stack.js';

// The lowest layer of a window on the overlay stack.
const WINDOW_LAYER = 1001;

class TfWindow extends HTMLElement {
  static get observedAttributes() {
    return [
      'title', 'subtitle', 'icon', 'buttons', 'draggable', 'resizable', 'transparent', 'flush',
      'min-width', 'min-height', 'initial-x', 'initial-y', 'width', 'height',
    ];
  }

  constructor() {
    super();
    this._shadow = this.attachShadow({ mode: 'open' });
    this._win = null;
    this._header = null;
    this._titleEl = null;
    this._iconEl = null;
    this._controlsEl = null;
    this._actionsEl = null;
    this._bodyEl = null;
    this._footerEl = null;
    this._resizeHandle = null;
    this._backdrop = null;
    this.opener = null;

    this._drag = null;
    this._resize = null;
    this._userMoved = false;
    this._userSized = false;
    this._centerMode = { x: true, y: true };
    this._resizeObserver = null;

    this._onControlClick = this._onControlClick.bind(this);
    this._onHeaderPointerDown = this._onHeaderPointerDown.bind(this);
    this._onPointerMove = this._onPointerMove.bind(this);
    this._onPointerUp = this._onPointerUp.bind(this);
    this._onResizePointerDown = this._onResizePointerDown.bind(this);
    this._onMinimizedClick = this._onMinimizedClick.bind(this);
    this._onFooterClick = this._onFooterClick.bind(this);
    this._onActionsClick = this._onActionsClick.bind(this);
    this._onPointerDownFront = this._onPointerDownFront.bind(this);
    this._onViewportResize = this._onViewportResize.bind(this);
    this._onWinResize = this._onWinResize.bind(this);
    this._onOpenAnimEnd = this._onOpenAnimEnd.bind(this);
  }

  connectedCallback() {
    if (this.hasAttribute('modal') && !this._backdrop) {
      this._backdrop = document.createElement('div');
      this._backdrop.className = 'tf-window-backdrop';
      this.before(this._backdrop);
    }
    if (!this._win) this._build();
    this._applyAttrs();
    this._positionInitial();
    // A modal window takes focus and gives it back through the overlay stack,
    // like a dialog; one moved to another parent keeps its entry.
    if (this.hasAttribute('modal') && !openedOverlays().includes(this)) openOverlay(this, this.opener);
    else raiseOverlay(this);
    // animacja otwarcia
    this._win.classList.add('tf-window-opening');
    this._win.addEventListener('animationend', this._onOpenAnimEnd);
    Sfx.play('window-open');

    // Observe inner-size changes (content fills in, body loads async, etc.)
    // and recenter while the user has not taken manual control.
    if (typeof ResizeObserver !== 'undefined') {
      this._resizeObserver = new ResizeObserver(this._onWinResize);
      this._resizeObserver.observe(this._win);
    }
    window.addEventListener('resize', this._onViewportResize);
    window.addEventListener('orientationchange', this._onViewportResize);
  }

  disconnectedCallback() {
    // A window moved to another parent is disconnected and connected again at
    // once; only one that stays out of the document has closed.
    queueMicrotask(() => { if (!this.isConnected) this.dispatchEvent(new CustomEvent('closed')); });
    dropOverlay(this);
    detachOverlay(this);
    if (this._backdrop) {
      this._backdrop.remove();
      this._backdrop = null;
    }
    window.removeEventListener('pointermove', this._onPointerMove);
    window.removeEventListener('pointerup', this._onPointerUp);
    window.removeEventListener('resize', this._onViewportResize);
    window.removeEventListener('orientationchange', this._onViewportResize);
    if (this._resizeObserver) {
      this._resizeObserver.disconnect();
      this._resizeObserver = null;
    }
  }

  attributeChangedCallback(name) {
    // Skip the synthetic 'title' removal we trigger inside _applyAttrs.
    if (name === 'title' && this._suppressTitleObserve) return;
    if (this._win) this._applyAttrs();
  }

  _build() {
    // One after the other: the sheet of the screen has to win over the base.
    adoptControlsInto(this._shadow)
      .catch((err) => console.warn('[tf-window] control styles unavailable:', err))
      .then(() => adoptScopedSheetsInto(this._shadow, this));
    injectSpriteIntoShadow(this._shadow);

    const win = document.createElement('div');
    win.className = 'tf-window';

    // header
    const header = document.createElement('div');
    header.className = 'tf-window-header';
    header.addEventListener('pointerdown', this._onHeaderPointerDown);

    const controls = document.createElement('div');
    controls.className = 'tf-window-controls';
    controls.addEventListener('click', this._onControlClick);

    const titleEl = document.createElement('div');
    titleEl.className = 'tf-window-title';
    const iconSvg = document.createElementNS('http://www.w3.org/2000/svg', 'svg');
    iconSvg.classList.add('tf-window-icon');
    const useEl = document.createElementNS('http://www.w3.org/2000/svg', 'use');
    iconSvg.appendChild(useEl);
    // Tytuł umieszczamy w wewnętrznym wrapperze, żeby móc dołożyć drugą
    // linię (subtitle) bez naruszania flex layoutu nagłówka.
    const titleStack = document.createElement('div');
    titleStack.className = 'tf-window-title-stack';
    const titleText = document.createElement('span');
    titleText.className = 'tf-window-title-text';
    const subtitleText = document.createElement('span');
    subtitleText.className = 'tf-window-subtitle-text';
    subtitleText.style.display = 'none';
    titleStack.appendChild(titleText);
    titleStack.appendChild(subtitleText);
    titleEl.appendChild(iconSvg);
    titleEl.appendChild(titleStack);

    const actionsEl = document.createElement('div');
    actionsEl.className = 'tf-window-actions';
    const actionsSlot = document.createElement('slot');
    actionsSlot.name = 'actions';
    actionsEl.appendChild(actionsSlot);
    actionsEl.addEventListener('click', this._onActionsClick);

    // Chrome closes on the RIGHT, after the title and the actions slot:
    // DESIGN.md §9.5 ("explicit close button top-right") and every mockup drawn
    // since the first one. On the left, the lone red dot that 36 of ~40 call
    // sites render read as a status marker rather than as a control.
    header.appendChild(titleEl);
    header.appendChild(actionsEl);
    header.appendChild(controls);

    // body
    const bodyEl = document.createElement('div');
    bodyEl.className = 'tf-window-body';
    const bodySlot = document.createElement('slot');
    bodySlot.name = 'body';
    bodyEl.appendChild(bodySlot);
    // fallback: default slot tez trafia do body
    const defaultSlot = document.createElement('slot');
    bodyEl.appendChild(defaultSlot);

    // footer
    const footerEl = document.createElement('div');
    footerEl.className = 'tf-window-footer';
    const footerSlot = document.createElement('slot');
    footerSlot.name = 'footer';
    footerEl.appendChild(footerSlot);
    footerEl.addEventListener('click', this._onFooterClick);

    // resize handle
    const resizeHandle = document.createElement('div');
    resizeHandle.className = 'tf-window-resize-handle';
    resizeHandle.addEventListener('pointerdown', this._onResizePointerDown);

    win.appendChild(header);
    win.appendChild(bodyEl);
    win.appendChild(footerEl);
    win.appendChild(resizeHandle);

    win.addEventListener('click', this._onMinimizedClick);
    win.addEventListener('pointerdown', this._onPointerDownFront);

    this._shadow.appendChild(win);

    this._win = win;
    this._header = header;
    this._titleEl = titleText;
    this._subtitleEl = subtitleText;
    this._iconEl = useEl;
    this._iconSvg = iconSvg;
    this._controlsEl = controls;
    this._actionsEl = actionsEl;
    this._bodyEl = bodyEl;
    this._footerEl = footerEl;
    this._resizeHandle = resizeHandle;

    // An empty slot never reports a change, so the footer starts hidden and shows with its first content.
    footerEl.style.display = 'none';
    footerSlot.addEventListener('slotchange', () => {
      const assigned = footerSlot.assignedElements();
      footerEl.style.display = assigned.length ? '' : 'none';
    });
  }

  _applyAttrs() {
    // Suppress browser native tooltip on host element: the value lives in the
    // header span, so the host's `title` attribute would only render as a stray
    // hover bubble over the body. We strip it after consuming the value, so
    // its absence means "as it was".
    if (this.hasAttribute('title')) {
      this._titleEl.textContent = this.getAttribute('title');
      this._suppressTitleObserve = true;
      this.removeAttribute('title');
      this._suppressTitleObserve = false;
    }

    const subtitle = this.getAttribute('subtitle') || '';
    if (this._subtitleEl) {
      this._subtitleEl.textContent = subtitle;
      this._subtitleEl.style.display = subtitle ? '' : 'none';
    }

    const icon = this.getAttribute('icon');
    if (icon) {
      this._iconSvg.style.display = '';
      this._iconEl.setAttribute('href', `#i-${icon}`);
    } else {
      this._iconSvg.style.display = 'none';
    }

    // Close LAST, because the group now sits at the right edge: the control a
    // reader reaches for blind is the one in the corner.
    const buttons = (this.getAttribute('buttons') || 'minimize,maximize,close')
      .split(',')
      .map((s) => s.trim())
      .filter(Boolean);
    this._renderControls(buttons);

    if (this.hasAttribute('draggable')) this._win.setAttribute('data-draggable', '');
    else this._win.removeAttribute('data-draggable');

    if (this.hasAttribute('resizable')) this._win.setAttribute('data-resizable', '');
    else this._win.removeAttribute('data-resizable');

    this._win.toggleAttribute('data-flush', this.hasAttribute('flush'));
    if (this.hasAttribute('transparent')) {
      this._win.setAttribute('data-transparent', 'true');
    } else {
      this._win.removeAttribute('data-transparent');
    }

    const minW = this.getAttribute('min-width');
    const minH = this.getAttribute('min-height');
    if (minW) this._win.style.minWidth = `${parseInt(minW, 10)}px`;
    if (minH) this._win.style.minHeight = `${parseInt(minH, 10)}px`;

    const w = this.getAttribute('width');
    const h = this.getAttribute('height');
    if (w) {
      // Clamp do viewport - mniejsze z requested i (window.innerWidth - 24).
      // CSS max-width tez to chroni, ale ustawiamy explicit zeby JS layout
      // (drag, resize) operowal na realnej wartosci.
      const reqW = parseInt(w, 10);
      const maxW = Math.max(320, window.innerWidth - 24);
      this._win.style.width = `${Math.min(reqW, maxW)}px`;
    }
    if (h) {
      const reqH = parseInt(h, 10);
      const maxH = Math.max(200, window.innerHeight - 24);
      this._win.style.height = `${Math.min(reqH, maxH)}px`;
    }
  }

  _renderControls(actions) {
    const symbolMap = {
      close: 'x',
      minimize: 'min',
      maximize: 'max',
      collapse: 'collapse',
    };
    const labelMap = {
      close: I18n.t('common.close'),
      minimize: I18n.t('common.window_minimize'),
      maximize: I18n.t('common.window_maximize'),
      collapse: I18n.t('common.window_collapse'),
    };
    const html = actions.map((a) => {
      const sym = symbolMap[a];
      if (!sym) return '';
      return `<button class="tf-window-control" type="button" data-action="${a}" title="${labelMap[a]}" aria-label="${labelMap[a]}"><svg><use href="#i-${sym}"/></svg></button>`;
    }).join('');
    this._controlsEl.innerHTML = html;
  }

  _positionInitial() {
    if (this._positioned) return;
    this._positioned = true;

    const ix = this.getAttribute('initial-x');
    const iy = this.getAttribute('initial-y');

    this._centerMode = {
      x: ix == null || ix === 'center',
      y: iy == null || iy === 'center',
    };

    // Immediate placement using best-known dimensions. For axes with an
    // explicit numeric position, honour it; for centered axes compute
    // against the current layout (may still be stale if content loads
    // async - ResizeObserver will correct it on next layout).
    if (!this._centerMode.x) {
      const left = parseInt(ix, 10);
      this._win.style.left = `${Number.isFinite(left) ? left : 12}px`;
    }
    if (!this._centerMode.y) {
      const top = parseInt(iy, 10);
      this._win.style.top = `${Number.isFinite(top) ? top : 12}px`;
    }

    // Wait for layout so offsetWidth/Height reflect final size, then center.
    requestAnimationFrame(() => this._recenterIfNeeded());
  }

  // Recenter the window on centered axes unless the user has moved it.
  // Uses current rendered size so it works even when content loads async.
  _recenterIfNeeded() {
    if (!this._win || !this.isConnected) return;
    if (this._userMoved) return;
    if (this._win.classList.contains('maximized') || this._win.classList.contains('minimized')) return;

    // Use offset metrics - they ignore CSS transforms, so the open-animation
    // scale/translate does not distort centering math.
    const w = this._win.offsetWidth;
    const h = this._win.offsetHeight;
    if (!w || !h) return;

    const pad = 8;
    if (this._centerMode.x) {
      const left = Math.max(pad, Math.floor((window.innerWidth - w) / 2));
      this._win.style.left = `${left}px`;
    }
    if (this._centerMode.y) {
      const top = Math.max(pad, Math.floor((window.innerHeight - h) / 2));
      this._win.style.top = `${top}px`;
    }
  }

  // Animations of descendants bubble up here too; only the window's own entry
  // animation ends the opening state.
  _onOpenAnimEnd(e) {
    if (e.target !== this._win) return;
    this._win.classList.remove('tf-window-opening');
    this._win.removeEventListener('animationend', this._onOpenAnimEnd);
  }

  _onWinResize() {
    // Inner window size changed (content flowed in, resized layout).
    this._recenterIfNeeded();
  }

  // Escape and Tab while this window is on top (overlay-stack.js). Escape
  // closes it through the cancelable close-request, so consumers can
  // intercept and prompt e.g. for unsaved changes.
  _overlayKey(e) {
    if (e.key === 'Tab' && !this.hasAttribute('modal')) return;
    // An Escape a menu or field inside already took is not for the window.
    if (e.key === 'Escape' && e.defaultPrevented) return;
    if (this._closing || !this._win) return;
    if (this._win.classList.contains('minimized')) return;
    if (e.key === 'Tab') { this._trapTab(e); return; }
    e.preventDefault();
    this.close();
  }

  // Its place on the overlay stack (overlay-stack.js). A modal window's
  // backdrop shares its layer and comes first in the page, so it paints right
  // under the window and over every window and dialog under it.
  get _layerFloor() { return WINDOW_LAYER; }
  _applyLayer(z) {
    if (this._backdrop) this._backdrop.style.zIndex = String(z);
    this._win.style.zIndex = String(z);
  }
  _blocksPage() { return this.hasAttribute('modal'); }
  _closed() { return !this.isConnected || !!this._closing; }

  // Focus into the body, unless it is already inside.
  _focusInto() {
    if (!this.contains(document.activeElement)) this.focusFirst();
  }

  // Focusable controls of a modal window in Tab order: its header controls,
  // then the slotted body and footer. The page behind is out of reach.
  _focusables() {
    const sel = 'button:not([disabled]), input:not([disabled]), select:not([disabled]), textarea:not([disabled]), a[href], [tabindex]:not([tabindex="-1"])';
    const visible = (el) => el.getClientRects().length > 0 && !el.closest('[hidden]');
    return [...this._shadow.querySelectorAll('.tf-window-control'), ...this.querySelectorAll(sel)].filter(visible);
  }

  /** Focuses the first control of the body (a window whose content was redrawn keeps the keyboard in it). */
  focusFirst() {
    const first = this._focusables().find((el) => !el.classList.contains('tf-window-control'));
    first?.focus();
  }

  _trapTab(e) {
    const items = this._focusables();
    if (!items.length) { e.preventDefault(); return; }
    const active = document.activeElement === this ? this._shadow.activeElement : document.activeElement;
    const inside = active && (this.contains(active) || this._shadow.contains(active));
    const i = items.indexOf(active);
    let next = null;
    if (!inside) next = e.shiftKey ? items[items.length - 1] : items[0];
    else if (e.shiftKey && i <= 0) next = items[items.length - 1];
    else if (!e.shiftKey && i === items.length - 1) next = items[0];
    if (next) { e.preventDefault(); next.focus(); }
  }

  _onViewportResize() {
    // Re-clamp height/width gdy viewport sie zmniejszyl (np. mobile rotate,
    // window resize) - bez tego content moze wystawac poza ekran. CSS
    // max-height to lapie ale explicit JS height nadpisuje, wiec aktualizujemy.
    if (this._win && !this._win.classList.contains('maximized')) {
      const curH = parseInt(this._win.style.height || '0', 10);
      const curW = parseInt(this._win.style.width || '0', 10);
      const maxH = Math.max(200, window.innerHeight - 24);
      const maxW = Math.max(320, window.innerWidth - 24);
      // The asked-for size comes back when the viewport grows again (a phone turned, a window widened),
      // unless the user has sized the window by hand.
      const reqH = this._userSized ? 0 : parseInt(this.getAttribute('height') || '0', 10);
      const reqW = this._userSized ? 0 : parseInt(this.getAttribute('width') || '0', 10);
      if (reqH) this._win.style.height = `${Math.min(reqH, maxH)}px`;
      else if (curH > maxH) this._win.style.height = `${maxH}px`;
      if (reqW) this._win.style.width = `${Math.min(reqW, maxW)}px`;
      else if (curW > maxW) this._win.style.width = `${maxW}px`;
    }
    this._recenterIfNeeded();
  }

  // ========== controls ==========

  _onControlClick(e) {
    const btn = e.target.closest('.tf-window-control');
    if (!btn) return;
    e.stopPropagation();
    const action = btn.dataset.action;

    // minimize/maximize/collapse to tylko zmiana stanu - nigdy nie zamykaja
    if (action === 'minimize' || action === 'maximize' || action === 'collapse') {
      this._emitAction(action, 'controls');
      const clsMap = { minimize: 'minimized', maximize: 'maximized', collapse: 'collapsed' };
      this._toggleClass(clsMap[action]);
      return;
    }

    if (action === 'close') {
      const evt = this._emitAction('close', 'controls');
      if (evt.defaultPrevented) return;
      this.close();
    }
  }

  // =============================================================================
  // Emituje cancelable event 'action' i zwraca go, aby wolajacy mogl sprawdzic
  // defaultPrevented.
  // =============================================================================
  _emitAction(action, source) {
    const evt = new CustomEvent('action', {
      bubbles: true,
      cancelable: true,
      detail: { action, source },
    });
    this.dispatchEvent(evt);
    return evt;
  }

  _onMinimizedClick(e) {
    if (!this._win.classList.contains('minimized')) return;
    if (e.composedPath().some((el) => el.classList && el.classList.contains('tf-window-control'))) return;
    this._win.classList.remove('minimized');
    raiseOverlay(this);
  }

  _onPointerDownFront() {
    raiseOverlay(this);
  }

  _toggleClass(cls) {
    this._win.classList.toggle(cls);
    if (cls === 'maximized') {
      this._win.classList.remove('collapsed', 'minimized');
    }
    if (cls === 'minimized') {
      this._win.classList.remove('collapsed');
    }
  }

  // The body is the scroller, so a window whose slotted content changes in place
  // (wizard steps, tab panels) needs a way to start the new content at its top.
  scrollBodyTop() {
    if (this._bodyEl) this._bodyEl.scrollTop = 0;
  }

  // =============================================================================
  // Publiczne zamkniecie. force=true pomija event close-request.
  // =============================================================================
  close(force = false) {
    if (this._closing) return;
    if (!force) {
      const evt = new CustomEvent('close-request', {
        bubbles: true,
        cancelable: true,
      });
      this.dispatchEvent(evt);
      if (evt.defaultPrevented) return;
    }
    this._closing = true;
    this.inert = true;
    // Focus goes back now, not after the animation: an overlay opened while
    // this one fades keeps it.
    closeOverlay(this);
    this.dispatchEvent(new CustomEvent('closing'));
    Sfx.play('window-close');
    this._win.classList.add('tf-window-closing');
    setTimeout(() => {
      this.remove();
    }, 240);
  }

  // ========== drag ==========

  _onHeaderPointerDown(e) {
    if (!this.hasAttribute('draggable')) return;
    if (e.target.closest('.tf-window-control') || e.target.closest('button')) return;
    if (this._win.classList.contains('maximized') || this._win.classList.contains('minimized')) return;

    const r = this._win.getBoundingClientRect();
    this._drag = {
      startX: e.clientX,
      startY: e.clientY,
      origX: r.left,
      origY: r.top,
      pointerId: e.pointerId,
    };
    raiseOverlay(this);
    try { this._header.setPointerCapture(e.pointerId); } catch (_) { /* ignored */ }
    window.addEventListener('pointermove', this._onPointerMove);
    window.addEventListener('pointerup', this._onPointerUp);
  }

  _onResizePointerDown(e) {
    if (!this.hasAttribute('resizable')) return;
    if (this._win.classList.contains('maximized') || this._win.classList.contains('minimized')) return;
    e.stopPropagation();
    this._resize = {
      startX: e.clientX,
      startY: e.clientY,
      origW: this._win.offsetWidth,
      origH: this._win.offsetHeight,
      pointerId: e.pointerId,
    };
    try { this._resizeHandle.setPointerCapture(e.pointerId); } catch (_) { /* ignored */ }
    window.addEventListener('pointermove', this._onPointerMove);
    window.addEventListener('pointerup', this._onPointerUp);
  }

  _onPointerMove(e) {
    if (this._drag) {
      const nx = this._drag.origX + (e.clientX - this._drag.startX);
      const ny = this._drag.origY + (e.clientY - this._drag.startY);
      this._win.style.left = `${nx}px`;
      this._win.style.top = `${ny}px`;
      this._userMoved = true;
      return;
    }
    if (this._resize) {
      this._userMoved = true;
      this._userSized = true;
      const minW = parseInt(this.getAttribute('min-width'), 10) || 320;
      const minH = parseInt(this.getAttribute('min-height'), 10) || 200;
      const nw = Math.max(minW, this._resize.origW + (e.clientX - this._resize.startX));
      const nh = Math.max(minH, this._resize.origH + (e.clientY - this._resize.startY));
      this._win.style.width = `${nw}px`;
      this._win.style.height = `${nh}px`;
    }
  }

  _onPointerUp() {
    this._drag = null;
    this._resize = null;
    window.removeEventListener('pointermove', this._onPointerMove);
    window.removeEventListener('pointerup', this._onPointerUp);
  }

  // ========== action dispatch from footer/actions slot ==========

  _onFooterClick(e) {
    const actionEl = e.target.closest('[data-action]');
    if (!actionEl) return;
    const action = actionEl.getAttribute('data-action');
    this._emitAction(action, 'footer');
  }

  _onActionsClick(e) {
    const actionEl = e.target.closest('[data-action]');
    if (!actionEl) return;
    const action = actionEl.getAttribute('data-action');
    this._emitAction(action, 'actions');
  }
}

customElements.define('tf-window', TfWindow);

// =============================================================================
// Statyczny helper TfWindow.open({...}) - tworzy okno, zwraca Promise.
// Rozwiazuje { action, detail } po pierwszym evencie "action".
// =============================================================================

TfWindow.open = function openWindow(opts = {}) {
  const {
    title = '',
    subtitle = '',
    icon = null,
    body = '',
    footer = '',
    buttons = 'close',
    draggable = true,
    resizable = false,
    transparent = false,
    minWidth = 320,
    minHeight = 200,
    width = null,
    height = null,
    initialX = 'center',
    initialY = 'center',
    closeOnAction = true,
    modal = false,
    cls = '',
  } = opts;

  return new Promise((resolve) => {
    // Helper bound after window is created; supports both modal backdrop click
    // and the outside-pointer path. Goes through the cancelable close-request
    // event so consumers (e.g. install wizard) can intercept for dirty checks.
    const requestClose = () => {
      if (!win.isConnected || win._closing) return;
      win.close();
    };

    const win = document.createElement('tf-window');
    win.className = cls;
    win.setAttribute('title', title);
    if (subtitle) win.setAttribute('subtitle', subtitle);
    if (icon) win.setAttribute('icon', icon);
    win.setAttribute('buttons', buttons);
    if (draggable) win.setAttribute('draggable', '');
    if (resizable) win.setAttribute('resizable', '');
    if (transparent) win.setAttribute('transparent', '');
    win.setAttribute('min-width', String(minWidth));
    win.setAttribute('min-height', String(minHeight));
    if (width) win.setAttribute('width', String(width));
    if (height) win.setAttribute('height', String(height));
    win.setAttribute('initial-x', String(initialX));
    win.setAttribute('initial-y', String(initialY));
    if (modal) win.setAttribute('modal', '');

    const bodyWrap = document.createElement('div');
    bodyWrap.slot = 'body';
    if (typeof body === 'string') bodyWrap.innerHTML = body;
    else if (body instanceof Node) bodyWrap.appendChild(body);
    win.appendChild(bodyWrap);

    if (footer) {
      const footWrap = document.createElement('div');
      footWrap.slot = 'footer';
      if (typeof footer === 'string') footWrap.innerHTML = footer;
      else if (footer instanceof Node) footWrap.appendChild(footer);
      win.appendChild(footWrap);
    }

    let resolved = false;
    let lastAction = null;

    const finalize = () => {
      if (resolved) return;
      resolved = true;
      resolve({ action: lastAction });
    };

    // Finalne zamkniecie niezaleznie od zrodla (close z header, close(true) itp.)
    win.addEventListener('close-request', () => {
      // pozwalamy zamknieciu isc dalej; finalize nastapi po odlaczeniu z DOM
    });

    // Obserwujemy faktyczne odlaczenie aby rozwiazac Promise dopiero po close.
    const mo = new MutationObserver(() => {
      if (!win.isConnected) {
        mo.disconnect();
        finalize();
      }
    });
    mo.observe(document.body, { childList: true, subtree: true });

    win.addEventListener('action', (e) => {
      const action = e.detail?.action;
      if (!action) return;
      lastAction = action;

      // min/max/collapse - nigdy nie zamykaja
      if (action === 'minimize' || action === 'maximize' || action === 'collapse') {
        return;
      }

      if (!closeOnAction) return;

      // close i cancel - domyslne zamkniecie, chyba ze konsument wywolal preventDefault.
      // Inne akcje tez zamykaja domyslnie (save, confirm, delete), ale konsument moze
      // zatrzymac przez e.preventDefault() i samodzielnie wywolac win.close(true).
      if (e.defaultPrevented) return;

      // 'close' z naglowka juz wyemitowal close-request przez _onControlClick -> close().
      // W footer/actions uzytkownik klika tf-button[data-action=close] - tu musimy
      // samodzielnie wywolac close (ale tylko jesli okno jeszcze zyje).
      if (win.isConnected && !win._closing) {
        win.close();
      }
    });

    document.body.appendChild(win);
    // The window puts the backdrop of a modal one right before itself.
    if (modal) win.previousElementSibling.addEventListener('click', requestClose);
  });
};

// Modal question with any number of answers. Resolves to the `action` of the
// button pressed, or `null` for every other way out (Escape, the header close
// button, a click on the backdrop): leaving a question is never one of its answers.
TfWindow.choose = function chooseDialog({
  title = I18n.t('common.confirm'),
  message = '',
  description = '',
  icon = null,
  choices = [],
  messageHtml = null,
  descriptionHtml = null,
  cls = '',
} = {}) {
  // `message` and `description` are text. A caller that deliberately sends markup
  // (already escaped where it embeds data) says so with `messageHtml` / `descriptionHtml`.
  const shownMessage = messageHtml ?? escapeHtml(message);
  const shownDescription = descriptionHtml ?? (description ? escapeHtml(description) : '');
  const bodyHtml = `
    <p style="color: var(--tf-text-2); font-size: 13px;">${shownMessage}</p>
    ${shownDescription ? `<p style="color: var(--tf-text-3); font-size: 12px;">${shownDescription}</p>` : ''}
  `;
  const footerHtml = choices.map(({ action, label, variant = 'ghost', icon: choiceIcon = null }) =>
    `<tf-button variant="${variant}" wrap${choiceIcon ? ` icon="${choiceIcon}"` : ''} data-action="${action}">${label}</tf-button>`).join('\n');
  return TfWindow.open({
    title,
    icon,
    body: bodyHtml,
    footer: footerHtml,
    buttons: 'close',
    draggable: true,
    resizable: false,
    minWidth: 380,
    minHeight: 160,
    width: 420,
    modal: true,
    cls,
  }).then((result) => (choices.some(({ action }) => action === result.action) ? result.action : null));
};

// Confirm dialog helper - a choose() with a cancel and a confirm button
TfWindow.confirm = function confirmDialog({
  title = I18n.t('common.confirm'),
  message = '',
  description = '',
  confirmLabel = I18n.t('common.confirm'),
  cancelLabel = I18n.t('common.cancel'),
  danger = false,
  icon = null,
  messageHtml = null,
  descriptionHtml = null,
  cls = '',
} = {}) {
  return TfWindow.choose({
    title,
    message,
    description,
    messageHtml,
    descriptionHtml,
    icon,
    cls,
    choices: [
      { action: 'cancel', label: cancelLabel },
      { action: 'confirm', label: confirmLabel, variant: danger ? 'danger-solid' : 'primary', icon: danger ? 'trash' : null },
    ],
  }).then((action) => action === 'confirm');
};

export { TfWindow };
export const openTfWindow = TfWindow.open;
export const tfConfirm = TfWindow.confirm;
