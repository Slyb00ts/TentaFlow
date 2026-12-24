// =============================================================================
// File: js/components/tf-app-tile.js
// Description: <tf-app-tile> - an application on the start screen. Inside a
//              `.tf-app-grid` it is a short row (icon, name, one line of what it
//              is for); on a phone the same tile is an icon with its name under
//              it, four in a row.
// Attributes:  name, description, icon (sprite id), family - work | data | ai |
//              flows | admin (the colours of the icon), count - how many things
//              wait there, note - a word instead of the description when the
//              application cannot be opened (`disabled`), variant="add" - not an
//              application but the way to make a new one.
// Event:       `open` (bubbles) when it is pressed.
// Example:     <div class="tf-app-grid">
//                <tf-app-tile name="Magazyn danych" icon="database" family="data"
//                  description="Pliki i obrazy, zgodne z S3"></tf-app-tile>
//              </div>
// =============================================================================

import { fmtExact } from '/js/utils.js';
import { setAttr, setText } from '../lib/dom-patch.js';
import './tf-tile.js';

class TfAppTile extends HTMLElement {
  static get observedAttributes() { return ['name', 'description', 'icon', 'family', 'count', 'note', 'disabled']; }

  connectedCallback() {
    if (!this._button) this._build();
    this._draw();
  }

  attributeChangedCallback() { if (this._button) this._draw(); }

  focus(options) { this._button?.focus(options); }

  _build() {
    this._button = document.createElement('button');
    this._button.type = 'button';
    this._button.className = 'tf-app-tile';
    this._tile = document.createElement('tf-tile');
    const words = document.createElement('span');
    words.className = 'tf-app-tile__words';
    this._name = document.createElement('b');
    this._text = document.createElement('span');
    words.append(this._name, this._text);
    this._count = document.createElement('span');
    this._count.className = 'tf-app-tile__count';
    this._button.append(this._tile, words, this._count);
    this._button.addEventListener('click', () => this.dispatchEvent(new CustomEvent('open', { bubbles: true })));
    this.replaceChildren(this._button);
  }

  _draw() {
    const off = this.hasAttribute('disabled');
    setText(this._name, this.getAttribute('name') || '');
    setText(this._text, (off && this.getAttribute('note')) || this.getAttribute('description') || '');
    setAttr(this._tile, 'icon', this.getAttribute('icon') || 'apps');
    setAttr(this._tile, 'data-family', this.getAttribute('family') || 'work');
    setAttr(this._button, 'title', this.getAttribute('description'));
    this._button.disabled = off;
    const count = Number(this.getAttribute('count')) || 0;
    setText(this._count, count > 99 ? '99+' : fmtExact(count));
    this._count.hidden = count <= 0;
  }
}

customElements.define('tf-app-tile', TfAppTile);
export { TfAppTile };
