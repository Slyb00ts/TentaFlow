// =============================================================================
// Plik: tf-segmented.js
// Opis: Komponent <tf-segmented> - segmented control dla N-stanowych opcji.
//       Wartosc jako atrybut `value`, opcje jako <option value="x" variant="ok">
//       dzieci. `variant` na option: ok|warn|err|accent|neutral (domyslnie).
//       Emituje event 'change' z detail.value. A11y: role=radiogroup + aria.
// Przyklad:
//   <tf-segmented value="auto" size="sm">   (size: sm | md | xs - md = sentence-case filled pill,
//                                             xs = 20 px switch of a status row)
//     <option value="auto" variant="neutral">Auto</option>
//     <option value="allow" variant="ok">Zezwól</option>
//     <option value="deny" variant="err">Odmów</option>
//   </tf-segmented>
//   `label` (optional): a visible caption above the control that also names the
//   radiogroup (aria-labelledby). Without it nothing is rendered.
// =============================================================================

import { safeIconName } from './icon-name.js';

let labelSeq = 0;

class TfSegmented extends HTMLElement {
  static get observedAttributes() { return ['value', 'size', 'disabled', 'label']; }
  constructor() {
    super();
    this._options = [];
    this._container = null;
    this._labelEl = null;
    this._onClick = this._onClick.bind(this);
    this._onKey = this._onKey.bind(this);
  }

  connectedCallback() {
    if (!this._container) this._build();
    this._update();
  }

  disconnectedCallback() {
    if (this._container) {
      this._container.removeEventListener('click', this._onClick);
      this._container.removeEventListener('keydown', this._onKey);
    }
  }

  attributeChangedCallback() { if (this._container) this._update(); }

  get value() { return this.getAttribute('value') || ''; }
  set value(v) {
    if (v !== this.value) {
      this.setAttribute('value', v ?? '');
    }
  }

  // Replaces the options at runtime. The light-DOM <option> children are
  // consumed at build time, so a caller whose option list depends on another
  // control (engine → credential kinds) must use this instead of re-setting
  // innerHTML, which would leave the built buttons in place and the new
  // options unread. `list` is [{value,label,variant,icon}]; `selected` keeps
  // the pick when it is still in the new list, otherwise the first option
  // wins - a segmented control always has a value. `disabled` on one option
  // shows it and refuses to select it (the current value may still be a
  // disabled one: an edit that kept a choice the context no longer allows).
  setOptions(list, selected) {
    this._options = (list || []).map((o) => ({
      value: o.value ?? '',
      variant: (o.variant || 'neutral').toLowerCase(),
      icon: (o.icon || '').trim(),
      label: o.label ?? String(o.value ?? ''),
      disabled: Boolean(o.disabled),
    }));
    this._buildFromOptions();
    const values = this._options.map((o) => o.value);
    const want = selected != null && values.includes(String(selected))
      ? String(selected)
      : (values.includes(this.value) ? this.value : values[0] ?? '');
    this.setAttribute('value', want);
    this._update();
  }

  _collectOptions() {
    // Zbierz z <option value="x" variant="y">label</option> przed build().
    const optEls = Array.from(this.querySelectorAll(':scope > option'));
    this._options = optEls.map((o) => ({
      value: o.getAttribute('value') || '',
      variant: (o.getAttribute('variant') || 'neutral').toLowerCase(),
      icon: (o.getAttribute('icon') || '').trim(),
      label: o.textContent || '',
      // Per-option `disabled` was dropped here before, so a wizard option the
      // node cannot serve rendered as a live button.
      disabled: o.hasAttribute('disabled'),
    }));
    optEls.forEach((o) => o.remove());
  }

  _build() {
    this._collectOptions();
    this._buildFromOptions();
  }

  _buildFromOptions() {
    if (this._container) {
      this._container.removeEventListener('click', this._onClick);
      this._container.removeEventListener('keydown', this._onKey);
    }
    this.innerHTML = '';
    this._labelEl = document.createElement('span');
    this._labelEl.className = 'tf-label tf-segmented-label';
    this._labelEl.id = `tf-segmented-label-${++labelSeq}`;
    this.appendChild(this._labelEl);
    const wrap = document.createElement('div');
    wrap.className = 'tf-segmented';
    wrap.setAttribute('role', 'radiogroup');
    for (const opt of this._options) {
      const btn = document.createElement('button');
      btn.type = 'button';
      btn.className = 'tf-seg-opt';
      btn.dataset.value = opt.value;
      btn.dataset.variant = opt.variant;
      btn.setAttribute('role', 'radio');
      btn.setAttribute('aria-checked', 'false');
      if (opt.disabled) btn.dataset.unavailable = '';
      if (opt.icon) {
        const svg = document.createElementNS('http://www.w3.org/2000/svg', 'svg');
        svg.setAttribute('class', 'tf-seg-icon');
        svg.setAttribute('width', '14');
        svg.setAttribute('height', '14');
        svg.setAttribute('fill', 'none');
        svg.setAttribute('stroke', 'currentColor');
        svg.setAttribute('stroke-width', '2');
        svg.setAttribute('stroke-linecap', 'round');
        svg.setAttribute('stroke-linejoin', 'round');
        svg.setAttribute('aria-hidden', 'true');
        const use = document.createElementNS('http://www.w3.org/2000/svg', 'use');
        use.setAttribute('href', `#i-${safeIconName(opt.icon)}`);
        svg.appendChild(use);
        btn.appendChild(svg);
      }
      const text = document.createElement('span');
      text.className = 'tf-seg-text';
      text.textContent = opt.label;
      btn.appendChild(text);
      // A narrow host may show only the icon; the option keeps its name.
      if (opt.icon && opt.label) btn.setAttribute('aria-label', opt.label);
      wrap.appendChild(btn);
    }
    wrap.addEventListener('click', this._onClick);
    wrap.addEventListener('keydown', this._onKey);
    this.appendChild(wrap);
    this._container = wrap;
  }

  _update() {
    if (!this._container) return;
    const val = this.value;
    const size = this.getAttribute('size') || '';
    const disabled = this.hasAttribute('disabled');
    const label = this.getAttribute('label') || '';
    this._labelEl.textContent = label;
    this._labelEl.hidden = !label;
    if (label) this._container.setAttribute('aria-labelledby', this._labelEl.id);
    else this._container.removeAttribute('aria-labelledby');
    // A control whose name stands outside of it passes it as `aria-label`.
    const name = label ? '' : this.getAttribute('aria-label');
    if (name) this._container.setAttribute('aria-label', name);
    else this._container.removeAttribute('aria-label');
    this._container.classList.toggle('tf-segmented-sm', size === 'sm');
    this._container.classList.toggle('tf-segmented-md', size === 'md');
    this._container.classList.toggle('tf-segmented-xs', size === 'xs');
    this._container.classList.toggle('tf-segmented-disabled', disabled);
    for (const btn of this._container.querySelectorAll('.tf-seg-opt')) {
      const active = btn.dataset.value === val;
      btn.classList.toggle('active', active);
      btn.setAttribute('aria-checked', active ? 'true' : 'false');
      btn.tabIndex = active ? 0 : -1;
      btn.disabled = disabled || 'unavailable' in btn.dataset;
    }
  }

  _onClick(e) {
    const btn = e.target.closest('.tf-seg-opt');
    if (!btn || btn.disabled) return;
    this._select(btn.dataset.value);
  }

  _onKey(e) {
    if (!['ArrowLeft', 'ArrowRight', 'Home', 'End'].includes(e.key)) return;
    e.preventDefault();
    // Keyboard moves between the options that can be chosen.
    const btns = Array.from(this._container.querySelectorAll('.tf-seg-opt')).filter((b) => !b.disabled);
    if (btns.length === 0) return;
    const curIdx = btns.findIndex((b) => b.dataset.value === this.value);
    let nextIdx = curIdx;
    if (e.key === 'ArrowLeft') nextIdx = Math.max(0, curIdx - 1);
    else if (e.key === 'ArrowRight') nextIdx = Math.min(btns.length - 1, curIdx + 1);
    else if (e.key === 'Home') nextIdx = 0;
    else if (e.key === 'End') nextIdx = btns.length - 1;
    if (nextIdx >= 0 && nextIdx < btns.length) {
      const val = btns[nextIdx].dataset.value;
      this._select(val);
      btns[nextIdx].focus();
    }
  }

  _select(val) {
    if (val === this.value) return;
    this.setAttribute('value', val);
    this.dispatchEvent(new CustomEvent('change', { detail: { value: val }, bubbles: true }));
  }
}

customElements.define('tf-segmented', TfSegmented);
export { TfSegmented };
