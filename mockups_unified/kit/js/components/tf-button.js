// =============================================================================
// Plik: tf-button.js
// Opis: Komponent <tf-button> - renderuje standardowy button z klasami .tf-btn.
//       Light DOM (bez Shadow DOM) zeby controls.css obslugiwal style.
//       Atrybuty: variant, tone, size, icon, icon-position (top = icon above
//       the label, a phone's bottom bar), disabled, full-width, wrap.
//       The host is `role="none"`, and a presentational role is dropped by browsers
//       when the element carries a global ARIA attribute, so `aria-label`,
//       `aria-describedby`, `aria-controls`, `aria-expanded`, `aria-haspopup` and
//       `aria-pressed` are taken in: they live on the inner <button> (the real,
//       focusable control) and a `data-aria-label` / `data-aria-describedby` /
//       `data-aria-controls` / `data-expanded` / `data-haspopup` / `data-pressed`
//       mirror stays on the host for selectors
//       (change or clear a value through the data attribute). `title` is not an ARIA
//       attribute and stays on the host and on the button. `aria-disabled` is kept
//       on the host while `disabled` is set: ARIA 1.2 no longer treats it as global
//       and automation reads it there.
// Przyklad: <tf-button variant="primary" icon="plus">Dodaj</tf-button>
// =============================================================================

import { Sfx } from '/js/lib/sfx.js';
import { safeIconName } from './icon-name.js';

function escapeHtml(value) {
  return String(value)
    .replace(/&/g, '&amp;')
    .replace(/</g, '&lt;')
    .replace(/>/g, '&gt;')
    .replace(/"/g, '&quot;')
    .replace(/'/g, '&#39;');
}

const FORWARDED_ARIA = ['title'];
// Global ARIA that belongs to the real control; the host keeps a data mirror.
const CONSUMED_ARIA = {
  'aria-label': 'data-aria-label',
  'aria-describedby': 'data-aria-describedby',
  'aria-controls': 'data-aria-controls',
  'aria-expanded': 'data-expanded',
  'aria-haspopup': 'data-haspopup',
  'aria-pressed': 'data-pressed',
};

const BUTTON_ATTRS = new Map([
  ...FORWARDED_ARIA.map((name) => [name, name]),
  ...Object.entries(CONSUMED_ARIA).map(([name, source]) => [source, name]),
]);

function spriteIcon(icon, position) {
  return `<svg data-tf-glyph="${position}" width="14" height="14" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><use href="#i-${icon}"/></svg>`;
}

const VARIANT_CLASS = {
  primary:        'tf-btn-primary',
  secondary:      'tf-btn-secondary',
  ghost:          'tf-btn-ghost',
  outline:        'tf-btn-outline',
  danger:         'tf-btn-danger',
  'danger-solid': 'tf-btn-danger-solid',
  'danger-outline': 'tf-btn-danger-outline',
  success:        'tf-btn-success',
  link:           'tf-btn-link',
};

// SDK tone (neutral/primary/success/warning/critical/info/muted) maps onto the
// real button (.tf-btn--tone-*) so only the inner button is tinted. "neutral"
// keeps the variant's own colour, so it gets no tone class.
const TONE_CLASS = {
  primary:  'tf-btn--tone-primary',
  success:  'tf-btn--tone-success',
  warning:  'tf-btn--tone-warning',
  critical: 'tf-btn--tone-critical',
  info:     'tf-btn--tone-info',
  muted:    'tf-btn--tone-muted',
};

class TfButton extends HTMLElement {
  static get observedAttributes() {
    return ['variant', 'tone', 'size', 'icon', 'trailing-icon', 'disabled', 'type', 'label', 'full-width', 'wrap', 'icon-position', ...FORWARDED_ARIA,
      ...Object.keys(CONSUMED_ARIA), ...Object.values(CONSUMED_ARIA)];
  }

  constructor() {
    super();
    this._btn = null;
    this._observer = null;
    this._onLightMutation = this._onLightMutation.bind(this);
  }

  connectedCallback() {
    // A name from `title` would otherwise make the host a second, generic node
    // beside the button it wraps.
    if (!this.hasAttribute('role')) this.setAttribute('role', 'none');
    if (!this._btn) this._build();
    this._update();
    // A caller that sets textContent/innerHTML on the host AFTER the upgrade
    // throws away the <button> this component built, leaving unstyled bare
    // text. Rebuild from whatever the caller left in the light DOM.
    if (!this._observer && typeof MutationObserver !== 'undefined') {
      this._observer = new MutationObserver(this._onLightMutation);
      this._observer.observe(this, { childList: true });
    }
  }

  disconnectedCallback() {
    if (this._observer) {
      this._observer.disconnect();
      this._observer = null;
    }
  }

  attributeChangedCallback(name, before, value) {
    // An attribute set again to its value changes nothing. A renderer pass on a
    // kept button may repeat every attribute while changing only one.
    if (before === value) return;
    const mirror = CONSUMED_ARIA[name];
    if (mirror) {
      if (value === null) return;
      this.setAttribute(mirror, value);
      this.removeAttribute(name);
      return;
    }
    if (!this._btn) return;
    if (BUTTON_ATTRS.has(name)) {
      this._mirror(name);
      return;
    }
    if (name === 'label') this._updateLabel(value);
    if (name === 'icon' || name === 'trailing-icon') this._updateIcon(name);
    this._update(name);
  }

  // The rebuild re-appends the button, which mutates children again; that pass
  // sees an intact button and returns, so there is no loop.
  _onLightMutation() {
    if (!this._btn || this.contains(this._btn)) return;
    this._build();
    this._update();
  }

  _build() {
    // A clone arrives with the button its original built; building again from
    // that markup would put a button inside the button.
    const built = this.querySelector(':scope > button.tf-btn');
    if (built) {
      this._attachClick(built);
      this._btn = built;
      return;
    }
    // przenosimy slot content do wnetrza <button>, zachowujac HTML
    // jesli podano atrybut "label" - ma pierwszenstwo nad slotem
    const labelAttr = this.getAttribute('label');
    // Keep slotted nodes intact. Asset URLs are installed by a deferred
    // renderer effect after an atomic UI batch commits.
    const leading = this.querySelector(':scope > [slot="icon"]');
    const trailing = this.querySelector(':scope > [slot="trailing-icon"]');
    leading?.remove();
    trailing?.remove();
    const innerHtml = labelAttr !== null ? escapeHtml(labelAttr) : this.innerHTML;
    this.innerHTML = '';
    const btn = document.createElement('button');
    btn.className = 'tf-btn';
    btn.innerHTML = this._renderContent(innerHtml);
    if (leading) btn.prepend(leading);
    if (trailing) btn.append(trailing);
    this._attachClick(btn);
    this.appendChild(btn);
    this._btn = btn;
  }

  _attachClick(btn) {
    btn.addEventListener('click', (e) => {
      if (this.hasAttribute('disabled')) {
        e.preventDefault();
        e.stopImmediatePropagation();
        return;
      }
      const variant = this.getAttribute('variant') || 'primary';
      if (variant === 'primary' || variant === 'secondary' || variant === 'danger' || variant === 'danger-solid' || variant === 'danger-outline' || variant === 'success') {
        Sfx.play('ui-click');
      }
    });
  }

  _renderContent(text) {
    const icon = safeIconName(this.getAttribute('icon'));
    // Stroke + fill ustawione inline, bo symbole w spricie nie maja wlasnych
    // atrybutow (sprite() w modulach dodaje to przez klase .icon; tu emitujemy
    // SVG bez tej klasy, wiec atrybuty musza byc explicit).
    let iconSvg = icon ? spriteIcon(icon, 'icon') : '';
    let body = typeof text === 'string' ? text : '';
    // Jesli brak atrybutu icon, ale tresc zaczyna sie od <svg>, traktujemy go
    // jak ikone - dzieki temu oba elementy (svg + span) sa flex-children .tf-btn
    // i dostaja automatyczny gap: 8px.
    if (!iconSvg && body) {
      const m = body.match(/^\s*(<svg[\s\S]*?<\/svg>)([\s\S]*)$/i);
      if (m) {
        iconSvg = m[1];
        body = m[2];
      }
    }
    // Detekcja koncowego <svg> - ikona po tekscie (np. strzalka "Dalej →").
    let trailSvg = '';
    if (body) {
      const mEnd = body.match(/^([\s\S]*?)(<svg[\s\S]*?<\/svg>)\s*$/i);
      if (mEnd) {
        body = mEnd[1];
        trailSvg = mEnd[2];
      }
    }
    // Atrybut "trailing-icon" wygrywa nad wykrytym koncowym <svg> w tresci -
    // emitujemy ikone ze spritu po tekscie (np. strzalka, check).
    const trailingIcon = safeIconName(this.getAttribute('trailing-icon'));
    if (trailingIcon) trailSvg = spriteIcon(trailingIcon, 'trailing-icon');
    const hasText = body && body.trim().length > 0;
    return iconSvg + (hasText ? `<span>${body}</span>` : '') + trailSvg;
  }

  _updateLabel(value) {
    const current = this._btn.querySelector(':scope > span');
    if (!value?.trim()) {
      current?.remove();
      return;
    }
    if (current) {
      if (current.childNodes.length === 1 && current.firstChild.nodeType === 3) {
        current.firstChild.data = value;
      } else {
        current.textContent = value;
      }
    } else {
      const label = document.createElement('span');
      label.textContent = value;
      const trailing = this._btn.querySelector(':scope > [slot="trailing-icon"], :scope > [data-tf-glyph="trailing-icon"]');
      this._btn.insertBefore(label, trailing);
    }
  }

  _updateIcon(name) {
    const icon = safeIconName(this.getAttribute(name));
    const glyph = this._btn.querySelector(`:scope > svg[data-tf-glyph="${name}"]`);
    if (!icon) glyph?.remove();
    else if (glyph) glyph.querySelector('use').setAttribute('href', `#i-${icon}`);
    else this._btn.insertAdjacentHTML(name === 'icon' ? 'afterbegin' : 'beforeend', spriteIcon(icon, name));
  }

  _mirror(source) {
    const name = BUTTON_ATTRS.get(source);
    const value = this.getAttribute(source);
    if (value === null || value === '') this._btn.removeAttribute(name);
    else if (this._btn.getAttribute(name) !== value) this._btn.setAttribute(name, value);
  }

  _update(changed) {
    if (!this._btn) return;
    const variant = this.getAttribute('variant') || 'primary';
    const size = this.getAttribute('size') || 'md';
    const icon = this.getAttribute('icon') || this._btn.querySelector(':scope > [slot="icon"]');

    const hasText = (this.textContent || '').trim().length > 0 || this._btn.textContent.trim().length > 0;

    const classes = ['tf-btn'];
    const variantClass = VARIANT_CLASS[variant] || VARIANT_CLASS.primary;
    classes.push(variantClass);
    const tone = this.getAttribute('tone');
    if (tone && TONE_CLASS[tone]) classes.push(TONE_CLASS[tone]);
    if (size === 'sm') classes.push('tf-btn-sm');
    if (size === 'lg') classes.push('tf-btn-lg');
    if (icon && !hasText) classes.push('tf-btn-icon');
    if (this.hasAttribute('full-width')) classes.push('tf-btn-full-width');
    if (this.hasAttribute('wrap')) classes.push('tf-btn-wrap');
    if (icon && hasText && this.getAttribute('icon-position') === 'top') classes.push('tf-btn-icon-top');
    const next = classes.join(' ');
    if (this._btn.className !== next) this._btn.className = next;

    if (!changed || changed === 'disabled') {
      const disabled = this.hasAttribute('disabled');
      this._btn.toggleAttribute('disabled', disabled);
      if (disabled) this.setAttribute('aria-disabled', 'true');
      else this.removeAttribute('aria-disabled');
      this.style.pointerEvents = disabled ? 'none' : '';
    }
    if (!changed || changed === 'type') {
      const type = this.getAttribute('type');
      if (type) this._btn.setAttribute('type', type);
      else this._btn.removeAttribute('type');
    }
    if (!changed) {
      for (const source of BUTTON_ATTRS.keys()) this._mirror(source);
    }
  }
}

customElements.define('tf-button', TfButton);
export { TfButton };
