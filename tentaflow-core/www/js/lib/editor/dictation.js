// =============================================================================
// File: lib/editor/dictation.js
// Purpose: Dictation in the rich note editor (NOTATKI_PLAN A.6.5, N03). The
//          microphone feeds a voice activity detector; every utterance is a
//          16 kHz WAV sent over the addon upload authorized by the note's
//          collab write handle (source `audio_capture`, held in memory by
//          Core), then a `Transcribe` frame asks Core for its text. Core
//          checks the permissions, runs the addon's STT alias and drops the
//          recording; the browser never talks to a model.
//          Text lands at an insertion MARK, a Yjs relative position taken
//          where the caret was when dictation started - never at the user's
//          caret - so typing anywhere, also in the same paragraph, and
//          dictation cannot overwrite each other. Finished utterances are
//          inserted in the order they were spoken whatever order Core
//          answers in; a partial hypothesis (the growing recording sent
//          again while the user speaks) is a decoration at the mark, never
//          document content. A final text that is a voice command (new line,
//          new paragraph, heading, list, stop) runs as an editor command.
// Example: const session = new DictationSession({ vendor, view: () => view, entry,
//            addonId, commands, t, onChange: (s) => dock.render(s) });
//          plugins.push(dictationPlugin(vendor, () => session));
//          await session.start();  session.pause();  session.stop();
// =============================================================================

import { openMicSource, floatToWav, rmsOf, MIC_DEFAULTS } from '/js/lib/mic-capture.js';
import { uploadAddonFile } from '/js/lib/addon-files.js';

// A partial hypothesis at most this often while the user speaks; Core
// refuses partials closer than 1.5 s on one handle.
const PARTIAL_EVERY_MS = 2000;
// Core allows 40 transcriptions a minute per user and addon; partials stop
// at this many so the finals of the minute always fit.
const PARTIAL_BUDGET_PER_MINUTE = 28;
const TRANSCRIBE_TIMEOUT_MS = 60_000;
// A command stays lit in the dock this long.
const COMMAND_SHOWN_MS = 1700;
// A committed sentence is highlighted this long.
const FLASH_MS = 1100;
// Waveform: one bar per VAD window.
export const WAVE_BARS = 48;

const COMMANDS = ['newline', 'paragraph', 'heading', 'list', 'stop'];

/// Lower case, no punctuation, single spaces: how a command is compared.
function normalize(text) {
  return text.toLowerCase().normalize('NFC').replace(/[\p{P}\p{S}]+/gu, ' ').replace(/\s+/g, ' ').trim();
}

/// Splits final text into the sentence and a trailing voice command:
/// `{ text, command }`, either may be empty.
export function splitCommand(text, phrases) {
  const words = normalize(text);
  for (const name of COMMANDS) {
    const phrase = normalize(phrases[name] || '');
    if (!phrase) continue;
    if (words === phrase) return { text: '', command: name };
    if (words.endsWith(` ${phrase}`)) {
      // Cut the phrase off the original text, punctuation and case kept.
      const count = phrase.split(' ').length;
      const kept = text.trim().split(/\s+/);
      return { text: kept.slice(0, Math.max(0, kept.length - count)).join(' ').replace(/[\s,;:-]+$/u, ''), command: name };
    }
  }
  return { text: text.trim(), command: null };
}

function merge(chunks) {
  let length = 0;
  for (const c of chunks) length += c.length;
  const out = new Float32Array(length);
  let at = 0;
  for (const c of chunks) {
    out.set(c, at);
    at += c.length;
  }
  return out;
}

/// ProseMirror plugin drawing the active session's mark: the hypothesis
/// being recognized and a caret, plus the highlight of the sentence just
/// committed. `session()` returns the session to draw or null.
export function dictationPlugin(vendor, session) {
  const { Plugin } = vendor.state;
  const { Decoration, DecorationSet } = vendor.view;
  return new Plugin({
    props: {
      decorations(state) {
        const s = session();
        if (!s || !s.visible()) return null;
        const pos = s.markPos(state);
        if (pos === null) return null;
        const decorations = [];
        const flash = s.flashRange(state);
        if (flash) decorations.push(Decoration.inline(flash.from, flash.to, { class: 'tf-rich-editor__dictated' }));
        const hypo = s.hypothesis(state, pos);
        decorations.push(Decoration.widget(pos, () => {
          const mark = document.createElement('span');
          mark.className = 'tf-rich-editor__dictation-mark';
          mark.dataset.state = s.state;
          if (hypo) {
            const text = document.createElement('span');
            text.className = 'tf-rich-editor__dictation-hypo';
            text.textContent = hypo;
            mark.append(text);
          }
          const caret = document.createElement('i');
          caret.className = 'tf-rich-editor__dictation-caret';
          mark.append(caret);
          return mark;
        }, { side: 1, key: `dictation:${s.state}:${hypo}`, ignoreSelection: true }));
        return DecorationSet.create(state.doc, decorations);
      },
    },
  });
}

/**
 * One dictation session of one note. `state`: `starting`, `listening`,
 * `recognizing` (speech, or text on its way), `command`, `paused`,
 * `denied` (no microphone), `ended`.
 */
export class DictationSession {
  /**
   * @param {object} o
   * @param {object} o.vendor
   * @param {() => object|null} o.view - the body EditorView
   * @param {object} o.entry - DocEntry of the note (handle, request)
   * @param {string} o.addonId
   * @param {object} o.commands - editorCommands()
   * @param {(key: string, vars?: object) => string} o.t
   * @param {(session: DictationSession) => void} o.onChange - state, level or time changed
   * @param {(reason: string) => void} o.onError - `denied`, `rate_limited`, `failed`, `unsent`
   */
  constructor({ vendor, view, entry, addonId, commands, t, onChange, onError }) {
    this.vendor = vendor;
    this.view = view;
    this.entry = entry;
    // The document the session writes into: a view showing any other one
    // (another note, or this note rebuilt from Core's copy) takes nothing.
    this.ydoc = entry?.ydoc ?? null;
    this.addonId = addonId;
    this.cmd = commands;
    this.t = t;
    this.onChange = onChange;
    this.onError = onError;
    this.state = 'starting';
    this.mic = null;
    this.mark = null;
    // Recording: VAD windows of ~50 ms.
    this.window = [];
    this.windowSamples = 0;
    this.pre = [];
    this.utterance = null;
    this.speechMs = 0;
    this.silenceMs = 0;
    this.level = 0;
    this.wave = new Array(WAVE_BARS).fill(0);
    this.elapsedMs = 0;
    this.lastTick = 0;
    this.clock = null;
    // Utterances in speaking order; finals are inserted from `next` on.
    this.seq = 0;
    this.next = 1;
    this.finals = new Map();
    this.partial = { seq: 0, text: '', inFlight: false };
    this.recent = [];
    this.inFlight = 0;
    // Text committed by this session, newest last: what "undo sentence" removes.
    this.committed = [];
    this.flash = null;
    this.commandName = '';
    this.commandUntil = 0;
    this.listMode = false;
    this.needItem = false;
    this.reported = new Set();
    this.phrases = Object.fromEntries(COMMANDS.map((c) => [c, t(`rich_editor_dictation_cmd_${c}`)]));
  }

  // ---------------------------------------------------------------------------
  // Lifecycle
  // ---------------------------------------------------------------------------

  /// Places the mark at the caret (or the end of the note) and opens the
  /// microphone. A refused microphone leaves the session `denied`.
  async start() {
    const view = this.liveView();
    if (!view) return;
    this.placeMark(view);
    this.setState('starting');
    await this.openMic();
  }

  async openMic() {
    try {
      this.mic = await openMicSource({ onFrame: (frame) => this.frame(frame) });
    } catch {
      if (this.state === 'ended') return;
      this.setState('denied');
      return;
    }
    if (this.state === 'ended') {
      this.mic.close();
      this.mic = null;
      return;
    }
    this.lastTick = performance.now();
    this.clock = setInterval(() => this.tick(), 250);
    this.setState('listening');
  }

  /// After a refused microphone: asks again.
  retry() {
    if (this.state !== 'denied') return;
    this.setState('starting');
    this.openMic();
  }

  /// Stops or resumes listening; an utterance in progress is sent first.
  togglePause() {
    if (this.state === 'paused') {
      this.lastTick = performance.now();
      this.setState('listening');
      return;
    }
    if (!this.mic) return;
    this.endUtterance();
    this.setState('paused');
  }

  /// Ends listening. What was already said is still transcribed and
  /// inserted; the mark disappears with the last answer.
  stop() {
    if (this.state === 'ended') return;
    this.endUtterance();
    this.closeMic();
    this.setState('ended');
    this.refresh();
  }

  /// The note went away (switch, teardown): nothing more is inserted.
  dispose() {
    this.closeMic();
    this.state = 'ended';
    this.finals.clear();
    this.next = this.seq + 1;
    this.view = () => null;
  }

  closeMic() {
    if (this.clock) clearInterval(this.clock);
    this.clock = null;
    this.mic?.close();
    this.mic = null;
    this.level = 0;
  }

  /// Live (dock shown) or still waiting for text it has to insert.
  visible() {
    return this.state !== 'ended' || this.pending() > 0 || !!this.flash;
  }

  pending() {
    return this.seq - this.next + 1;
  }

  /// The editor view while it still shows this session's document, else null.
  liveView() {
    const view = this.view();
    if (!view) return null;
    if (this.ydoc && this.sync(view.state)?.doc !== this.ydoc) return null;
    return view;
  }

  setState(state) {
    this.state = state;
    this.onChange?.(this);
    this.refresh();
  }

  /// Redraws the mark.
  refresh() {
    const view = this.liveView();
    if (view) view.dispatch(view.state.tr.setMeta('tf-dictation', true));
  }

  tick() {
    const now = performance.now();
    if (this.state !== 'paused' && this.state !== 'denied') this.elapsedMs += now - this.lastTick;
    this.lastTick = now;
    if (this.state === 'command' && now >= this.commandUntil) this.setState(this.speaking() ? 'recognizing' : 'listening');
    else this.onChange?.(this);
  }

  // ---------------------------------------------------------------------------
  // Mark
  // ---------------------------------------------------------------------------

  sync(state) {
    return this.vendor.yPm.ySyncPluginKey.getState(state);
  }

  placeMark(view) {
    const { state } = view;
    const sel = state.selection;
    const pos = view.hasFocus() || !sel.empty || sel.head > 1
      ? sel.head
      : this.vendor.state.Selection.atEnd(state.doc).head;
    this.setMarkAt(state, pos);
  }

  setMarkAt(state, pos) {
    const sync = this.sync(state);
    if (!sync?.binding) return;
    const { yPm } = this.vendor;
    this.mark = yPm.absolutePositionToRelativePosition(pos, sync.type, sync.binding.mapping);
  }

  /// The mark's position in `state` now, inside a textblock; null when the
  /// session has no mark.
  markPos(state) {
    if (!this.mark) return null;
    const sync = this.sync(state);
    if (!sync?.binding) return null;
    const { yPm, state: ps } = this.vendor;
    let pos = yPm.relativePositionToAbsolutePosition(sync.doc, sync.type, this.mark, sync.binding.mapping);
    // The paragraph with the mark was deleted: dictation goes on at the end.
    if (pos === null || pos > state.doc.content.size) pos = ps.Selection.atEnd(state.doc).head;
    const $pos = state.doc.resolve(pos);
    if ($pos.parent.inlineContent) return pos;
    return ps.Selection.near($pos, 1).head;
  }

  /// Text shown at the mark: the hypothesis of the utterance being spoken.
  hypothesis(state, pos) {
    const text = this.partial.seq >= this.next ? this.partial.text : '';
    return text ? `${this.needsSpace(state, pos) ? ' ' : ''}${text}` : '';
  }

  flashRange(state) {
    if (!this.flash || performance.now() > this.flash.until) return null;
    const end = this.markPos(state);
    if (end === null) return null;
    const from = end - this.flash.length;
    if (from < 0 || state.doc.textBetween(from, end) !== this.flash.text) return null;
    return { from, to: end };
  }

  needsSpace(state, pos) {
    const $pos = state.doc.resolve(pos);
    if ($pos.parentOffset === 0) return false;
    const before = state.doc.textBetween(Math.max($pos.start(), pos - 1), pos, '\n', ' ');
    return before.length > 0 && !/\s$/u.test(before);
  }

  // ---------------------------------------------------------------------------
  // Voice activity
  // ---------------------------------------------------------------------------

  speaking() {
    return this.utterance !== null;
  }

  frame(samples) {
    if (!this.mic || this.state === 'paused' || this.state === 'ended' || this.state === 'denied') return;
    this.window.push(samples);
    this.windowSamples += samples.length;
    if (this.windowSamples < this.mic.frameSampleRate * MIC_DEFAULTS.frameMs / 1000) return;
    const chunk = merge(this.window);
    this.window = [];
    this.windowSamples = 0;
    this.vad(chunk);
  }

  vad(chunk) {
    const rms = rmsOf(chunk);
    this.level = Math.min(1, rms / (MIC_DEFAULTS.rmsThreshold * 6));
    this.wave.push(this.level);
    this.wave.shift();
    this.onChange?.(this);
    const ms = MIC_DEFAULTS.frameMs;
    const loud = rms >= MIC_DEFAULTS.rmsThreshold;
    if (this.utterance) {
      this.utterance.chunks.push(chunk);
      this.utterance.ms += ms;
      this.silenceMs = loud ? 0 : this.silenceMs + ms;
      if (this.silenceMs >= MIC_DEFAULTS.holdSilenceMs || this.utterance.ms >= MIC_DEFAULTS.maxRecordSec * 1000) {
        this.endUtterance();
      } else if (performance.now() - this.utterance.partialAt >= PARTIAL_EVERY_MS) {
        this.sendPartial();
      }
      return;
    }
    this.pre.push(chunk);
    const keep = Math.ceil((MIC_DEFAULTS.prePadMs + MIC_DEFAULTS.minSpeechMs) / ms);
    while (this.pre.length > keep) this.pre.shift();
    this.speechMs = loud ? this.speechMs + ms : 0;
    if (this.speechMs >= MIC_DEFAULTS.minSpeechMs) {
      this.seq += 1;
      this.utterance = { seq: this.seq, chunks: this.pre, ms: this.pre.length * ms, partialAt: performance.now() };
      this.pre = [];
      this.speechMs = 0;
      this.silenceMs = 0;
      if (this.state === 'listening') this.setState('recognizing');
    }
  }

  wav(chunks) {
    return floatToWav(merge(chunks), this.mic?.frameSampleRate ?? 48000, MIC_DEFAULTS.sampleRate);
  }

  endUtterance() {
    const u = this.utterance;
    this.utterance = null;
    this.silenceMs = 0;
    if (!u) return;
    this.transcribe(this.wav(u.chunks), true).then((text) => this.settle(u.seq, text));
    if (this.state === 'recognizing' && !this.pending()) this.setState('listening');
  }

  sendPartial() {
    const u = this.utterance;
    u.partialAt = performance.now();
    const now = Date.now();
    this.recent = this.recent.filter((at) => now - at < 60_000);
    if (this.partial.inFlight || this.recent.length >= PARTIAL_BUDGET_PER_MINUTE) return;
    this.partial.inFlight = true;
    this.transcribe(this.wav(u.chunks), false).then((text) => {
      this.partial.inFlight = false;
      if (text && u.seq >= this.next && u.seq >= this.partial.seq) {
        this.partial = { seq: u.seq, text, inFlight: false };
        this.refresh();
      }
    });
  }

  // ---------------------------------------------------------------------------
  // Core
  // ---------------------------------------------------------------------------

  /// Uploads one recording and asks Core for its text: the text, or null
  /// when there is none (refused, failed, silence).
  async transcribe(wav, final) {
    this.recent.push(Date.now());
    this.inFlight += 1;
    this.onChange?.(this);
    try {
      const entry = this.entry;
      if (!entry.writable || entry.handle === null) {
        if (final) this.report('unsent');
        return null;
      }
      let ref;
      try {
        ref = await uploadAddonFile({
          addonId: this.addonId,
          blob: wav,
          filename: 'dictation.wav',
          mime: 'audio/wav',
          source: 'audio_capture',
          collabHandle: entry.handle,
        });
      } catch (e) {
        if (e?.code === 'PolicyDenied') this.report('denied');
        else if (final) this.report(e?.code === 'RateLimited' ? 'rate_limited' : 'failed');
        return null;
      }
      // The reply is matched by a task number of the note's entry, not by the
      // utterance number: a session started right after a stopped one numbers
      // its utterances from 1 again on the same handle.
      const seq = entry.nextTaskSeq();
      let reply;
      try {
        reply = await entry.request(
          { kind: 'transcribe', uploadRef: ref, seq, final },
          (f) => f.kind === 'transcript' && f.seq === seq && f.final === final,
          TRANSCRIBE_TIMEOUT_MS,
        );
      } catch {
        if (final) this.report('failed');
        return null;
      }
      if (reply.error) {
        // A refused partial only costs the hypothesis.
        if (final || reply.error === 'denied') this.report(reply.error);
        return null;
      }
      return String(reply.text ?? '').trim() || null;
    } finally {
      this.inFlight -= 1;
      this.onChange?.(this);
    }
  }

  report(reason) {
    if (reason === 'denied') {
      // Dictation is not allowed here any more: nothing more is recorded.
      this.closeMic();
      // The utterance being spoken will never get a final: its number is
      // settled empty, so the session no longer counts it as pending, and its
      // audio is released.
      const u = this.utterance;
      this.utterance = null;
      this.pre = [];
      if (this.state !== 'ended') this.setState('ended');
      if (u) this.settle(u.seq, null);
    }
    if (this.reported.has(reason)) return;
    this.reported.add(reason);
    this.onError?.(reason);
  }

  /// Final text of utterance `seq` (null: nothing to insert). Utterances go
  /// in the order they were spoken; one answered early waits for those before.
  settle(seq, text) {
    if (seq < this.next) return;
    this.finals.set(seq, text);
    while (this.finals.has(this.next)) {
      const value = this.finals.get(this.next);
      this.finals.delete(this.next);
      this.next += 1;
      if (value) this.commit(value);
    }
    if (this.partial.seq < this.next) this.partial = { seq: 0, text: '', inFlight: this.partial.inFlight };
    if (this.state === 'recognizing' && !this.speaking() && !this.pending()) this.setState('listening');
    else this.refresh();
    this.onChange?.(this);
  }

  // ---------------------------------------------------------------------------
  // Writing into the note
  // ---------------------------------------------------------------------------

  commit(value) {
    const view = this.liveView();
    if (!view) return;
    const { text, command } = splitCommand(value, this.phrases);
    if (text) this.insertText(view, text);
    if (command) this.runCommand(view, command);
  }

  insertText(view, text) {
    if (this.listMode && this.needItem) this.atMark(view, this.cmd.splitItem);
    const { state } = view;
    const pos = this.markPos(state);
    if (pos === null) return;
    const lead = this.needsSpace(state, pos) ? ' ' : '';
    // Dictating in front of a word keeps a space before it.
    const $pos = state.doc.resolve(pos);
    const next = pos < $pos.end() ? state.doc.textBetween(pos, pos + 1, '', '') : '';
    const trail = next && !/[\s.,;:!?)\]]/u.test(next) ? ' ' : '';
    view.dispatch(state.tr.insertText(lead + text + trail, pos).setMeta('tf-dictation', true));
    // The mark is re-anchored after every insert: y-prosemirror writes the
    // change as a text diff, so text typed in front of an equal character
    // (a space) lands behind it and the old anchor would stay in front of
    // the new sentence. It goes before a trailing space this session added,
    // so what comes next joins the text.
    const end = pos + lead.length + text.length;
    this.setMarkAt(view.state, end);
    // Undo removes exactly what went in: the sentence and the spaces this
    // session added around it, never a space that was there before.
    const inserted = lead + text + trail;
    const range = this.relativeRange(view.state, pos, pos + inserted.length);
    if (range) this.committed.push({ text: inserted, ...range });
    this.needItem = this.listMode;
    this.flash = { text, length: text.length, until: performance.now() + FLASH_MS };
    setTimeout(() => {
      this.flash = null;
      this.refresh();
    }, FLASH_MS + 20);
  }

  /// Runs `command` with the caret at the mark and puts the mark where the
  /// command leaves the caret; the user's own selection is kept.
  atMark(view, command) {
    const { state } = view;
    const pos = this.markPos(state);
    if (pos === null) return false;
    const { TextSelection } = this.vendor.state;
    const at = state.apply(state.tr.setSelection(TextSelection.create(state.doc, pos)));
    let result = null;
    command(at, (tr) => { result = tr; });
    if (!result) return false;
    const tr = state.tr;
    for (const step of result.steps) tr.step(step);
    tr.setSelection(state.selection.map(tr.doc, tr.mapping));
    const head = result.selection.head;
    view.dispatch(tr.setMeta('tf-dictation', true));
    this.setMarkAt(view.state, head);
    return true;
  }

  runCommand(view, name) {
    const { cmd } = this;
    if (name === 'stop') {
      this.stop();
      return;
    }
    if (name === 'newline') {
      this.atMark(view, cmd.hardBreak);
    } else if (name === 'paragraph') {
      if (this.listMode) {
        // Leaves the list: a new item, lifted out as a paragraph.
        this.listMode = false;
        this.needItem = false;
        if (!this.blockEmpty(view.state)) this.atMark(view, cmd.splitItem);
        while (this.listKind(view)) {
          if (!this.atMark(view, cmd.outdent)) break;
        }
      } else {
        this.atMark(view, this.vendor.commands.splitBlock);
        this.atMark(view, cmd.setBlock('paragraph'));
      }
    } else if (name === 'heading') {
      if (!this.blockEmpty(view.state)) this.atMark(view, this.vendor.commands.splitBlock);
      this.atMark(view, cmd.setBlock('h2'));
    } else if (name === 'list') {
      if (!this.blockEmpty(view.state)) this.atMark(view, this.vendor.commands.splitBlock);
      this.atMark(view, cmd.setBlock('paragraph'));
      this.atMark(view, cmd.toggleList('bullet_list'));
      this.listMode = true;
      this.needItem = false;
    }
    // A command answered late still runs, but changes no state: after the
    // session ended it does not bring the dock back, and after Pause it must
    // not leave `paused` (any other state lets the microphone record again).
    if (this.state === 'ended' || this.state === 'paused' || this.state === 'denied') return;
    this.commandName = name;
    this.commandUntil = performance.now() + COMMAND_SHOWN_MS;
    this.setState('command');
  }

  /// The textblock at the mark holds no text.
  blockEmpty(state) {
    const pos = this.markPos(state);
    return pos !== null && state.doc.resolve(pos).parent.content.size === 0;
  }

  listKind(view) {
    const pos = this.markPos(view.state);
    if (pos === null) return null;
    const { TextSelection } = this.vendor.state;
    const at = view.state.apply(view.state.tr.setSelection(TextSelection.create(view.state.doc, pos)));
    return this.cmd.listKind(at);
  }

  /// Where `from`..`to` of `state` is, in positions that follow the shared
  /// document through everyone's edits.
  relativeRange(state, from, to) {
    const sync = this.sync(state);
    if (!sync?.binding) return null;
    const { yPm } = this.vendor;
    return {
      from: yPm.absolutePositionToRelativePosition(from, sync.type, sync.binding.mapping),
      to: yPm.absolutePositionToRelativePosition(to, sync.type, sync.binding.mapping),
    };
  }

  /// Removes the last sentence this session inserted, where it was inserted.
  /// False when that range no longer holds exactly that text (edited, moved
  /// or deleted since): the same words elsewhere may be someone else's.
  undoSentence() {
    const view = this.liveView();
    const last = this.committed.pop();
    if (!view || !last) return false;
    const { state } = view;
    const sync = this.sync(state);
    const { yPm } = this.vendor;
    const at = (rel) => (sync?.binding
      ? yPm.relativePositionToAbsolutePosition(sync.doc, sync.type, rel, sync.binding.mapping)
      : null);
    const from = at(last.from);
    const to = at(last.to);
    if (from === null || to === null || from > to || to > state.doc.content.size
      || state.doc.textBetween(from, to, '\n', '\n') !== last.text) {
      this.onChange?.(this);
      return false;
    }
    view.dispatch(state.tr.delete(from, to).setMeta('tf-dictation', true));
    this.flash = null;
    this.onChange?.(this);
    return true;
  }

  canUndo() {
    return this.committed.length > 0;
  }
}
