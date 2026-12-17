// =============================================================================
// File: tf-textarea.js - <tf-textarea> multi-line input, light DOM, auto-grow.
// Supports: label, aria-label, placeholder, value, hint, error, rows, disabled, readonly, autogrow.
// Reflects .value to attribute and emits "input"/"change".
// Example: <tf-textarea placeholder="Zapytaj o cokolwiek..." autogrow rows="2">
// =============================================================================

let errorSequence = 0;

// Where supported, `field-sizing: content` (controls.css) grows an autogrow
// field with its text without any layout read from script. Elsewhere the
// height is measured in script, batched into one animation frame so a field
// created or filled during a render never forces a synchronous layout.
const CSS_FIELD_SIZING = typeof CSS !== 'undefined' && typeof CSS.supports === 'function'
  && CSS.supports('field-sizing', 'content');

const pendingGrow = new Set();
let growFrame = 0;

function scheduleGrow(host) {
  pendingGrow.add(host);
  if (!growFrame) growFrame = requestAnimationFrame(flushGrow);
}

// Writes, then reads, then writes: one layout for every queued field.
function flushGrow() {
  growFrame = 0;
  const fields = [...pendingGrow]
    .filter((host) => host.isConnected && host._textarea && host.hasAttribute('autogrow'))
    .map((host) => host._textarea);
  pendingGrow.clear();
  for (const ta of fields) ta.style.height = 'auto';
  const heights = fields.map((ta) => {
    const border = getComputedStyle(ta).boxSizing === 'border-box' ? ta.offsetHeight - ta.clientHeight : 0;
    return ta.scrollHeight + border;
  });
  fields.forEach((ta, i) => { ta.style.height = `${heights[i]}px`; });
}

class TfTextarea extends HTMLElement {
  static get observedAttributes() {
    return ['label', 'aria-label', 'placeholder', 'value', 'hint', 'error', 'rows', 'disabled', 'readonly', 'autogrow', 'maxlength'];
  }

  constructor() {
    super();
    this._group = null;
    this._textarea = null;
    this._labelEl = null;
    this._hintEl = null;
    this._errorEl = null;
    this._resizeObserver = null;
    this._lastWidth = 0;
    this._onInput = this._onInput.bind(this);
    this._onChange = this._onChange.bind(this);
    this._onKeyDown = this._onKeyDown.bind(this);
  }

  connectedCallback() {
    if (!this._group) this._build();
    this._update();
    // Measured auto-grow depends on line wrapping, so a width change (viewport
    // resize, split collapse) must re-measure - height alone would go stale.
    if (!CSS_FIELD_SIZING && !this._resizeObserver && typeof ResizeObserver !== 'undefined') {
      this._lastWidth = 0;
      this._resizeObserver = new ResizeObserver((entries) => {
        const w = entries[0]?.contentRect?.width ?? 0;
        if (w !== this._lastWidth) {
          this._lastWidth = w;
          this._autogrow();
        }
      });
      this._resizeObserver.observe(this._textarea);
    }
  }

  disconnectedCallback() {
    if (this._resizeObserver) {
      this._resizeObserver.disconnect();
      this._resizeObserver = null;
    }
  }

  attributeChangedCallback(name, oldVal, newVal) {
    if (oldVal === newVal || !this._group) return;
    if (name === 'value' && this._textarea && this._textarea.value !== (newVal || '')) {
      this._textarea.value = newVal || '';
      this._autogrow();
    }
    this._update();
  }

  get value() { return this._textarea ? this._textarea.value : (this.getAttribute('value') || ''); }
  set value(v) {
    if (this._textarea) {
      this._textarea.value = v ?? '';
      this._autogrow();
    }
    this.setAttribute('value', v ?? '');
  }

  focus() { this._textarea?.focus(); }

  /** Caret and scroll back to the first character; a text set from code leaves both at its end. */
  moveToStart() {
    if (!this._textarea) return;
    this._textarea.setSelectionRange(0, 0);
    this._textarea.scrollTop = 0;
  }

  _build() {
    this.innerHTML = '';
    const group = document.createElement('div');
    group.className = 'tf-input-group tf-textarea-group';

    const label = document.createElement('span');
    label.className = 'tf-label';
    group.appendChild(label);

    const ta = document.createElement('textarea');
    ta.className = 'tf-input tf-textarea';
    ta.addEventListener('input', this._onInput);
    ta.addEventListener('change', this._onChange);
    ta.addEventListener('keydown', this._onKeyDown);
    group.appendChild(ta);

    const hint = document.createElement('span');
    hint.className = 'tf-hint';
    group.appendChild(hint);

    const err = document.createElement('span');
    err.className = 'tf-error-text';
    err.id = `tf-textarea-error-${++errorSequence}`;
    group.appendChild(err);

    this.appendChild(group);

    this._group = group;
    this._labelEl = label;
    this._textarea = ta;
    this._hintEl = hint;
    this._errorEl = err;
  }

  _update() {
    const labelText = this.getAttribute('label') || '';
    const placeholder = this.getAttribute('placeholder') || '';
    const value = this.getAttribute('value') || '';
    const hint = this.getAttribute('hint') || '';
    const error = this.getAttribute('error') || '';
    const rows = this.getAttribute('rows') || '2';
    const disabled = this.hasAttribute('disabled');
    const maxlen = this.getAttribute('maxlength');

    this._labelEl.textContent = labelText;
    this._labelEl.style.display = labelText ? '' : 'none';

    this._textarea.placeholder = placeholder;
    if (document.activeElement !== this._textarea) this._textarea.value = value;
    this._textarea.rows = parseInt(rows, 10) || 2;
    // `field-sizing: content` ignores `rows`; the CSS minimum height reads it.
    if (CSS_FIELD_SIZING) this._textarea.style.setProperty('--tf-textarea-rows', String(this._textarea.rows));
    this._textarea.disabled = disabled;
    this._textarea.readOnly = this.hasAttribute('readonly');
    const accessibleName = this.getAttribute('aria-label') || labelText;
    if (accessibleName) this._textarea.setAttribute('aria-label', accessibleName);
    else this._textarea.removeAttribute('aria-label');
    if (maxlen !== null) this._textarea.setAttribute('maxlength', maxlen);
    else this._textarea.removeAttribute('maxlength');

    this._textarea.className = error ? 'tf-input tf-textarea tf-input-error' : 'tf-input tf-textarea';

    this._hintEl.textContent = hint;
    this._hintEl.style.display = hint && !error ? '' : 'none';
    this._errorEl.textContent = error;
    this._errorEl.style.display = error ? '' : 'none';
    if (error) {
      this._textarea.setAttribute('aria-invalid', 'true');
      this._textarea.setAttribute('aria-describedby', this._errorEl.id);
    } else {
      this._textarea.removeAttribute('aria-invalid');
      this._textarea.removeAttribute('aria-describedby');
    }

    this._autogrow();
  }

  _autogrow() {
    if (CSS_FIELD_SIZING || !this.hasAttribute('autogrow') || !this._textarea) return;
    // Auto-size to content up to CSS max-height; min via rows attr.
    scheduleGrow(this);
  }

  _onInput(e) {
    // Stop the inner <textarea>'s native "input" from bubbling past the host -
    // otherwise consumers listening on the host see two "input" events (the
    // native one has no detail, so `e.detail?.value ?? ''` clobbers state).
    e?.stopPropagation();
    this.setAttribute('value', this._textarea.value);
    this._autogrow();
    this.dispatchEvent(new CustomEvent('input', {
      bubbles: true,
      detail: { value: this._textarea.value },
    }));
  }

  _onChange(e) {
    e?.stopPropagation();
    this.dispatchEvent(new CustomEvent('change', {
      bubbles: true,
      detail: { value: this._textarea.value },
    }));
  }

  _onKeyDown(e) {
    // Re-emit keydown so feature modules can implement Ctrl+Enter = send.
    this.dispatchEvent(new CustomEvent('tf-keydown', {
      bubbles: true,
      detail: { key: e.key, ctrlKey: e.ctrlKey, metaKey: e.metaKey, shiftKey: e.shiftKey, original: e },
    }));
  }
}

customElements.define('tf-textarea', TfTextarea);
export { TfTextarea };
