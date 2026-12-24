// =============================================================================
// File: js/components/tf-dictation.js
// Description: <tf-dictation> - the bar a person sees while speaking instead of
//              typing: the microphone (pause / resume) with its level ring, the
//              state and the time, the waveform, and what can be done. It only
//              draws and reports presses; recording and recognizing belong to
//              the screen (a note, a message, a form field).
// Attributes:  variant - bar (default: with "undo sentence", the spoken commands
//              and the note that nothing is stored) | field (one row under or
//              inside a text field: microphone, wave, time, stop).
// Properties:  commands - [{ name, label }] the spoken commands to show.
// Method:      draw({ state, elapsedMs, level, wave, canUndo, command }) - state
//              is starting | listening | recognizing | command | paused | denied;
//              `level` 0..1, `wave` an array of 0..1, `command` the name just
//              recognized. Called as often as the sound changes: each write
//              happens only when a value changed.
// Events:      dictation-pause (pause or resume), dictation-stop,
//              dictation-undo, dictation-retry.
// Example:     <tf-dictation variant="field"></tf-dictation>
//              bar.draw({ state: 'listening', elapsedMs: 4200, level: .4, wave });
// =============================================================================

import { I18n } from '/js/i18n.js';
import './tf-button.js';
import './tf-chip.js';

const t = (key) => I18n.t(`sdk_runtime.rich_editor_dictation${key ? `_${key}` : ''}`);
const STATES = new Set(['starting', 'listening', 'recognizing', 'command', 'paused', 'denied']);
const WAVE_HEIGHT = 32;

const el = (tag, className, text) => {
  const node = document.createElement(tag);
  node.className = className;
  if (text !== undefined) node.textContent = text;
  return node;
};

function mmss(ms) {
  const sec = Math.floor((ms || 0) / 1000);
  return `${String(Math.floor(sec / 60)).padStart(2, '0')}:${String(sec % 60).padStart(2, '0')}`;
}

class TfDictation extends HTMLElement {
  constructor() {
    super();
    this._commands = [];
    // A press on the bar must not take the caret out of the text.
    this.addEventListener('mousedown', (event) => event.preventDefault());
  }

  get commands() { return this._commands; }
  set commands(list) {
    this._commands = Array.isArray(list) ? list : [];
    if (this._main) this._drawHints();
  }

  connectedCallback() {
    if (this._main) return;
    if (Object.prototype.hasOwnProperty.call(this, 'commands')) { const list = this.commands; delete this.commands; this._commands = list; }
    this._build();
  }

  _button(variant, icon, label, name, { text = true, size = 'sm' } = {}) {
    const b = document.createElement('tf-button');
    b.setAttribute('variant', variant);
    b.setAttribute('size', size);
    if (icon) b.setAttribute('icon', icon);
    b.setAttribute('aria-label', label);
    b.setAttribute('title', label);
    if (text) b.textContent = label;
    b.addEventListener('click', () => this.dispatchEvent(new CustomEvent(`dictation-${name}`, { bubbles: true })));
    return b;
  }

  _build() {
    const field = this.getAttribute('variant') === 'field';
    this.setAttribute('role', 'region');
    this.setAttribute('aria-label', t(''));
    this._main = el('div', 'tf-dictation__main');
    this._mic = this._button('primary', 'mic', t('pause'), 'pause', { text: false, size: field ? 'sm' : 'md' });
    this._mic.classList.add('tf-dictation__mic');
    this._ring = el('span', 'tf-dictation__ring');
    this._ring.setAttribute('aria-hidden', 'true');
    const wrap = el('span', 'tf-dictation__micwrap');
    wrap.append(this._ring, this._mic);
    const status = el('div', 'tf-dictation__status');
    status.setAttribute('role', 'status');
    this._state = el('b', '');
    this._time = el('span', 'tf-dictation__time');
    status.append(this._state, this._time);
    this._wave = el('canvas', 'tf-dictation__wave');
    this._wave.setAttribute('aria-hidden', 'true');
    this._wave.height = WAVE_HEIGHT;
    const acts = el('div', 'tf-dictation__acts');
    this._undo = field ? null : this._button('ghost', 'undo', t('undo'), 'undo');
    this._pause = this._button(field ? 'ghost' : 'secondary', 'pause', t('pause'), 'pause', { text: !field });
    this._stop = this._button(field ? 'secondary' : 'primary', 'stop', t('stop'), 'stop', { text: true });
    this._stop.setAttribute('aria-keyshortcuts', 'Escape');
    this._stop.setAttribute('title', `${t('stop')} (Esc)`);
    acts.append(...[this._undo, this._pause, this._stop].filter(Boolean));
    this._main.append(wrap, status, this._wave, acts);

    const denied = el('div', 'tf-dictation__denied');
    denied.setAttribute('role', 'alert');
    const deniedIcon = el('span', 'tf-dictation__deniedicon');
    deniedIcon.innerHTML = '<svg width="18" height="18" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><use href="#i-mic-off"/></svg>';
    const words = el('div', 'tf-dictation__deniedtext');
    words.append(el('b', '', t('denied')), el('span', '', t('denied_hint')));
    const out = el('div', 'tf-dictation__acts');
    out.append(this._button('ghost', null, t('close'), 'stop'), this._button('primary', 'refresh', t('retry'), 'retry'));
    denied.append(deniedIcon, words, out);

    this._hints = field ? null : el('div', 'tf-dictation__hints');
    this.replaceChildren(...[this._main, this._hints, denied].filter(Boolean));
    this._drawHints();
    this.draw(this._last ?? { state: 'starting' });
  }

  _drawHints() {
    if (!this._hints) return;
    this._chips = {};
    const chips = this._commands.map(({ name, label }) => {
      const chip = document.createElement('tf-chip');
      chip.setAttribute('variant', 'outline');
      chip.setAttribute('status', 'neutral');
      chip.setAttribute('label', label);
      this._chips[name] = chip;
      return chip;
    });
    const safe = document.createElement('tf-chip');
    safe.className = 'tf-dictation__private';
    safe.setAttribute('variant', 'outline');
    safe.setAttribute('status', 'accent');
    safe.setAttribute('icon', 'lock');
    safe.setAttribute('label', t('private'));
    safe.setAttribute('title', t('private_hint'));
    this._hints.replaceChildren(...(chips.length ? [el('span', 'tf-dictation__say', t('say')), ...chips] : []), safe);
  }

  draw(now) {
    this._last = now;
    if (!this._main) return;
    const state = STATES.has(now.state) ? now.state : 'listening';
    if (this.dataset.state !== state) this.dataset.state = state;
    if (state === 'denied') return;
    const label = t(state);
    if (this._state.textContent !== label) this._state.textContent = label;
    const time = mmss(now.elapsedMs);
    if (this._time.textContent !== time) this._time.textContent = time;
    const paused = state === 'paused';
    const pause = t(paused ? 'resume' : 'pause');
    if (this._pause.getAttribute('title') !== pause) {
      for (const b of [this._pause, this._mic]) { b.setAttribute('aria-label', pause); b.setAttribute('title', pause); }
      this._pause.setAttribute('icon', paused ? 'play' : 'pause');
      if (this._pause.textContent.trim()) this._pause.textContent = pause;
    }
    if (this._undo && this._undo.hasAttribute('disabled') === !!now.canUndo) this._undo.toggleAttribute('disabled', !now.canUndo);
    for (const [name, chip] of Object.entries(this._chips ?? {})) {
      const hit = state === 'command' && now.command === name;
      if (chip.hasAttribute('data-hit') === hit) continue;
      chip.toggleAttribute('data-hit', hit);
      chip.setAttribute('status', hit ? 'ok' : 'neutral');
      if (hit) chip.setAttribute('icon', 'check'); else chip.removeAttribute('icon');
    }
    const level = now.level || 0;
    this._ring.style.transform = `scale(${(1 + level * 0.22).toFixed(3)})`;
    this._ring.style.opacity = paused ? '0' : String(0.25 + level * 0.55);
    this._drawWave(now.wave ?? [], paused);
  }

  _drawWave(levels, paused) {
    const canvas = this._wave;
    const ratio = globalThis.devicePixelRatio || 1;
    const width = Math.round(canvas.clientWidth * ratio);
    if (!width || !levels.length) return;
    if (canvas.width !== width) canvas.width = width;
    const height = Math.round(canvas.clientHeight * ratio);
    if (canvas.height !== height) canvas.height = height;
    const ctx = canvas.getContext('2d');
    if (!ctx) return;
    ctx.clearRect(0, 0, width, height);
    ctx.fillStyle = getComputedStyle(canvas).color;
    ctx.globalAlpha = paused ? 0.35 : 0.9;
    // Bars keep their thickness: where there is less room, only the latest part
    // of the sound is shown.
    const step = Math.max(5 * ratio, width / levels.length);
    const shown = levels.slice(-Math.floor(width / step));
    const bar = 3 * ratio;
    const start = width - shown.length * step;
    shown.forEach((value, i) => {
      const h = Math.max(bar, value * (height - 4 * ratio));
      ctx.beginPath();
      ctx.roundRect(start + i * step, (height - h) / 2, bar, h, bar / 2);
      ctx.fill();
    });
  }
}

customElements.define('tf-dictation', TfDictation);
export { TfDictation };
