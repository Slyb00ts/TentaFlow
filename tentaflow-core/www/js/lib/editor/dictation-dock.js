// =============================================================================
// File: lib/editor/dictation-dock.js
// Purpose: The dictation dock of the rich note editor (N03): a floating bar
//          over the bottom of the note (on a phone, a bar above the keyboard)
//          with the microphone (pause / resume) and its level ring, state and
//          time, the waveform, "undo sentence", "pause" and "stop", the
//          spoken commands (the one just recognized lit) and, when the
//          browser refused the microphone, how to get out of it. It only
//          draws a DictationSession; the session does the work.
// Example: const dock = new DictationDock({ t, onPause, onStop, onUndo, onRetry });
//          host.append(dock.element);  dock.render(session);  dock.hide();
// =============================================================================

import '/js/components/tf-button.js';
import '/js/components/tf-chip.js';
import { WAVE_BARS } from './dictation.js';

const HINTS = ['newline', 'paragraph', 'heading', 'list', 'stop'];
const STATE_KEYS = {
  starting: 'rich_editor_dictation_starting',
  listening: 'rich_editor_dictation_listening',
  recognizing: 'rich_editor_dictation_recognizing',
  command: 'rich_editor_dictation_command',
  paused: 'rich_editor_dictation_paused',
};

function button(variant, icon, label, { text = true, size = 'sm' } = {}) {
  const b = document.createElement('tf-button');
  b.setAttribute('variant', variant);
  b.setAttribute('size', size);
  if (icon) b.setAttribute('icon', icon);
  b.setAttribute('aria-label', label);
  b.setAttribute('title', label);
  if (text) b.textContent = label;
  return b;
}

function mmss(ms) {
  const sec = Math.floor(ms / 1000);
  return `${String(Math.floor(sec / 60)).padStart(2, '0')}:${String(sec % 60).padStart(2, '0')}`;
}

export class DictationDock {
  /**
   * @param {object} o
   * @param {(key: string, vars?: object) => string} o.t
   * @param {() => void} o.onPause - pause or resume
   * @param {() => void} o.onStop
   * @param {() => void} o.onUndo
   * @param {() => void} o.onRetry - ask for the microphone again
   */
  constructor({ t, onPause, onStop, onUndo, onRetry }) {
    this.t = t;
    const el = document.createElement('div');
    el.className = 'tf-rich-editor__dictation';
    el.setAttribute('role', 'region');
    el.setAttribute('aria-label', t('rich_editor_dictation'));
    el.hidden = true;
    // A press on the dock must not take the caret out of the note.
    el.addEventListener('mousedown', (event) => event.preventDefault());

    const main = document.createElement('div');
    main.className = 'tf-rich-editor__dictation-main';
    this.mic = button('primary', 'mic', t('rich_editor_dictation_pause'), { text: false, size: 'md' });
    this.mic.classList.add('tf-rich-editor__dictation-mic');
    this.ring = document.createElement('span');
    this.ring.className = 'tf-rich-editor__dictation-ring';
    this.ring.setAttribute('aria-hidden', 'true');
    const micWrap = document.createElement('span');
    micWrap.className = 'tf-rich-editor__dictation-micwrap';
    micWrap.append(this.ring, this.mic);
    const status = document.createElement('div');
    status.className = 'tf-rich-editor__dictation-status';
    status.setAttribute('role', 'status');
    this.stateEl = document.createElement('b');
    this.timeEl = document.createElement('span');
    this.timeEl.className = 'tf-rich-editor__dictation-time';
    status.append(this.stateEl, this.timeEl);
    this.wave = document.createElement('canvas');
    this.wave.className = 'tf-rich-editor__dictation-wave';
    this.wave.setAttribute('aria-hidden', 'true');
    this.wave.height = 36;
    const acts = document.createElement('div');
    acts.className = 'tf-rich-editor__dictation-acts';
    this.undo = button('ghost', 'undo', t('rich_editor_dictation_undo'));
    this.pause = button('secondary', 'pause', t('rich_editor_dictation_pause'));
    this.stop = button('primary', 'stop', t('rich_editor_dictation_stop'));
    this.stop.setAttribute('aria-keyshortcuts', 'Escape');
    this.stop.setAttribute('title', `${t('rich_editor_dictation_stop')} (Esc)`);
    acts.append(this.undo, this.pause, this.stop);
    main.append(micWrap, status, this.wave, acts);

    const hints = document.createElement('div');
    hints.className = 'tf-rich-editor__dictation-hints';
    const say = document.createElement('span');
    say.className = 'tf-rich-editor__dictation-say';
    say.textContent = t('rich_editor_dictation_say');
    hints.append(say);
    this.hints = {};
    for (const name of HINTS) {
      const chip = document.createElement('tf-chip');
      chip.setAttribute('variant', 'outline');
      chip.setAttribute('status', 'neutral');
      chip.setAttribute('label', t(`rich_editor_dictation_cmd_${name}`));
      this.hints[name] = chip;
      hints.append(chip);
    }
    const privacy = document.createElement('tf-chip');
    privacy.className = 'tf-rich-editor__dictation-privacy';
    privacy.setAttribute('variant', 'outline');
    privacy.setAttribute('status', 'accent');
    privacy.setAttribute('icon', 'lock');
    privacy.setAttribute('label', t('rich_editor_dictation_private'));
    privacy.setAttribute('title', t('rich_editor_dictation_private_hint'));
    hints.append(privacy);

    const denied = document.createElement('div');
    denied.className = 'tf-rich-editor__dictation-denied';
    denied.setAttribute('role', 'alert');
    const deniedIcon = document.createElement('span');
    deniedIcon.className = 'tf-rich-editor__dictation-denied-icon';
    deniedIcon.innerHTML = '<svg width="18" height="18" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><use href="#i-mic-off"/></svg>';
    const deniedText = document.createElement('div');
    deniedText.className = 'tf-rich-editor__dictation-denied-text';
    const deniedTitle = document.createElement('b');
    deniedTitle.textContent = t('rich_editor_dictation_denied');
    const deniedBody = document.createElement('span');
    deniedBody.textContent = t('rich_editor_dictation_denied_hint');
    deniedText.append(deniedTitle, deniedBody);
    const deniedActs = document.createElement('div');
    deniedActs.className = 'tf-rich-editor__dictation-acts';
    const close = button('ghost', null, t('rich_editor_dictation_close'));
    const retry = button('primary', 'refresh', t('rich_editor_dictation_retry'));
    deniedActs.append(close, retry);
    denied.append(deniedIcon, deniedText, deniedActs);

    el.append(main, hints, denied);
    this.mic.addEventListener('click', onPause);
    this.pause.addEventListener('click', onPause);
    this.stop.addEventListener('click', onStop);
    close.addEventListener('click', onStop);
    this.undo.addEventListener('click', onUndo);
    retry.addEventListener('click', onRetry);
    this.element = el;
  }

  // Drawn four times a second and on every VAD window, so each write below
  // happens only when the value changed.
  render(session) {
    const el = this.element;
    const state = session.state;
    if (state === 'ended') {
      this.hide();
      return;
    }
    el.hidden = false;
    if (el.dataset.state !== state) el.dataset.state = state;
    const label = this.t(STATE_KEYS[state] ?? STATE_KEYS.listening);
    if (this.stateEl.textContent !== label) this.stateEl.textContent = label;
    const time = mmss(session.elapsedMs);
    if (this.timeEl.textContent !== time) this.timeEl.textContent = time;
    const paused = state === 'paused';
    const pauseLabel = this.t(paused ? 'rich_editor_dictation_resume' : 'rich_editor_dictation_pause');
    if (this.pause.getAttribute('aria-label') !== pauseLabel) {
      this.pause.setAttribute('aria-label', pauseLabel);
      this.pause.setAttribute('title', pauseLabel);
      this.pause.setAttribute('icon', paused ? 'play' : 'pause');
      this.pause.textContent = pauseLabel;
      this.mic.setAttribute('aria-label', pauseLabel);
      this.mic.setAttribute('title', pauseLabel);
    }
    const canUndo = session.canUndo();
    if (this.undo.hasAttribute('disabled') === canUndo) this.undo.toggleAttribute('disabled', !canUndo);
    for (const [name, chip] of Object.entries(this.hints)) {
      const hit = state === 'command' && session.commandName === name;
      if (chip.hasAttribute('data-hit') !== hit) {
        chip.toggleAttribute('data-hit', hit);
        chip.setAttribute('status', hit ? 'ok' : 'neutral');
        if (hit) chip.setAttribute('icon', 'check');
        else chip.removeAttribute('icon');
      }
    }
    this.ring.style.transform = `scale(${(1 + session.level * 0.22).toFixed(3)})`;
    this.ring.style.opacity = paused ? '0' : String(0.25 + session.level * 0.55);
    this.drawWave(session.wave, paused);
  }

  drawWave(levels, paused) {
    const canvas = this.wave;
    const width = Math.round(canvas.clientWidth * (globalThis.devicePixelRatio || 1));
    if (!width) return;
    const ratio = globalThis.devicePixelRatio || 1;
    if (canvas.width !== width) canvas.width = width;
    const height = Math.round(36 * ratio);
    if (canvas.height !== height) canvas.height = height;
    const ctx = canvas.getContext('2d');
    if (!ctx) return;
    ctx.clearRect(0, 0, width, height);
    const color = getComputedStyle(canvas).color;
    ctx.fillStyle = color;
    ctx.globalAlpha = paused ? 0.35 : 0.9;
    const step = width / WAVE_BARS;
    const bar = Math.max(1, step * 0.55);
    for (let i = 0; i < WAVE_BARS; i += 1) {
      const h = Math.max(2 * ratio, levels[i] * (height - 4 * ratio));
      ctx.fillRect(i * step + (step - bar) / 2, (height - h) / 2, bar, h);
    }
  }

  hide() {
    this.element.hidden = true;
  }
}
