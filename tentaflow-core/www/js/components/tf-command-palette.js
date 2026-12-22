// =============================================================================
// File: tf-command-palette.js
// Description: <tf-command-palette> - the dashboard's command palette. Mod+K
//              (Cmd on macOS, Ctrl elsewhere) opens it on every screen; it
//              lists the sections of the providers registered in
//              lib/palette-registry.js (local hits at once, async sections
//              below with a loading state). ARIA: a modal dialog holding a
//              combobox that owns a grouped listbox; result counts are
//              announced through a polite live region. Focus returns to the
//              element that had it before opening. Light DOM; one instance
//              is mounted by the shell (app.js).
// Example:
//   <tf-command-palette></tf-command-palette>
//   TfCommandPalette.open();
// =============================================================================

import { I18n } from '/js/i18n.js';
import { isMacPlatform } from '/js/utils.js';
import { deepActiveElement, focusReturnOf, reachable, topBlocker } from './overlay-stack.js';
import { PaletteSearch, subscribePaletteProviders } from '/js/lib/palette-registry.js';

const ANNOUNCE_DELAY_MS = 250;
const CLOSE_ANIMATION_MS = 200;

let instanceSeq = 0;

/// True for the palette chord: Mod+K with no other modifier. The letter comes
/// from `code` (layout-independent); Ctrl+Alt (AltGr on Windows) never counts.
export function isPaletteChord(e, mac = isMacPlatform()) {
  const mod = mac ? e.metaKey : e.ctrlKey;
  const foreign = mac ? e.ctrlKey : e.metaKey;
  if (!mod || foreign || e.altKey || e.shiftKey) return false;
  if (e.code) return e.code === 'KeyK';
  return typeof e.key === 'string' && e.key.toLowerCase() === 'k';
}


function esc(s) {
  return String(s ?? '')
    .replace(/&/g, '&amp;')
    .replace(/</g, '&lt;')
    .replace(/>/g, '&gt;')
    .replace(/"/g, '&quot;');
}

class TfCommandPalette extends HTMLElement {
  constructor() {
    super();
    this._uid = `tf-cmd-${++instanceSeq}`;
    this._built = false;
    this._visible = false;
    this._search = null;
    // Flat list of rendered options: { key, run, el }.
    this._options = [];
    this._activeKey = null;
    this._returnFocus = null;
    this._closeTimer = null;
    this._announceTimer = null;
    this._lastAnnouncement = '';
    this._unsubscribe = null;
    this._onGlobalKey = this._onGlobalKey.bind(this);
    this._onInputKey = this._onInputKey.bind(this);
    this._onInput = this._onInput.bind(this);
    this._onProvidersChanged = this._onProvidersChanged.bind(this);
    this._onFocusIn = this._onFocusIn.bind(this);
  }

  connectedCallback() {
    if (!this._built) this._build();
    // Capture on window: the platform owns Mod+K, so a screen that stops
    // keydown propagation (an editor) cannot swallow it.
    window.addEventListener('keydown', this._onGlobalKey, true);
    this._unsubscribe = subscribePaletteProviders(this._onProvidersChanged);
  }

  disconnectedCallback() {
    window.removeEventListener('keydown', this._onGlobalKey, true);
    this._unsubscribe?.();
    this._unsubscribe = null;
    if (this._visible) this.close({ restoreFocus: false });
  }

  static open() {
    document.querySelector('tf-command-palette')?.open();
  }

  static close() {
    document.querySelector('tf-command-palette')?.close();
  }

  get isOpen() {
    return this._visible;
  }

  _build() {
    this._built = true;
    const listId = `${this._uid}-list`;
    this.innerHTML = `
      <div class="tf-cmd-backdrop" hidden>
        <div class="tf-cmd-palette" role="dialog" aria-modal="true">
          <div class="tf-cmd-search">
            <svg width="16" height="16" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" aria-hidden="true">
              <circle cx="7" cy="7" r="4.5"/><path d="M11 11l3 3"/>
            </svg>
            <input type="text" role="combobox" aria-expanded="true" aria-autocomplete="list"
              aria-controls="${listId}" autocomplete="off" spellcheck="false" />
          </div>
          <div class="tf-cmd-results" role="listbox" id="${listId}"></div>
          <div class="tf-cmd-footer" aria-hidden="true"></div>
          <div class="tf-cmd-live" role="status" aria-live="polite" aria-atomic="true"></div>
        </div>
      </div>`;
    this._backdrop = this.querySelector('.tf-cmd-backdrop');
    this._dialog = this.querySelector('.tf-cmd-palette');
    this._input = this.querySelector('input');
    this._list = this.querySelector('.tf-cmd-results');
    this._footer = this.querySelector('.tf-cmd-footer');
    this._live = this.querySelector('.tf-cmd-live');

    this._input.addEventListener('input', this._onInput);
    this._input.addEventListener('keydown', this._onInputKey);
    // Keys typed in the palette never reach the screen under it (a panel's
    // own chords, a modal's Escape).
    this._backdrop.addEventListener('keydown', (e) => e.stopPropagation());
    this._backdrop.addEventListener('mousedown', (e) => {
      if (e.target === this._backdrop) {
        this.close();
        return;
      }
      // The input keeps focus: the listbox is driven by aria-activedescendant.
      e.preventDefault();
    });
    // An option is found by its element, never by a key read back from the
    // DOM: keys join their parts with U+0000, which the HTML parser turns into
    // U+FFFD inside an attribute, so a key written to markup no longer equals
    // the option's own and a click would match nothing.
    this._list.addEventListener('click', (e) => {
      const option = this._optionAt(e.target);
      if (option) this._runKey(option.key);
    });
    this._list.addEventListener('mousemove', (e) => {
      const option = this._optionAt(e.target);
      if (option && option.key !== this._activeKey) this._setActive(option.key, false);
    });
  }

  _applyLabels() {
    const label = I18n.t('palette.label');
    this._dialog.setAttribute('aria-label', label);
    this._input.setAttribute('aria-label', label);
    this._input.placeholder = I18n.t('palette.placeholder');
    this._list.setAttribute('aria-label', I18n.t('palette.results_label'));
    this._footer.innerHTML = `
      <span><span class="tf-kbd">↑</span><span class="tf-kbd">↓</span> ${esc(I18n.t('palette.hint_move'))}</span>
      <span><span class="tf-kbd">Enter</span> ${esc(I18n.t('palette.hint_open'))}</span>
      <span><span class="tf-kbd">Esc</span> ${esc(I18n.t('palette.hint_close'))}</span>`;
  }

  open() {
    if (this._visible) return;
    if (!this._built) this._build();
    clearTimeout(this._closeTimer);
    this._closeTimer = null;
    this._visible = true;
    // Resolved on close: what was focused may be hidden by then.
    this._returnFocus = deepActiveElement();
    this._applyLabels();
    this._activeKey = null;
    this._lastAnnouncement = '';
    this._live.textContent = '';
    this._input.value = '';
    this._search = new PaletteSearch({ onUpdate: (sections) => this._render(sections) });
    this._backdrop.hidden = false;
    this._backdrop.classList.remove('closing');
    this._render(this._search.setQuery(''));
    this._input.focus();
    document.addEventListener('focusin', this._onFocusIn, true);
    requestAnimationFrame(() => {
      if (this._visible) this._backdrop.classList.add('open');
    });
  }

  close({ restoreFocus = true } = {}) {
    if (!this._visible) return;
    this._visible = false;
    document.removeEventListener('focusin', this._onFocusIn, true);
    this._search?.dispose();
    this._search = null;
    clearTimeout(this._announceTimer);
    this._announceTimer = null;
    this._input.removeAttribute('aria-activedescendant');
    this._backdrop.classList.remove('open');
    this._backdrop.classList.add('closing');
    this._closeTimer = setTimeout(() => {
      this._closeTimer = null;
      this._backdrop.hidden = true;
      this._backdrop.classList.remove('closing');
      this._list.innerHTML = '';
    }, CLOSE_ANIMATION_MS);
    const target = this._returnFocus && focusReturnOf(this._returnFocus);
    this._returnFocus = null;
    if (!restoreFocus) return;
    // Never back under a dialog or prompt that opened meanwhile: that one
    // owns the keyboard now.
    if (target && target.isConnected && reachable(target)) target.focus();
    else topBlocker()?._focusInto();
  }

  // Focus taken by anything outside the palette (a dialog, the update prompt)
  // ends it, or it would stay drawn above that overlay and take keys.
  _onFocusIn(e) {
    if (!this.contains(e.target)) this.close({ restoreFocus: false });
  }

  _onGlobalKey(e) {
    if (e.defaultPrevented || e.repeat || !isPaletteChord(e)) return;
    if (this._visible) {
      e.preventDefault();
      e.stopPropagation();
      this.close();
      return;
    }
    // Under a dialog, a modal window or the update prompt the keyboard is
    // theirs: navigating away from under one would leave it orphaned. One
    // left open in a hidden tab is not shown and does not block.
    if (topBlocker()) return;
    e.preventDefault();
    e.stopPropagation();
    this.open();
  }

  _onProvidersChanged() {
    if (this._visible && this._search) this._render(this._search.refresh());
  }

  _onInput() {
    if (!this._search) return;
    this._activeKey = null;
    this._render(this._search.setQuery(this._input.value));
  }

  _onInputKey(e) {
    if (e.isComposing) return;
    switch (e.key) {
      case 'ArrowDown':
        e.preventDefault();
        this._move(1);
        break;
      case 'ArrowUp':
        e.preventDefault();
        this._move(-1);
        break;
      case 'Enter':
        e.preventDefault();
        if (this._activeKey) this._runKey(this._activeKey);
        break;
      case 'Escape':
        e.preventDefault();
        this.close();
        break;
      case 'Tab':
        // The input is the dialog's only focus stop.
        e.preventDefault();
        break;
      default:
        break;
    }
  }

  _move(delta) {
    const n = this._options.length;
    if (n === 0) return;
    const at = this._options.findIndex((o) => o.key === this._activeKey);
    const next = at < 0 ? (delta > 0 ? 0 : n - 1) : (at + delta + n) % n;
    this._setActive(this._options[next].key, true);
  }

  _setActive(key, scroll) {
    this._activeKey = key;
    let activeEl = null;
    for (const option of this._options) {
      const on = option.key === key;
      option.el.classList.toggle('active', on);
      option.el.setAttribute('aria-selected', on ? 'true' : 'false');
      if (on) activeEl = option.el;
    }
    if (activeEl) {
      this._input.setAttribute('aria-activedescendant', activeEl.id);
      if (scroll) activeEl.scrollIntoView?.({ block: 'nearest' });
    } else {
      this._input.removeAttribute('aria-activedescendant');
    }
  }

  _optionAt(target) {
    const el = target?.closest?.('[role="option"]');
    return el ? this._options.find((o) => o.el === el) ?? null : null;
  }

  _runKey(key) {
    const option = this._options.find((o) => o.key === key);
    if (!option) return;
    this.close();
    try {
      Promise.resolve(option.run()).catch((e) => console.warn('[palette] command failed:', e));
    } catch (e) {
      console.warn('[palette] command failed:', e);
    }
  }

  _render(sections) {
    if (!this._visible) return;
    let html = '';
    let optionSeq = 0;
    let groupSeq = 0;
    const runs = [];
    for (const section of sections) {
      const headId = `${this._uid}-g${groupSeq++}`;
      html += `<div class="tf-cmd-section" role="group" aria-labelledby="${headId}">`;
      html += `<div class="tf-cmd-group" id="${headId}">${esc(section.label)}</div>`;
      if (section.status === 'loading' || section.status === 'error') {
        const note = section.status === 'loading' ? I18n.t('palette.loading') : I18n.t('palette.error');
        html += `<div class="tf-cmd-note tf-cmd-note--${section.status}" aria-hidden="true">${esc(note)}</div>`;
      }
      for (const item of section.items) {
        const id = `${this._uid}-o${optionSeq++}`;
        runs.push({ key: item.key, run: item.run });
        const icon = item.icon
          ? `<svg class="tf-cmd-icon" width="16" height="16" aria-hidden="true"><use href="#i-${esc(item.icon)}"/></svg>`
          : '';
        const subtitle = item.subtitle ? `<span class="tf-cmd-sub">${esc(item.subtitle)}</span>` : '';
        const shortcut = item.shortcut ? `<span class="tf-kbd" aria-hidden="true">${esc(item.shortcut)}</span>` : '';
        html += `<div class="tf-cmd-item" role="option" id="${id}" aria-selected="false">
          ${icon}<div class="tf-cmd-item-text"><span class="tf-cmd-title">${esc(item.title)}</span>${subtitle}</div>${shortcut}
        </div>`;
      }
      html += '</div>';
    }
    const loading = sections.some((s) => s.status === 'loading');
    if (runs.length === 0 && !loading) {
      html += `<div class="tf-cmd-empty">${esc(I18n.t('palette.empty'))}</div>`;
    }
    this._list.innerHTML = html;
    const optionEls = this._list.querySelectorAll('[role="option"]');
    this._options = runs.map((r, i) => ({ key: r.key, run: r.run, el: optionEls[i] }));
    // The highlight stays on the same entry when an async section arrives.
    const keep = this._options.some((o) => o.key === this._activeKey) ? this._activeKey : this._options[0]?.key ?? null;
    this._setActive(keep, false);
    this._scheduleAnnouncement(runs.length, loading);
  }

  _scheduleAnnouncement(count, loading) {
    clearTimeout(this._announceTimer);
    this._announceTimer = setTimeout(() => {
      this._announceTimer = null;
      if (!this._visible) return;
      let message;
      if (count > 0) message = I18n.t('palette.results_count', { n: count });
      else message = loading ? I18n.t('palette.loading') : I18n.t('palette.empty');
      if (message === this._lastAnnouncement) return;
      this._lastAnnouncement = message;
      this._live.textContent = message;
    }, ANNOUNCE_DELAY_MS);
  }
}

customElements.define('tf-command-palette', TfCommandPalette);
export { TfCommandPalette };
