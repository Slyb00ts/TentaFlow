// =============================================================================
// File: lib/editor/dictation-dock.js
// Purpose: The dictation bar of the rich note editor (N03): floats over the
//          bottom of the note (on a phone, a bar above the keyboard). What it
//          looks like and says is <tf-dictation>; this only tells it what a
//          DictationSession is doing. The session does the work.
// Example: const dock = new DictationDock({ t, onPause, onStop, onUndo, onRetry });
//          host.append(dock.element);  dock.render(session);  dock.hide();
// =============================================================================

import '/js/components/tf-dictation.js';

const COMMANDS = ['newline', 'paragraph', 'heading', 'list', 'stop'];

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
    const el = document.createElement('tf-dictation');
    el.className = 'tf-rich-editor__dictation';
    el.hidden = true;
    el.commands = COMMANDS.map((name) => ({ name, label: t(`rich_editor_dictation_cmd_${name}`) }));
    el.addEventListener('dictation-pause', onPause);
    el.addEventListener('dictation-stop', onStop);
    el.addEventListener('dictation-undo', onUndo);
    el.addEventListener('dictation-retry', onRetry);
    this.element = el;
  }

  // Drawn four times a second and on every VAD window; the bar writes only what changed.
  render(session) {
    if (session.state === 'ended') {
      this.hide();
      return;
    }
    this.element.hidden = false;
    this.element.draw({
      state: session.state,
      elapsedMs: session.elapsedMs,
      level: session.level,
      wave: session.wave,
      canUndo: session.canUndo(),
      command: session.commandName,
    });
  }

  hide() {
    this.element.hidden = true;
  }
}
