// =============================================================================
// File: js/components/tf-chat-bubble.js
// Description: One message of a conversation, with the look of the Chat screen:
//              the question in a bubble on the right, the answer as plain text
//              on the left. Styles: css/controls.css. Light DOM, no Shadow DOM.
// Example: <tf-chat-bubble role="assistant" sender="GPT" time="14:30">Hello</tf-chat-bubble>
// =============================================================================

import { I18n } from '/js/i18n.js';
import { escapeAttr } from '/js/utils.js';

function sprite(id) {
  return `<svg class="icon" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><use href="#i-${id}"/></svg>`;
}

/** `Anna Kowalska` -> `AK`, `Ty` -> `T`. */
function initials(name) {
  return name.trim().split(/\s+/).slice(0, 2).map((word) => word.charAt(0).toUpperCase()).join('') || 'U';
}

class TfChatBubble extends HTMLElement {
  static get observedAttributes() {
    return ['role', 'sender', 'time', 'model', 'streaming', 'status'];
  }

  constructor() {
    super();
    this._built = false;
    this._slotContent = '';
  }

  connectedCallback() {
    if (!this._built) {
      if (!this._slotContent) this._slotContent = this.innerHTML;
      this._build();
    }
  }

  attributeChangedCallback() {
    if (this._built) this._build();
  }

  _build() {
    const role = this.getAttribute('role') || 'assistant';
    const sender = this.getAttribute('sender') || '';
    const time = this.getAttribute('time') || '';
    const model = this.getAttribute('model') || '';
    const streaming = this.hasAttribute('streaming');
    const isUser = role === 'user';

    const cls = isUser ? 'user' : 'assistant';

    const avatar = isUser
      ? `<div class="avatar user" aria-hidden="true">${this._esc(initials(sender))}</div>`
      : `<div class="avatar assistant" aria-hidden="true">${sprite('sparkles')}</div>`;

    const who = isUser ? sender : (model || sender);
    const meta = `<div class="bubble-meta">${[who, time].filter(Boolean).map((part) => `<span>${this._esc(part)}</span>`).join('<span>·</span>')}</div>`;

    const streamCaret = streaming && !isUser
      ? '<span class="streaming-caret"></span>'
      : '';

    const actions = isUser
      ? `<div class="msg-actions">
          <button type="button" class="msg-act" data-act="copy" title="${escapeAttr(I18n.t('common.copy'))}">${sprite('copy')}</button>
        </div>`
      : `<div class="msg-actions">
          <button type="button" class="msg-act" data-act="copy" title="${escapeAttr(I18n.t('common.copy'))}">${sprite('copy')}</button>
          <button type="button" class="msg-act" data-act="regenerate" title="${escapeAttr(I18n.t('common.regenerate'))}">${sprite('refresh')}</button>
        </div>`;

    // Live status of the answer being generated ("narzędzie · search_web",
    // "Odpalam 3 agentów"). Sits above the text and disappears with the
    // `status` attribute when the turn settles - a reader watching a slow
    // local model otherwise sees a blank bubble and cannot tell work from hang.
    const status = this.getAttribute('status') || '';
    const statusRow = status && !isUser
      ? `<div class="bubble-status" role="status" aria-live="polite">
          <span class="bubble-status-dot"></span>
          <span class="bubble-status-text">${this._esc(status)}</span>
        </div>`
      : '';

    const text = `
      <div class="bubble-wrap">
        ${meta}
        ${statusRow}
        <div class="bubble">${this._slotContent}${streamCaret}</div>
        ${isUser ? '' : actions}
      </div>`;

    const inner = isUser
      ? `${actions}${text}${avatar}`
      : `${avatar}${text}`;

    this.innerHTML = `<div class="msg-row ${cls}">${inner}</div>`;
    this._built = true;

    this.querySelector('.msg-actions')?.addEventListener('click', (e) => {
      const btn = e.target.closest('.msg-act');
      if (!btn) return;
      const act = btn.dataset.act;
      this.dispatchEvent(new CustomEvent('action', {
        bubbles: true,
        detail: { type: act },
      }));
    });
  }

  // Update slot content without full attribute change
  setContent(html) {
    this._slotContent = html;
    if (this._built) this._build();
  }

  _esc(str) {
    if (!str) return '';
    const d = document.createElement('div');
    d.textContent = str;
    return d.innerHTML;
  }
}

customElements.define('tf-chat-bubble', TfChatBubble);
export { TfChatBubble };
