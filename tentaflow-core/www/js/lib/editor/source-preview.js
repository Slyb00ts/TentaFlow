// =============================================================================
// File: lib/editor/source-preview.js
// Purpose: Visual preview beside the markdown source (N02, wide panes): the
//          text goes to Core (`PreviewMarkdown`), which answers with the
//          rendered document as a Yjs update and the source line every
//          top-level block starts at (`block_lines`). The browser has no
//          markdown parser, so the preview is exactly what the note would
//          hold. One request is in flight at a time, the next waits for a
//          pause in typing and a minimum interval, and a `rate_limited`
//          answer backs off. The block under the source caret is marked on
//          both sides and the two panes scroll together, block by block.
// Example: const preview = new SourcePreview({ vendor, schema, entry, t, editor, nodeViews });
//          pane.append(preview.element);  preview.start(text);  preview.destroy();
// =============================================================================

// Pause in typing before the text is sent (after the editor's own `change`).
const PREVIEW_DEBOUNCE_MS = 400;
// Least time between two requests of one preview.
const PREVIEW_MIN_INTERVAL_MS = 1000;
// Wait after Core refused for load before the text is sent again.
const PREVIEW_BACKOFF_MS = 3000;
const PREVIEW_TIMEOUT_MS = 30_000;
// How long a pane's scroll events count as the echo of the other pane's move.
const ECHO_MS = 120;

export class SourcePreview {
  /**
   * @param {object} o
   * @param {object} o.vendor - editor vendor bundle
   * @param {object} o.schema - the editor schema
   * @param {object} o.entry - DocEntry of the note (`request`, `nextTaskSeq`)
   * @param {(key: string, vars?: object) => string} o.t
   * @param {HTMLElement} o.editor - the source `tf-code-editor`
   * @param {object} o.nodeViews - node views of a read-only editor
   */
  constructor({ vendor, schema, entry, t, editor, nodeViews }) {
    this.vendor = vendor;
    this.schema = schema;
    this.entry = entry;
    this.t = t;
    this.editor = editor;
    this.destroyed = false;
    this.text = null;
    this.sentText = null;
    this.shownText = null;
    this.inFlight = false;
    this.lastSent = 0;
    this.timer = null;
    this.blockLines = [];
    this.active = -1;
    this.caretLine = 1;
    // Scroll events of the pane the other one just moved, until `echoUntil`:
    // they are the echo of that move, not the reader scrolling.
    this.echo = null;
    this.echoUntil = 0;

    this.element = document.createElement('div');
    this.element.className = 'tf-rich-editor__preview';
    const label = document.createElement('div');
    label.className = 'tf-rich-editor__split-label';
    label.textContent = t('rich_editor_preview_label');
    this.message = document.createElement('div');
    this.message.className = 'tf-rich-editor__preview-message';
    this.message.hidden = true;
    const host = document.createElement('div');
    host.className = 'tf-rich-editor__preview-body';
    this.element.append(label, this.message, host);
    const { state, view } = vendor;
    this.view = new view.EditorView(host, {
      state: state.EditorState.create({ schema }),
      editable: () => false,
      nodeViews,
      attributes: { class: 'tf-rich-editor__content tf-rich-editor__preview-content' },
    });

    this.onChange = (event) => this.schedule(event.detail?.value ?? editor.value);
    this.onSelection = (event) => {
      const line = (event.detail?.from?.line ?? 0) + 1;
      if (line === this.caretLine) return;
      this.caretLine = line;
      this.mark();
    };
    this.onSourceScroll = () => this.follow('source');
    this.onPreviewScroll = () => this.follow('preview');
    this.onPreviewClick = (event) => this.clicked(event);
    editor.addEventListener('change', this.onChange);
    editor.addEventListener('selection-change', this.onSelection);
    editor.addEventListener('scroll-change', this.onSourceScroll);
    this.element.addEventListener('scroll', this.onPreviewScroll, { passive: true });
    this.view.dom.addEventListener('click', this.onPreviewClick);
  }

  /// First text of the source (what the editor shows now).
  start(text) {
    this.text = text;
    this.send();
  }

  destroy() {
    this.destroyed = true;
    clearTimeout(this.timer);
    this.editor.removeEventListener('change', this.onChange);
    this.editor.removeEventListener('selection-change', this.onSelection);
    this.editor.removeEventListener('scroll-change', this.onSourceScroll);
    this.element.removeEventListener('scroll', this.onPreviewScroll);
    this.editor.markLines(null);
    this.view.destroy();
    this.element.remove();
  }

  schedule(text, delay = PREVIEW_DEBOUNCE_MS) {
    this.text = text;
    clearTimeout(this.timer);
    this.timer = setTimeout(() => this.send(), delay);
  }

  send() {
    if (this.destroyed || this.inFlight || this.text === null || this.text === this.shownText) return;
    const wait = this.lastSent + PREVIEW_MIN_INTERVAL_MS - Date.now();
    if (wait > 0) {
      clearTimeout(this.timer);
      this.timer = setTimeout(() => this.send(), wait);
      return;
    }
    const text = this.text;
    const seq = this.entry.nextTaskSeq();
    this.inFlight = true;
    this.lastSent = Date.now();
    this.sentText = text;
    this.entry.request(
      { kind: 'preview_markdown', seq, text },
      (f) => f.kind === 'preview' && f.seq === seq,
      PREVIEW_TIMEOUT_MS,
    ).then((reply) => {
      this.inFlight = false;
      if (this.destroyed) return;
      if (reply.error === 'rate_limited') {
        this.schedule(this.text, PREVIEW_BACKOFF_MS);
        return;
      }
      if (reply.error || !reply.state) {
        this.shownText = text;
        this.showMessage(reply.error === 'too_large' ? 'rich_editor_preview_too_large' : 'rich_editor_preview_failed');
      } else {
        this.shownText = text;
        this.render(reply.state, reply.blockLines ?? []);
      }
      if (this.text !== text) this.send();
    }, (error) => {
      this.inFlight = false;
      if (this.destroyed) return;
      this.showMessage(error?.message === 'offline' || error?.message === 'connection_lost'
        ? 'rich_editor_preview_offline' : 'rich_editor_preview_failed');
      // The next edit (or the reconnect's) asks again.
      this.shownText = null;
    });
  }

  showMessage(key) {
    this.message.textContent = this.t(key);
    this.message.hidden = false;
  }

  render(update, blockLines) {
    const { Y, yPm, state } = this.vendor;
    const ydoc = new Y.Doc();
    try {
      Y.applyUpdate(ydoc, update);
      const doc = yPm.yXmlFragmentToProseMirrorRootNode(ydoc.getXmlFragment('body'), this.schema);
      const top = this.element.scrollTop;
      this.view.updateState(state.EditorState.create({ schema: this.schema, doc }));
      this.element.scrollTop = top;
      this.blockLines = blockLines.length === doc.childCount ? blockLines : [];
      this.message.hidden = true;
      this.active = -1;
      this.mark();
    } catch (e) {
      console.warn('[source-preview] preview not shown:', e?.message ?? e);
      this.showMessage('rich_editor_preview_failed');
    } finally {
      ydoc.destroy();
    }
  }

  /// Top-level block whose source holds line `line` (1-based), or -1.
  blockAt(line) {
    const lines = this.blockLines;
    let found = -1;
    for (let i = 0; i < lines.length && lines[i] <= line; i += 1) found = i;
    return found;
  }

  /// Source lines of block `i`: from its start to the last non-empty line
  /// before the next block.
  blockRange(i) {
    const from = this.blockLines[i];
    const source = (this.sentText ?? '').split('\n');
    let to = i + 1 < this.blockLines.length ? this.blockLines[i + 1] - 1 : source.length;
    while (to > from && !(source[to - 1] ?? '').trim()) to -= 1;
    return [from, to];
  }

  blockDom(i) {
    let pos = 0;
    const doc = this.view.state.doc;
    if (i < 0 || i >= doc.childCount) return null;
    for (let k = 0; k < i; k += 1) pos += doc.child(k).nodeSize;
    const dom = this.view.nodeDOM(pos);
    return dom instanceof HTMLElement ? dom : null;
  }

  /// Marks the block of the source caret in both panes.
  mark() {
    const i = this.blockAt(this.caretLine);
    if (i === this.active) return;
    this.blockDom(this.active)?.classList.remove('tf-rich-editor__preview-active');
    this.active = i;
    if (i < 0) {
      this.editor.markLines(null);
      return;
    }
    const [from, to] = this.blockRange(i);
    this.editor.markLines(from, to);
    this.blockDom(i)?.classList.add('tf-rich-editor__preview-active');
  }

  /// A click in the preview puts the source caret on that block's first line.
  clicked(event) {
    if (!this.blockLines.length || !(event.target instanceof Node)) return;
    let node = event.target;
    while (node && node.parentNode !== this.view.dom) node = node.parentNode;
    if (!node) return;
    const index = [...this.view.dom.children].indexOf(node);
    const line = this.blockLines[index];
    if (line) this.editor.gotoLine(line);
  }

  /// Top of block `i` in the preview's scroll coordinates; past the last
  /// block, the end of the content.
  blockTop(i) {
    const dom = this.blockDom(i);
    const base = this.element.getBoundingClientRect().top - this.element.scrollTop;
    if (dom) return dom.getBoundingClientRect().top - base;
    return this.element.scrollHeight;
  }

  /// Scrolls the other pane to the same block and the same share of it.
  follow(from) {
    if (this.echo === from && performance.now() < this.echoUntil) return;
    const lines = this.blockLines;
    if (!lines.length) return;
    const total = (this.sentText ?? '').split('\n').length + 1;
    const lineAfter = (i) => (i + 1 < lines.length ? lines[i + 1] : total);
    if (from === 'source') {
      const v = this.editor.scrollLine;
      const i = Math.max(0, this.blockAt(Math.floor(v)));
      const share = Math.max(0, Math.min(1, (v - lines[i]) / Math.max(1, lineAfter(i) - lines[i])));
      const top = this.blockTop(i);
      const target = top + share * (this.blockTop(i + 1) - top);
      if (Math.abs(this.element.scrollTop - target) < 1) return;
      this.moved('preview');
      this.element.scrollTop = target;
      return;
    }
    const y = this.element.scrollTop;
    let i = 0;
    while (i + 1 < lines.length && this.blockTop(i + 1) <= y) i += 1;
    const top = this.blockTop(i);
    const share = Math.max(0, Math.min(1, (y - top) / Math.max(1, this.blockTop(i + 1) - top)));
    const target = lines[i] + share * (lineAfter(i) - lines[i]);
    if (Math.abs(this.editor.scrollLine - target) < 0.05) return;
    this.moved('source');
    this.editor.scrollLine = target;
  }

  moved(pane) {
    this.echo = pane;
    this.echoUntil = performance.now() + ECHO_MS;
  }
}
