// =============================================================================
// File: tf-picture.js
// Description: <tf-picture> - one picture for a question to a model. Empty, it is a
//   place to pick or drop a file; with a picture it shows it and lets it be changed.
//   A file that is no picture, or too large a one, is refused with a sentence below.
//   Attributes: disabled; `compact` shows a small thumbnail with a × instead, for a
//   composer that picks the file itself, and is empty without a picture.
//   Property:   .picture - what `openPicture` (lib/picture.js) gave, or null.
//   Events:     `change` (detail: { picture }) after a pick; `remove` from the ×.
// Example:
//   const field = document.createElement('tf-picture');
//   field.addEventListener('change', (e) => ask(e.detail.picture));
// =============================================================================

import { escapeAttr, escapeHtml } from '/js/utils.js';
import { PICTURE_TYPES, T, openPicture } from '/js/lib/picture.js';
import './tf-button.js';
import './tf-file-input.js';
import './tf-spinner.js';

class TfPicture extends HTMLElement {
  static get observedAttributes() { return ['disabled']; }

  #picture = null;
  #reading = null;
  #refused = '';
  #url = null;

  connectedCallback() { this.#draw(); }

  // The address holds the whole file in memory for as long as it is there.
  disconnectedCallback() { this.#forgetAddress(); }

  attributeChangedCallback() { if (this.isConnected) this.#draw(); }

  get picture() { return this.#picture; }

  set picture(picture) {
    this.#reading = null;
    this.#refused = '';
    this.#picture = picture ?? null;
    if (this.isConnected) this.#draw();
  }

  async #pick(file) {
    if (!file) return;
    this.#reading = file;
    this.#refused = '';
    this.#draw();
    const [picture, refused] = await openPicture(file).then((read) => [read, ''], (err) => [null, err.message]);
    // Another file was picked, or a picture was set, while this one was read.
    if (this.#reading !== file) return;
    this.#reading = null;
    this.#refused = refused;
    if (picture) this.#picture = picture;
    this.#draw();
    if (picture) this.dispatchEvent(new CustomEvent('change', { bubbles: true, detail: { picture } }));
  }

  #forgetAddress() {
    if (this.#url) URL.revokeObjectURL(this.#url);
    this.#url = null;
  }

  #draw() {
    this.#forgetAddress();
    const picture = this.#picture;
    if (this.hasAttribute('compact')) {
      this.innerHTML = picture ? `
        <span class="tf-picture tf-picture--compact">
          <img src="${escapeAttr(picture.preview)}" alt="${escapeAttr(picture.name)}">
          <button type="button" class="tf-picture__remove" aria-label="${escapeAttr(T('remove'))}" title="${escapeAttr(T('remove'))}"><svg class="icon" aria-hidden="true"><use href="#i-x"/></svg></button>
        </span>` : '';
      this.querySelector('.tf-picture__remove')?.addEventListener('click', () => this.dispatchEvent(new CustomEvent('remove', { bubbles: true })));
      return;
    }
    const off = this.hasAttribute('disabled') ? ' disabled' : '';
    if (picture) this.#url = URL.createObjectURL(picture.file);
    const waiting = this.#reading ? `<div class="tf-picture__wait"><tf-spinner size="sm"></tf-spinner>${escapeHtml(T('reading'))}</div>` : '';
    this.innerHTML = `
      <div class="tf-picture${picture ? ' has-picture' : ''}">
        ${picture ? `<img src="${escapeAttr(this.#url)}" alt="${escapeAttr(picture.name)}">` : ''}
        ${waiting}
        <tf-file-input accept="${PICTURE_TYPES}" icon="image" label="${escapeAttr(T('pick'))}" hint="${escapeAttr(T('pick_hint'))}"${off}${picture || waiting ? ' hidden' : ''}></tf-file-input>
        ${picture && !waiting ? `<tf-button class="tf-picture__change" variant="secondary" size="sm" icon="image"${off}>${escapeHtml(T('change'))}</tf-button>` : ''}
      </div>
      <p class="tf-picture__refused" role="alert">${escapeHtml(this.#refused)}</p>`;
    const input = this.querySelector('tf-file-input');
    input.addEventListener('change', (event) => {
      // Only the picture itself is told about.
      event.stopPropagation();
      this.#pick(event.detail.files[0]);
    });
    this.querySelector('.tf-picture__change')?.addEventListener('click', () => input.open());
  }
}

customElements.define('tf-picture', TfPicture);
export { TfPicture };
