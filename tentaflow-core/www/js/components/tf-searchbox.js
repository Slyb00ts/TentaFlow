// =============================================================================
// Plik: tf-searchbox.js
// Opis: Komponent <tf-searchbox> - input typu search z lupką i clearem.
//       Debounce configurowalne (domyslnie 200ms). Emituje event "search"
//       z detail.value. ESC i klik x czysci pole.
//       `submit`: every answer costs something, so `search` is sent only for
//       a whole text the user submits with Enter - never for a pause in
//       typing, an IME commit or a cleared box. A box that was emptied tells
//       its owner so by an `input` event with an empty value.
//       The field is named by `aria-labelledby`, `aria-label` or else by
//       the placeholder.
//       `icon` (SDK IconName, e.g. "filter") replaces the magnifier.
//       `shortcut` shows a key hint at the right edge; a leading "Mod+" reads
//       as the platform's own modifier (⌘ on Apple, Ctrl+ elsewhere).
// Przyklad: <tf-searchbox placeholder="Szukaj..." debounce="300"></tf-searchbox>
// =============================================================================

import { safeIconName } from './icon-name.js';
import { I18n } from '/js/i18n.js';
import { isMacPlatform } from '/js/utils.js';

class TfSearchbox extends HTMLElement {
  static get observedAttributes() {
    return ['placeholder', 'value', 'debounce', 'icon', 'shortcut', 'aria-label', 'aria-labelledby'];
  }

  constructor() {
    super();
    this._root = null;
    this._input = null;
    this._clear = null;
    this._iconUse = null;
    this._kbd = null;
    this._debounceId = 0;
    this._composing = false;
    this._onInput = this._onInput.bind(this);
    this._onKeyDown = this._onKeyDown.bind(this);
    this._onClear = this._onClear.bind(this);
  }

  connectedCallback() {
    if (!this._root) this._build();
    this._update();
  }

  disconnectedCallback() {
    this._composing = false;
    clearTimeout(this._debounceId);
  }

  attributeChangedCallback(name, oldVal, newVal) {
    if (oldVal === newVal || !this._root) return;
    if (name === 'value') {
      this._setValue(newVal ?? '');
      return;
    }
    if (name.startsWith('aria-')) this._syncName();
    else if (name !== 'debounce') this._update();
  }

  get value() { return this._input ? this._input.value : (this.getAttribute('value') || ''); }
  set value(v) {
    const value = String(v ?? '');
    if (this._input) this._setValue(value);
    if (this.getAttribute('value') !== value) this.setAttribute('value', value);
  }

  _setValue(value) {
    // A replacement from the binding cancels the queued query. Its echo
    // of the current edit must leave the typing timer running.
    if (this._input.value === value) return;
    clearTimeout(this._debounceId);
    this._input.value = value;
    this._syncHasValue();
  }

  focus() { this._input?.focus(); }

  _build() {
    this.innerHTML = '';
    const label = document.createElement('label');
    label.className = 'tf-searchbox';

    const iconSvg = document.createElementNS('http://www.w3.org/2000/svg', 'svg');
    iconSvg.classList.add('tf-searchbox-icon');
    const useEl = document.createElementNS('http://www.w3.org/2000/svg', 'use');
    iconSvg.appendChild(useEl);
    this._iconUse = useEl;

    const input = document.createElement('input');
    input.type = 'search';
    input.autocomplete = 'off';
    input.spellcheck = false;
    input.addEventListener('input', this._onInput);
    input.addEventListener('keydown', this._onKeyDown);
    input.addEventListener('compositionstart', () => {
      clearTimeout(this._debounceId);
      this._composing = true;
    });
    input.addEventListener('compositionend', () => {
      this._composing = false;
      this._onInput();
    });
    // The browser's own `search` event (Enter on a type=search input) has no detail and would read as an empty query.
    input.addEventListener('search', (e) => e.stopPropagation());

    const clearBtn = document.createElement('button');
    clearBtn.type = 'button';
    clearBtn.className = 'tf-searchbox-clear';
    clearBtn.textContent = '×';
    clearBtn.addEventListener('click', this._onClear);

    const kbd = document.createElement('span');
    kbd.className = 'tf-kbd tf-searchbox-kbd';
    kbd.setAttribute('aria-hidden', 'true');

    label.appendChild(iconSvg);
    label.appendChild(input);
    label.appendChild(kbd);
    label.appendChild(clearBtn);
    this.appendChild(label);

    this._root = label;
    this._input = input;
    this._clear = clearBtn;
    this._kbd = kbd;
  }

  _update() {
    const placeholder = this.getAttribute('placeholder') || '';
    const value = this.getAttribute('value') || '';
    if (this._input.placeholder !== placeholder) this._input.placeholder = placeholder;
    this._syncName();
    const icon = this.getAttribute('icon');
    const href = `#i-${safeIconName(icon) || 'search'}`;
    if (this._iconUse.getAttribute('href') !== href) this._iconUse.setAttribute('href', href);
    const shortcut = this.getAttribute('shortcut') || '';
    const hint = shortcut.startsWith('Mod+')
      ? (isMacPlatform() ? '⌘' : 'Ctrl+') + shortcut.slice(4)
      : shortcut;
    if (this._kbd.textContent !== hint) this._kbd.textContent = hint;
    this._root.classList.toggle('has-shortcut', shortcut.length > 0);
    if (document.activeElement !== this._input) this._setValue(value);
    this._syncHasValue();
  }

  // The label around the field also holds the clear button, which would name the field as soon as
  // there is text to clear, so the field always has a name of its own.
  _syncName() {
    for (const [attribute, name] of [
      ['aria-labelledby', this.getAttribute('aria-labelledby')],
      ['aria-label', this.getAttribute('aria-label') || this.getAttribute('placeholder')],
    ]) {
      if (name) this._input.setAttribute(attribute, name);
      else this._input.removeAttribute(attribute);
    }
    this._clear.setAttribute('aria-label', I18n.t('components.clear'));
  }

  _syncHasValue() {
    this._root.classList.toggle('has-value', (this._input.value || '').length > 0);
  }

  _onInput() {
    this._syncHasValue();
    if (this._composing) return;
    if (this.hasAttribute('submit')) {
      this.setAttribute('value', this._input.value);
      return;
    }
    const debounceMs = parseInt(this.getAttribute('debounce') || '200', 10);
    clearTimeout(this._debounceId);
    const value = this._input.value;
    this._debounceId = setTimeout(() => this._emitSearch(value), Math.max(0, debounceMs));
  }

  _emitSearch(value) {
    if (this.getAttribute('value') !== value) this.setAttribute('value', value);
    this.dispatchEvent(new CustomEvent('search', {
      bubbles: true,
      detail: { value },
    }));
  }

  _onKeyDown(e) {
    if (this._composing || e.isComposing) return;
    // Enter asks for the answer now instead of after the typing pause.
    if (e.key === 'Enter') {
      // Safari ends the composition before it reports the Enter that accepted it (229).
      if (this.hasAttribute('submit') && (e.repeat || e.keyCode === 229)) return;
      clearTimeout(this._debounceId);
      this._emitSearch(this._input.value);
    }
    // Escape only belongs to the box while there is text to clear; on an empty
    // box it must reach the window or dialog the box sits in.
    if (e.key === 'Escape' && this._input.value) {
      this._onClear();
      e.stopPropagation();
    }
  }

  _onClear() {
    this._input.value = '';
    // Declarative two-way bindings also listen for the native edit.
    this._input.dispatchEvent(new Event('input', { bubbles: true }));
    this._input.focus();
    this._syncHasValue();
    this.setAttribute('value', '');
    clearTimeout(this._debounceId);
    if (this.hasAttribute('submit')) return;
    this.dispatchEvent(new CustomEvent('search', {
      bubbles: true,
      detail: { value: '' },
    }));
  }
}

customElements.define('tf-searchbox', TfSearchbox);
export { TfSearchbox };
