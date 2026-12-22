// =============================================================================
// File: tf-tooltip.js
// Description: <tf-tooltip> - hover/focus tooltip that wraps child content and
//              shows a positioned bubble after a configurable delay. Light DOM.
// Example:
//   <tf-tooltip text="Save changes" side="bottom">
//     <tf-button>Save</tf-button>
//   </tf-tooltip>
//
//   Rich bubble: a child marked slot="content" is moved into the bubble as it
//   is (markup, live-updated values), so the text attribute is not used.
//   `align="start|end"` pins the bubble to that edge of the trigger instead of
//   centring it (a wide bubble under a narrow trigger would leave the screen),
//   `block` lets the trigger fill its parent instead of shrinking to its content.
//   <tf-tooltip side="bottom" align="start" block>
//     <div tabindex="0">Decode</div>
//     <div slot="content" id="tip">…</div>
//   </tf-tooltip>
//
//   `fixed` positions the bubble against the viewport, measured on every show,
//   so a trigger inside a scrolling or clipping container (the sidebar's nav
//   list) does not cut the bubble off. Above or under its trigger such a bubble
//   also wraps a long text and keeps clear of the sides of the screen. A trigger
//   with a tabindex shows it on a tap too, where there is no pointer to hover.
// =============================================================================

class TfTooltip extends HTMLElement {
  static get observedAttributes() { return ['text', 'side', 'delay', 'align', 'block', 'fixed']; }

  constructor() {
    super();
    this._wrap = null;
    this._bubble = null;
    this._rich = false;
    this._timer = null;
    this._onEnter = this._onEnter.bind(this);
    this._onLeave = this._onLeave.bind(this);
    this._onFocusIn = this._onFocusIn.bind(this);
    this._onFocusOut = this._onFocusOut.bind(this);
  }

  connectedCallback() {
    if (!this._wrap) this._build();
    this._updateText();
  }

  disconnectedCallback() {
    this._clearTimer();
    if (this._wrap) {
      this._wrap.removeEventListener('mouseenter', this._onEnter);
      this._wrap.removeEventListener('mouseleave', this._onLeave);
      this._wrap.removeEventListener('focusin', this._onFocusIn);
      this._wrap.removeEventListener('focusout', this._onFocusOut);
    }
  }

  attributeChangedCallback(name) {
    if (name === 'text' && this._bubble) this._updateText();
    if ((name === 'side' || name === 'align') && this._bubble) this._updateSide();
    if (name === 'block' && this._wrap) this._wrap.classList.toggle('block', this.hasAttribute('block'));
    if (name === 'fixed' && this._bubble) this._updateFixed();
  }

  get delay() { return parseInt(this.getAttribute('delay') || '400', 10); }
  get side() { return this.getAttribute('side') || 'top'; }

  _build() {
    const content = this.querySelector(':scope > [slot="content"]');
    // Wrap existing children
    const wrap = document.createElement('span');
    wrap.className = 'tf-tooltip-wrap';
    wrap.classList.toggle('block', this.hasAttribute('block'));
    while (this.firstChild) {
      if (this.firstChild === content) { this.removeChild(content); continue; }
      wrap.appendChild(this.firstChild);
    }

    const bubble = document.createElement('span');
    bubble.className = 'tf-tooltip-bubble';
    bubble.setAttribute('role', 'tooltip');
    if (content) {
      this._rich = true;
      bubble.classList.add('rich');
      content.removeAttribute('slot');
      bubble.appendChild(content);
    }
    this._updateSideClass(bubble);
    bubble.classList.toggle('fixed', this.hasAttribute('fixed'));
    wrap.appendChild(bubble);

    wrap.addEventListener('mouseenter', this._onEnter);
    wrap.addEventListener('mouseleave', this._onLeave);
    wrap.addEventListener('focusin', this._onFocusIn);
    wrap.addEventListener('focusout', this._onFocusOut);

    this.appendChild(wrap);
    this._wrap = wrap;
    this._bubble = bubble;
  }

  _updateText() {
    if (this._bubble && !this._rich) this._bubble.textContent = this.getAttribute('text') || '';
  }

  _updateSide() {
    if (this._bubble) this._updateSideClass(this._bubble);
  }

  _updateSideClass(el) {
    el.classList.remove('side-top', 'side-bottom', 'side-left', 'side-right', 'align-start', 'align-end');
    el.classList.add(`side-${this.side}`);
    const align = this.getAttribute('align');
    if (align === 'start' || align === 'end') el.classList.add(`align-${align}`);
  }

  _updateFixed() {
    const fixed = this.hasAttribute('fixed');
    this._bubble.classList.toggle('fixed', fixed);
    if (!fixed) this._bubble.removeAttribute('style');
  }

  // Inline coordinates override the side/align classes, which place the bubble
  // relative to the wrap and would be wrong against the viewport.
  _placeFixed() {
    const r = this._wrap.getBoundingClientRect();
    const gap = 6;
    const midX = r.left + r.width / 2;
    const midY = r.top + r.height / 2;
    const align = this.getAttribute('align');
    let left = midX;
    let top = midY;
    let transform = '';
    switch (this.side) {
      case 'right':
        left = r.right + gap;
        transform = 'translateY(-50%)';
        break;
      case 'left':
        left = r.left - gap;
        transform = 'translate(-100%, -50%)';
        break;
      default: {
        const below = this.side === 'bottom';
        top = below ? r.bottom + gap : r.top - gap;
        let x = '-50%';
        if (align === 'start') { left = r.left; x = '0'; }
        else if (align === 'end') { left = r.right; x = '-100%'; }
        transform = `translate(${x}, ${below ? '0' : '-100%'})`;
      }
    }
    const s = this._bubble.style;
    s.left = '0px';
    s.top = '0px';
    s.right = 'auto';
    s.bottom = 'auto';
    s.transform = 'none';
    // Inside a window `fixed` counts from the window (its blur makes it so), not
    // from the viewport the trigger was measured against.
    const origin = this._bubble.getBoundingClientRect();
    left -= origin.left;
    top -= origin.top;
    s.left = `${left}px`;
    s.top = `${top}px`;
    s.transform = transform;
    if (this.side === 'left' || this.side === 'right') return;
    const edge = 8;
    const b = this._bubble.getBoundingClientRect();
    const room = document.documentElement.clientWidth - edge;
    const shift = Math.max(edge - b.left, Math.min(0, room - b.right));
    if (shift) s.left = `${left + shift}px`;
  }

  _clearTimer() {
    if (this._timer) { clearTimeout(this._timer); this._timer = null; }
  }

  _show() {
    this._clearTimer();
    // Measured before the delay: a plain hover shows the bubble through CSS at once.
    if (this.hasAttribute('fixed') && this._wrap) this._placeFixed();
    this._timer = setTimeout(() => {
      if (this._wrap) this._wrap.classList.add('show');
    }, this.delay);
  }

  _hide() {
    this._clearTimer();
    if (this._wrap) this._wrap.classList.remove('show');
  }

  _onEnter() { this._show(); }
  _onLeave() { this._hide(); }
  _onFocusIn() { this._show(); }
  _onFocusOut() { this._hide(); }
}

customElements.define('tf-tooltip', TfTooltip);
export { TfTooltip };
