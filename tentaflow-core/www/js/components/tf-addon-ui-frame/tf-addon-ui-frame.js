// =============================================================================
// File: tf-addon-ui-frame.js
// Description: <tf-addon-ui-frame> - renders a sandboxed iframe for an addon
//              UI bundle. Sandbox is locked to allow-scripts only (no popups,
//              no same-origin). On load, posts a `ui.init` event into the
//              iframe carrying permissions + theme so the addon bundle can
//              wire its UI before any user interaction. Cleanup releases the
//              owned blob URL (if any) on disconnect.
// Example:
//   <tf-addon-ui-frame addon-id="tentavision" component-id="dashboard"
//                      src-url="blob:..." permissions="alias.read,camera.read">
//   </tf-addon-ui-frame>
// =============================================================================

import { I18n } from '/js/i18n.js';

class TfAddonUiFrame extends HTMLElement {
  static get observedAttributes() {
    return ['src-url', 'permissions'];
  }

  constructor() {
    super();
    this._shadow = this.attachShadow({ mode: 'open' });
    this._iframe = null;
    this._statusEl = null;
    // Tracks the most recent blob: URL we loaded into the iframe so we can
    // revoke it on attribute swap OR on disconnect - even when the element is
    // removed directly via DOM (`element.remove()`) without going through the
    // host harness `unmount()` path.
    this._currentBlobUrl = null;
    this._onLoad = this._onLoad.bind(this);
    this._onError = this._onError.bind(this);
  }

  connectedCallback() {
    if (!this._iframe) this._build();
    this._applySrc();
  }

  disconnectedCallback() {
    if (this._iframe) {
      this._iframe.removeEventListener('load', this._onLoad);
      this._iframe.removeEventListener('error', this._onError);
    }
    this._revokeCurrentBlob();
  }

  attributeChangedCallback(name, oldValue, newValue) {
    if (!this._iframe) return;
    if (name === 'src-url') {
      // If old value was a blob URL we own, revoke before swap to avoid leak.
      if (oldValue && oldValue.startsWith('blob:') && oldValue !== newValue) {
        try { URL.revokeObjectURL(oldValue); } catch (_) { /* noop */ }
        if (this._currentBlobUrl === oldValue) this._currentBlobUrl = null;
      }
      this._applySrc();
    }
  }

  _revokeCurrentBlob() {
    if (this._currentBlobUrl) {
      try { URL.revokeObjectURL(this._currentBlobUrl); } catch (_) { /* noop */ }
      this._currentBlobUrl = null;
    }
  }

  // Exposed for the host harness to register the inner iframe in its
  // event.source → addon registry.
  get iframe() { return this._iframe; }

  _build() {
    const style = document.createElement('style');
    style.textContent = `
      :host { display: block; position: relative; width: 100%; height: 100%; min-height: 240px; }
      .tf-addon-frame-shell {
        position: absolute; inset: 0;
        border: 1px solid var(--tf-border, #2a2f3a);
        border-radius: 8px;
        overflow: hidden;
        background: var(--tf-surface, #161a22);
      }
      iframe {
        width: 100%; height: 100%; border: 0; display: block; background: #fff;
      }
      .tf-addon-frame-status {
        position: absolute; left: 50%; top: 50%;
        transform: translate(-50%, -50%);
        color: var(--tf-text-2, #b6bcc7);
        font-size: 12px;
        font-family: var(--tf-font-ui, system-ui), sans-serif;
        pointer-events: none;
      }
      .tf-addon-frame-status[hidden] { display: none; }
      .tf-addon-frame-status[data-kind="error"] { color: #ff6b6b; }
    `;
    const shell = document.createElement('div');
    shell.className = 'tf-addon-frame-shell';

    const iframe = document.createElement('iframe');
    // Hard-coded sandbox per F1c-P0 Q1 decision (Minimal). Any expansion of
    // this list (e.g. adding allow-popups) MUST go through a design review:
    // allow-same-origin in particular would break the isolation guarantee
    // the bridge relies on.
    iframe.setAttribute('sandbox', 'allow-scripts');
    iframe.setAttribute('referrerpolicy', 'no-referrer');
    iframe.setAttribute('loading', 'eager');
    iframe.setAttribute('title', I18n.t('components.addon_frame_title', { addon: this.getAttribute('addon-id') || I18n.t('common.unknown') }));
    iframe.addEventListener('load', this._onLoad);
    iframe.addEventListener('error', this._onError);

    const status = document.createElement('div');
    status.className = 'tf-addon-frame-status';
    status.textContent = I18n.t('components.addon_frame_loading');

    shell.appendChild(iframe);
    shell.appendChild(status);
    this._shadow.appendChild(style);
    this._shadow.appendChild(shell);

    this._iframe = iframe;
    this._statusEl = status;
  }

  _applySrc() {
    const src = this.getAttribute('src-url') || '';
    if (!src) {
      this._showStatus(I18n.t('components.addon_frame_no_source'), 'error');
      return;
    }
    if (this._iframe.src !== src) {
      this._showStatus(I18n.t('components.addon_frame_loading'), 'info');
      this._iframe.src = src;
      if (src.startsWith('blob:')) {
        this._currentBlobUrl = src;
      } else {
        this._currentBlobUrl = null;
      }
    }
  }

  _onLoad() {
    this._hideStatus();
    const permissions = (this.getAttribute('permissions') || '')
      .split(',')
      .map((s) => s.trim())
      .filter(Boolean);
    const theme = document.documentElement.dataset.theme || 'dark';
    // Send init event so the addon can render against the correct theme +
    // know which capabilities are available before issuing requests.
    try {
      this._iframe.contentWindow?.postMessage({
        kind: 'event',
        id: null,
        topic: 'ui.init',
        payload: { permissions, theme },
      }, '*');
    } catch (err) {
      console.warn('[tf-addon-ui-frame] ui.init postMessage failed:', err);
    }
    this.dispatchEvent(new CustomEvent('tf-addon-ui-ready', {
      bubbles: true,
      detail: {
        addonId: this.getAttribute('addon-id'),
        componentId: this.getAttribute('component-id'),
      },
    }));
  }

  _onError() {
    this._showStatus(I18n.t('components.addon_frame_load_error'), 'error');
  }

  _showStatus(text, kind) {
    if (!this._statusEl) return;
    this._statusEl.textContent = text;
    this._statusEl.dataset.kind = kind || 'info';
    this._statusEl.hidden = false;
  }

  _hideStatus() {
    if (this._statusEl) this._statusEl.hidden = true;
  }
}

customElements.define('tf-addon-ui-frame', TfAddonUiFrame);
export { TfAddonUiFrame };
