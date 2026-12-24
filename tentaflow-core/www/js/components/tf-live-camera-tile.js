// =============================================================================
// Plik: tf-live-camera-tile.js
// Opis: Komponent <tf-live-camera-tile camera-id ttl-secs [label] [height-px]>
//       - kafelek live podgladu z kamery. Co (ttl_secs / 2) sekund odswieza
//       atrybut `src` w wewnetrznym <img> przez nowy signed URL (frame_url)
//       pobierany binarnym dispatchem `cameraFrameUrlRequest` bezposrednio
//       z core (zero round-tripa do WASM addona). Cleanup timera w
//       disconnectedCallback gwarantuje brak wyciekow gdy panel jest
//       re-renderowany.
// Przyklad: <tf-live-camera-tile camera-id="550e8400-e29b-41d4-a716-446655440000"
//             ttl-secs="30"></tf-live-camera-tile>
// =============================================================================

import { ApiBinary } from '/js/protocol/api-binary-shim.js';
import { I18n } from '/js/i18n.js';
import { serverText } from '/js/protocol/server-words.js';

// Bezpieczne granice (zgodne z FRAME_URL_TTL_MIN/MAX w hoscie).
const TTL_MIN = 5;
const TTL_MAX = 300;
const TTL_DEFAULT = 30;

// Po bledzie cofamy sie do wolniejszego backoffu: ttl * 2 sekund - zeby nie
// hammerowac brokenowanego addonu petlas zadania.
const ERROR_BACKOFF_MULT = 2;

class TfLiveCameraTile extends HTMLElement {
  static get observedAttributes() {
    return ['camera-id', 'ttl-secs', 'label', 'height-px'];
  }

  constructor() {
    super();
    this._img = null;
    this._labelEl = null;
    this._errorEl = null;
    this._timer = null;
    this._fetching = false;
    this._disposed = false;
  }

  connectedCallback() {
    // Reset disposed flag - element moze byc detached+reattached (np. przy
    // przelaczaniu tabow, layout reuse). Bez tego _scheduleRefresh() nigdy
    // nie ruszy po powrocie do DOM.
    this._disposed = false;
    if (!this._img) this._build();
    this._update();
    this._scheduleRefresh(0);
  }

  disconnectedCallback() {
    this._disposed = true;
    this._stopTimer();
  }

  attributeChangedCallback(name) {
    if (!this._img) return;
    if (name === 'camera-id' || name === 'ttl-secs') {
      this._stopTimer();
      this._scheduleRefresh(0);
    }
    this._update();
  }

  _build() {
    this.classList.add('tf-live-camera-tile');
    this._labelEl = document.createElement('div');
    this._labelEl.className = 'tf-live-camera-label';

    this._img = document.createElement('img');
    this._img.className = 'tf-live-camera-img';
    this._img.alt = I18n.t('video_stream.live_preview_alt');

    this._errorEl = document.createElement('div');
    this._errorEl.className = 'tf-live-camera-error';
    this._errorEl.hidden = true;
    this._errorEl.textContent = I18n.t('video_stream.camera_no_preview');

    this.appendChild(this._labelEl);
    this.appendChild(this._img);
    this.appendChild(this._errorEl);
  }

  _update() {
    const label = this.getAttribute('label') ?? '';
    if (label) {
      this._labelEl.textContent = label;
      this._labelEl.hidden = false;
    } else {
      this._labelEl.textContent = '';
      this._labelEl.hidden = true;
    }
    const height = this.getAttribute('height-px');
    if (height && Number.isFinite(Number(height)) && Number(height) > 0) {
      this.style.height = `${Number(height)}px`;
    } else {
      this.style.removeProperty('height');
    }
  }

  _ttlSecs() {
    const raw = Number(this.getAttribute('ttl-secs'));
    if (!Number.isFinite(raw) || raw <= 0) return TTL_DEFAULT;
    if (raw < TTL_MIN) return TTL_MIN;
    if (raw > TTL_MAX) return TTL_MAX;
    return Math.floor(raw);
  }

  _stopTimer() {
    if (this._timer != null) {
      clearTimeout(this._timer);
      this._timer = null;
    }
  }

  _scheduleRefresh(delayMs) {
    this._stopTimer();
    if (this._disposed) return;
    this._timer = setTimeout(() => this._refresh(), Math.max(0, delayMs));
  }

  async _refresh() {
    if (this._disposed || this._fetching) return;
    const cameraId = this.getAttribute('camera-id') ?? '';
    const ttl = this._ttlSecs();
    if (!cameraId) {
      this._showError(I18n.t('video_stream.missing_camera_id'));
      return;
    }
    this._fetching = true;
    try {
      const res = await ApiBinary.one('cameraFrameUrlRequest', {
        cameraId,
        ttlSecs: ttl,
      });
      const url = String(res?.signedUrl ?? '').trim();
      if (!url) throw new Error('empty signedUrl');
      this._applyUrl(url);
      this._scheduleRefresh((ttl * 1000) / 2);
    } catch (e) {
      const message = serverText(e);
      const code = e?.code;
      console.warn('[tf-live-camera-tile] frame_url fetch failed:', code, message);
      // Camera dopiero startuje albo nie ma jeszcze klatki w LRU - pipeline
      // produkuje pierwszą klatkę w ciągu setek ms. Retry 1.5 s zamiast
      // wolnego ttl*2 backoffu który by zatrzymał refresh na minutę.
      // ProtocolErrorCode::NotFound = 9 (z tentaflow-protocol/src/message_body.rs).
      const startingState =
        code === 9 || /no_frame_available|not[_ ]found|404/i.test(message);
      if (startingState) {
        this._showError(I18n.t('video_stream.camera_connecting'));
        this._scheduleRefresh(1500);
      } else {
        this._showError(I18n.t('video_stream.camera_no_preview'));
        // Wolniejszy backoff dla prawdziwych błędów (permission, rate limit,
        // db down) żeby nie spamować WS.
        this._scheduleRefresh((ttl * 1000) * ERROR_BACKOFF_MULT);
      }
    } finally {
      this._fetching = false;
    }
  }

  _applyUrl(url) {
    if (!url || !this._img) return;
    // URL jest signed (HMAC); same-origin path /frames/<ref>?token=... - nie
    // walidujemy schematu dalej, host go wystawil.
    this._img.src = url;
    this._img.hidden = false;
    if (this._errorEl) this._errorEl.hidden = true;
  }

  _showError(text) {
    if (this._img) {
      this._img.removeAttribute('src');
      this._img.hidden = true;
    }
    if (this._errorEl) {
      if (typeof text === 'string' && text.length > 0) {
        this._errorEl.textContent = text;
      }
      this._errorEl.hidden = false;
    }
  }
}

if (!customElements.get('tf-live-camera-tile')) {
  customElements.define('tf-live-camera-tile', TfLiveCameraTile);
}

export { TfLiveCameraTile };
