// =============================================================================
// File: tf-modal.js
// Description: <tf-modal> - modal/drawer overlay component.
//   Attributes: open (boolean), title, subtitle, variant (modal|drawer-right|
//   drawer-left|drawer-bottom|drawer-top), size (xs|sm|md|lg|xl|xxl|fullscreen),
//   no-dismiss (boolean - ESC/backdrop do not close), no-close (boolean -
//   hides the header close button), system (boolean - a dialog about the app
//   itself, the update prompt: it sits above every window and dialog, under
//   the toasts and the connection overlay).
//   A control marked `autofocus`, or inside an element so marked, takes focus
//   when the modal opens; otherwise the first control does.
//   Events: close (Escape, the backdrop or the close button).
//   Static: TfModal.open({title, body, actions}) → Promise.
//   Dialog semantics: the card is labelled by its heading, focus moves into
//   it on open, Tab / Shift+Tab stay inside the topmost open modal, and focus
//   returns to the element that had it when the modal closes. Escape closes
//   only the topmost one.
// =============================================================================

// Footer action buttons in the static .open() API are tf-button elements.
import { I18n } from '/js/i18n.js';
import './tf-button.js';
import { dropOverlay, openOverlay, closeOverlay, detachOverlay, openedOverlays } from './overlay-stack.js';

const MODAL_SIZES = ['xs', 'sm', 'md', 'lg', 'xl', 'xxl', 'fullscreen'];
const MODAL_VARIANTS = ['modal', 'drawer-right', 'drawer-left', 'drawer-bottom', 'drawer-top'];

const FOCUSABLE = 'a[href], button:not([disabled]), input:not([disabled]):not([type="hidden"]), '
  + 'select:not([disabled]), textarea:not([disabled]), [contenteditable]:not([contenteditable="false"]), '
  + '[tabindex]:not([tabindex="-1"])';

let titleSeq = 0;
// The stylesheet's layer of a dialog's backdrop, the lowest a dialog takes on
// the overlay stack.
const MODAL_LAYER = 9990;
// A system dialog: above the ceiling of the other overlays, under the toasts
// and the connection overlay (9999).
const SYSTEM_LAYER = 9998;

class TfModal extends HTMLElement {
  static get observedAttributes() {
    return ['open', 'title', 'subtitle', 'variant', 'size', 'no-dismiss', 'no-close'];
  }

  constructor() {
    super();
    this._backdrop = null;
    this._card = null;
    this._header = null;
    this._body = null;
    this._footer = null;
    this._titleEl = null;
    this._closeBtn = null;
    this._blurFrame = 0;
    // Where focus goes back when the modal closes (overlay-stack.js).
    this._returnList = [];
    this._openedAt = 0;
    this._onBackdropClick = this._onBackdropClick.bind(this);
  }

  connectedCallback() {
    if (!this._backdrop) this._build();
    this._update();
  }

  disconnectedCallback() {
    this._cancelBlur();
    // Removed while open: its stack entry waits for the task's end, so a move
    // to another parent keeps its place in the open order.
    detachOverlay(this);
  }

  attributeChangedCallback(name, oldVal, newVal) {
    if (oldVal === newVal || !this._backdrop) return;
    this._update();
  }

  get open() { return this.hasAttribute('open'); }
  set open(v) {
    if (v) this.setAttribute('open', '');
    else this.removeAttribute('open');
  }

  _build() {
    // Preserve slot children before clearing.
    const bodyContent = this.querySelector('[slot="body"]');
    const footerContent = this.querySelector('[slot="footer"]');
    const titleIcon = this.querySelector('[slot="title-icon"]');
    this.innerHTML = '';

    const backdrop = document.createElement('div');
    backdrop.className = 'tf-modal-backdrop';
    backdrop.addEventListener('click', this._onBackdropClick);

    const card = document.createElement('div');
    card.className = 'tf-modal-card';
    card.setAttribute('role', 'dialog');
    card.setAttribute('aria-modal', 'true');

    const header = document.createElement('div');
    header.className = 'tf-modal-header';

    // Optional header icon slotted before the title (SDK Modal.icon).
    if (titleIcon) {
      titleIcon.removeAttribute('slot');
      titleIcon.classList.add('tf-modal-title-icon');
      header.appendChild(titleIcon);
    }

    const titleEl = document.createElement('h2');
    titleEl.className = 'tf-modal-title';
    titleEl.id = `tf-modal-title-${++titleSeq}`;
    header.appendChild(titleEl);

    const closeBtn = document.createElement('button');
    closeBtn.type = 'button';
    closeBtn.className = 'tf-modal-close';
    closeBtn.setAttribute('aria-label', I18n.t('common.close'));
    closeBtn.textContent = '×';
    closeBtn.addEventListener('click', () => this._dismiss());
    header.appendChild(closeBtn);

    card.appendChild(header);

    // Optional subtitle line rendered below the header; hidden when the
    // `subtitle` attribute is absent so the default layout is unchanged.
    const subtitleEl = document.createElement('p');
    subtitleEl.className = 'tf-modal-subtitle';
    subtitleEl.style.display = 'none';
    card.appendChild(subtitleEl);

    const body = document.createElement('div');
    body.className = 'tf-modal-body';
    if (bodyContent) {
      bodyContent.removeAttribute('slot');
      body.appendChild(bodyContent);
    }
    card.appendChild(body);

    const footer = document.createElement('div');
    footer.className = 'tf-modal-footer';
    if (footerContent) {
      footerContent.removeAttribute('slot');
      footer.appendChild(footerContent);
    }
    card.appendChild(footer);

    backdrop.appendChild(card);
    this.appendChild(backdrop);

    this._backdrop = backdrop;
    this._card = card;
    this._header = header;
    this._body = body;
    this._footer = footer;
    this._titleEl = titleEl;
    this._subtitleEl = subtitleEl;
    this._closeBtn = closeBtn;
  }

  _update() {
    const isOpen = this.hasAttribute('open');
    const title = this.getAttribute('title') || '';
    const subtitle = this.getAttribute('subtitle') || '';
    const variant = this.getAttribute('variant') || 'modal';
    const size = this.getAttribute('size') || '';

    this._titleEl.textContent = title;
    if (title) this._card.setAttribute('aria-labelledby', this._titleEl.id);
    else this._card.removeAttribute('aria-labelledby');

    this._subtitleEl.textContent = subtitle;
    this._subtitleEl.style.display = subtitle ? '' : 'none';

    this._closeBtn.style.display = this.hasAttribute('no-close') ? 'none' : '';

    // toggle() with a force leaves a class that is already right untouched,
    // so an attribute change does not restyle the card for classes it kept.
    const card = this._card.classList;
    for (const v of MODAL_VARIANTS) card.toggle(`tf-modal-card--${v}`, v === variant);
    // Optional size class; reuses the shared .tf-modal--size-* width rules.
    for (const s of MODAL_SIZES) card.toggle(`tf-modal--size-${s}`, s === size);

    const backdrop = this._backdrop.classList;
    backdrop.toggle('tf-modal-backdrop--open', isOpen);
    // A closed dialog is only transparent: its controls must leave the tab
    // order and the accessibility tree, through the fade-out too.
    this._backdrop.inert = !isOpen;
    card.toggle('tf-modal-card--open', isOpen);
    if (isOpen) {
      // A detached modal (an attribute changed after its removal) never takes
      // keys or a place on the stack; connecting it again runs this anew.
      if (this.isConnected && !openedOverlays().includes(this)) {
        this._backdrop.classList.remove('tf-modal-backdrop--blur');
        openOverlay(this);
      }
      // Also covers an open modal moved to another parent, whose pending
      // frame the disconnect cancelled.
      if (!backdrop.contains('tf-modal-backdrop--blur') && !this._blurFrame) this._deferBlur();
    } else {
      // The blur stays through the fade-out; a closed backdrop is not drawn.
      this._cancelBlur();
      if (openedOverlays().includes(this)) {
        closeOverlay(this);
        dropOverlay(this);
      }
    }
  }

  // Focusable elements of the card in document order, skipping hidden ones.
  _focusables() {
    return [...this._card.querySelectorAll(FOCUSABLE)].filter((el) =>
      !el.closest('[hidden], [inert], [aria-hidden="true"]') && el.style.display !== 'none');
  }

  // Focus goes to the first control of the body or the footer, then the
  // close button; a card without any takes focus itself.
  _focusInto() {
    if (!this.hasAttribute('open') || !this.isConnected) return;
    const active = document.activeElement;
    if (active && this._card.contains(active)) return;
    const list = this._focusables();
    const target = list.find((el) => el.closest('[autofocus]'))
      ?? list.find((el) => el !== this._closeBtn) ?? list[0] ?? null;
    if (target) {
      target.focus({ preventScroll: true });
      return;
    }
    this._card.setAttribute('tabindex', '-1');
    this._card.focus({ preventScroll: true });
  }

  // The backdrop blur is a full-viewport backdrop-filter pass, which takes
  // the GPU compositor off its per-tile CoreAnimation overlays. Started in
  // the frame that answers the click, it pushes that frame past its vsync, so
  // it joins two frames later, while the backdrop is still fading in from
  // transparent (or for 16 ms of an instant open).
  _deferBlur() {
    // The first callback runs in the frame the click produces, the second in
    // the one after it.
    this._blurFrame = requestAnimationFrame(() => {
      this._blurFrame = requestAnimationFrame(() => {
        this._blurFrame = 0;
        if (this.hasAttribute('open')) this._backdrop.classList.add('tf-modal-backdrop--blur');
      });
    });
  }

  _cancelBlur() {
    if (!this._blurFrame) return;
    cancelAnimationFrame(this._blurFrame);
    this._blurFrame = 0;
  }

  // Its place on the overlay stack (overlay-stack.js): the card paints
  // inside the backdrop's layer.
  get _layerFloor() { return this.hasAttribute('system') ? SYSTEM_LAYER : MODAL_LAYER; }
  _applyLayer(z) { this._backdrop.style.zIndex = String(z); }
  _blocksPage() { return true; }
  _closed() { return !this.isConnected || !this.hasAttribute('open'); }

  _dismiss() {
    this.removeAttribute('open');
    this.dispatchEvent(new CustomEvent('close', { bubbles: true }));
  }

  // Escape and Tab while this dialog is on top (overlay-stack.js).
  _overlayKey(e) {
    if (e.key === 'Escape') {
      if (this.hasAttribute('no-dismiss') || e.defaultPrevented) return;
      e.preventDefault();
      this._dismiss();
      return;
    }
    if (e.key !== 'Tab' || e.altKey || e.ctrlKey || e.metaKey) return;
    const list = this._focusables();
    const active = document.activeElement;
    if (list.length === 0) {
      e.preventDefault();
      this._focusInto();
      return;
    }
    const inside = active && this._card.contains(active);
    const first = list[0];
    const last = list[list.length - 1];
    if (e.shiftKey && (!inside || active === first || active === this._card)) {
      e.preventDefault();
      last.focus({ preventScroll: true });
    } else if (!e.shiftKey && (!inside || active === last)) {
      e.preventDefault();
      first.focus({ preventScroll: true });
    }
  }

  _onBackdropClick(e) {
    if (this.hasAttribute('no-dismiss')) return;
    if (e.target === this._backdrop) this._dismiss();
  }

  // -- Static imperative API --

  static open({ title = '', body = '', actions = [] } = {}) {
    return new Promise((resolve) => {
      const modal = document.createElement('tf-modal');
      modal.setAttribute('title', title);
      modal.setAttribute('variant', 'modal');

      const bodySlot = document.createElement('div');
      bodySlot.setAttribute('slot', 'body');
      if (typeof body === 'string') bodySlot.textContent = body;
      else if (body instanceof HTMLElement) bodySlot.appendChild(body);
      modal.appendChild(bodySlot);

      if (actions.length > 0) {
        const footerSlot = document.createElement('div');
        footerSlot.setAttribute('slot', 'footer');
        for (const action of actions) {
          const btn = document.createElement('tf-button');
          btn.setAttribute('variant', action.primary ? 'primary' : 'secondary');
          btn.textContent = action.label || '';
          btn.addEventListener('click', () => {
            resolve(action.value ?? action.label);
            modal.removeAttribute('open');
            setTimeout(() => modal.remove(), 300);
          });
          footerSlot.appendChild(btn);
        }
        modal.appendChild(footerSlot);
      }

      document.body.appendChild(modal);
      modal.setAttribute('open', '');

      modal.addEventListener('close', () => {
        resolve(null);
        setTimeout(() => modal.remove(), 300);
      }, { once: true });
    });
  }
}

customElements.define('tf-modal', TfModal);
export { TfModal };
