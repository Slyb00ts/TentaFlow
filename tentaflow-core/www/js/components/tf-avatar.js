// =============================================================================
// File: tf-avatar.js
// Opis: User avatar component. Shows an image when src is set, otherwise
//       renders initials with a toned background. Supports xs/sm/md/lg sizes.
//       `icon` (a name from the sprite) stands for who is no person.
//       `color` (#rrggbb) replaces the tone with a person's own colour, the
//       one their caret and their changes carry in a shared document.
// =============================================================================

import { safeIconName } from './icon-name.js';

const VALID_SIZES = new Set(['xs', 'sm', 'md', 'lg']);
const COLOR = /^#[0-9a-f]{6}$/i;
const VALID_TONES = new Set(['accent', 'success', 'danger']);

class TfAvatar extends HTMLElement {
  static get observedAttributes() {
    return ['initials', 'size', 'tone', 'src', 'color', 'icon'];
  }

  constructor() {
    super();
    this._root = null;
  }

  connectedCallback() {
    if (!this._root) this._build();
    this._update();
  }

  attributeChangedCallback() {
    if (this._root) this._update();
  }

  _build() {
    this.innerHTML = '';
    const el = document.createElement('div');
    el.className = 'tf-avatar';
    this.appendChild(el);
    this._root = el;
  }

  _update() {
    const initials = (this.getAttribute('initials') || '').toUpperCase();
    const size = VALID_SIZES.has(this.getAttribute('size'))
      ? this.getAttribute('size')
      : 'md';
    const tone = VALID_TONES.has(this.getAttribute('tone'))
      ? this.getAttribute('tone')
      : 'accent';
    const src = (this.getAttribute('src') || '').trim();
    const icon = safeIconName(this.getAttribute('icon'));

    const color = this.getAttribute('color') || '';
    this._root.className = `tf-avatar ${size} ${COLOR.test(color) ? 'colored' : tone}`;
    if (COLOR.test(color)) this._root.style.setProperty('--tf-avatar-color', color);
    else this._root.style.removeProperty('--tf-avatar-color');

    if (src) {
      const img = document.createElement('img');
      img.className = 'tf-avatar-img';
      img.alt = initials;
      img.src = src;
      this._root.replaceChildren(img);
    } else if (icon) {
      this._root.innerHTML = `<svg viewBox="0 0 24 24" aria-hidden="true"><use href="#i-${icon}"/></svg>`;
    } else {
      this._root.textContent = initials;
    }
  }
}

customElements.define('tf-avatar', TfAvatar);
export { TfAvatar };
