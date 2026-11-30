// =============================================================================
// File: tf-contrib-tag.js
// Description: <tf-contrib-tag addon="crm"> - cross-addon attribution tag
//              with color-coded label per addon domain. Light DOM.
// Example: <tf-contrib-tag addon="calendar"></tf-contrib-tag>
// =============================================================================

// CRM and AI are names, not words; the rest is worded per language at render time.
import { I18n } from '/js/i18n.js';

const ADDON_NAMES = { crm: 'CRM', ai: 'AI' };
const ADDON_LABEL_KEYS = {
  calendar: 'components.contrib_calendar',
  contacts: 'components.contrib_contacts',
  billing: 'components.contrib_billing',
  activity: 'components.contrib_activity',
  documents: 'components.contrib_documents',
};

class TfContribTag extends HTMLElement {
  static get observedAttributes() {
    return ['addon'];
  }

  constructor() {
    super();
    this._el = null;
  }

  connectedCallback() {
    if (!this._el) this._build();
    this._update();
  }

  attributeChangedCallback() {
    if (this._el) this._update();
  }

  _build() {
    this.innerHTML = '';
    const el = document.createElement('span');
    el.className = 'tf-contrib-tag';
    this.appendChild(el);
    this._el = el;
  }

  _update() {
    const addon = (this.getAttribute('addon') || '').toLowerCase();
    this._el.className = `tf-contrib-tag ${addon}`;
    this._el.textContent = ADDON_NAMES[addon]
      || (ADDON_LABEL_KEYS[addon] ? I18n.t(ADDON_LABEL_KEYS[addon]) : addon);
  }
}

customElements.define('tf-contrib-tag', TfContribTag);
export { TfContribTag };
