// =============================================================================
// File: js/components/tf-tile.js
// Description: The icon of an application or of a thing on a coloured plate:
//              beside the title of a screen, at the head of a card, above an
//              empty state. Decorative - the name stands beside it.
// Attributes:  icon - sprite id without `i-`; size - sm | lg (md without it);
//              variant - soft (a tint instead of the family gradient);
//              tone - success | warning | danger | info | accent (soft only).
// Example:     <tf-tile icon="database"></tf-tile>
// =============================================================================

class TfTile extends HTMLElement {
  static get observedAttributes() { return ['icon']; }

  connectedCallback() {
    this.setAttribute('aria-hidden', 'true');
    this._draw();
  }

  attributeChangedCallback() { if (this.isConnected) this._draw(); }

  _draw() {
    const icon = (this.getAttribute('icon') || '').replace(/[^a-z0-9-]/gi, '');
    this.innerHTML = icon
      ? `<svg fill="none" stroke="currentColor" stroke-width="1.75" stroke-linecap="round" stroke-linejoin="round"><use href="#i-${icon}"/></svg>`
      : '';
  }
}

customElements.define('tf-tile', TfTile);
export { TfTile };
