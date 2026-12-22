// =============================================================================
// File: tf-rich-editor.js
// Purpose: <tf-rich-editor> - collaborative rich note editor: a single-line
//          title bound to the Yjs text `title` and a ProseMirror body bound to
//          the Yjs fragment `body` (y-prosemirror), with remote cursors and
//          names from room presence. Every keystroke is a local Yjs change sent
//          as an `Update` frame; nothing waits for the network or the addon.
//          Around the body: the toolbar and selection bubble, `/` commands,
//          `[[` note suggestions from the panel's collection, markdown input
//          rules, tables and the content rules of pasted HTML (lib/editor/*),
//          and a status row with the word count and the visual / source /
//          reading mode. The element is its own scroll area (title, addon
//          slots beside and under the title, sticky toolbar, text) with the
//          status row below it; on a phone the toolbar docks above the
//          on-screen keyboard. Images are attachments of the note: uploaded and
//          read through Core (lib/addon-files.js, lib/collab/note-media.js),
//          never fetched from the address a note holds. Pasted markdown and
//          the source mode go through Core's converter (`InsertMarkdown`,
//          `GetSource` / `ApplyMarkdown`): the browser has no markdown parser.
//          LIGHT DOM ONLY: y-prosemirror 1.3.7 breaks on remote edits inside a
//          shadow root (`_root.createRange is not a function`, P0 K12).
//          The editor libraries load on first use (vendor bundle), not with
//          the dashboard.
// Example: const el = document.createElement('tf-rich-editor');
//          el.configure({ addonId, readOnly: false, placeholder: '...', toolbar: true,
//                         mode: 'visual', onMode: (m) => {}, onStatus: (s) => {},
//                         onWikiLink: (title) => {}, linkCollection: () => coll,
//                         linkTitleField: 'title', dictationBlocked: null,
//                         onFocus: (focused) => {}, onReopen: () => {} });
//          el.setSlots({ aside: 'pin', meta: 'note-meta' });
//          el.setDocument({ noteId, handle });
// =============================================================================

import { I18n } from '/js/i18n.js';
import { placeChildren, setAttr, setText } from '../lib/dom-patch.js';
import { ApiBinary } from '/js/protocol/api-binary-shim.js';
import { docStore, loadEditorVendor } from '/js/lib/collab/doc-store.js';
import { attachmentId, buildSchema, initialDocument, plainTextOf } from '/js/lib/editor/schema.js';
import { editorCommands } from '/js/lib/editor/commands.js';
import { tableCommands, tablePlugins } from '/js/lib/editor/tables.js';
import { tableHandlesPlugin } from '/js/lib/editor/table-handles.js';
import { buildInputRules } from '/js/lib/editor/input-rules.js';
import { buildKeymap } from '/js/lib/editor/keymap.js';
import { contentRulesPlugin, markdownPastePlugin } from '/js/lib/editor/paste.js';
import { imagePlugin, bodyAnchor } from '/js/lib/editor/images.js';
import { uploadAddonFile, uploadErrorReason } from '/js/lib/addon-files.js';
import { attachmentImage, downloadAttachment, externalImage, saveExternalImage } from '/js/lib/collab/note-media.js';
import { readSource, insertMarkdown } from '/js/lib/collab/doc-tasks.js';
import { slashMenuPlugin } from '/js/lib/editor/slash-menu.js';
import { wikiLinkPlugin } from '/js/lib/editor/wikilinks.js';
import { nodeViews, imageErrorText, setCaptionEditable } from '/js/lib/editor/node-views.js';
import { EditorToolbar } from '/js/lib/editor/toolbar.js';
import { DictationSession, dictationPlugin } from '/js/lib/editor/dictation.js';
import { DictationDock } from '/js/lib/editor/dictation-dock.js';
import { SourcePreview } from '/js/lib/editor/source-preview.js';
import { VersionCompare } from '/js/lib/editor/version-compare.js';
import './tf-segmented.js';
import './tf-checkbox.js';
import './tf-menu.js';
import './tf-button.js';
import './tf-input.js';
import './tf-code-editor.js';
import { TfToast } from './tf-toast.js';

const t = (key, vars) => I18n.t(`sdk_runtime.${key}`, vars);

/// Document modes the editor offers.
const MODES = ['visual', 'source', 'reading'];
const MODE_ICONS = { visual: 'type', source: 'code', reading: 'book' };
// Notices that follow the room status (the others stay until acted on).
const STATUS_NOTICES = new Set([
  'rich_editor_outdated', 'rich_editor_closed', 'rich_editor_unavailable', 'rich_editor_offline', 'rich_editor_offline_source',
  'rich_editor_sync_refused', 'rich_editor_sync_unsendable', 'rich_editor_note_full_refused',
  'rich_editor_store_refused',
  'rich_editor_note_full', 'rich_editor_unindexed',
  'rich_editor_loading', 'rich_editor_updating', 'rich_editor_busy', 'rich_editor_open_failed',
  'rich_editor_paused',
]);
// Room states the status row names; `closed` / `outdated` speak through the notice.
const SAVE_STATES = new Set(['connecting', 'saving', 'saved', 'unsaved', 'offline']);
const WORD_COUNT_DELAY_MS = 300;
// Reading speed behind the status row's reading time (N02).
const WORDS_PER_MINUTE = 200;
// Wider than this, source mode shows the visual preview beside the source (N02).
const SPLIT_MIN_WIDTH = 900;
// Below this width the notes layout is the phone one (N10): the toolbar is
// shown only while the text has focus, docked above the on-screen keyboard.
const PHONE_QUERY = '(max-width: 720px)';

/// Puts text the user may lose on the clipboard, with a toast either way.
function copyText(text) {
  if (typeof text !== 'string') return;
  Promise.resolve()
    .then(() => globalThis.navigator.clipboard.writeText(text))
    .then(() => TfToast.show({ tone: 'success', title: t('rich_editor_sync_refused_copied') }))
    .catch(() => TfToast.show({ tone: 'danger', title: t('rich_editor_sync_refused_copy_failed') }));
}
// Notice of a source write-back Core did not confirm, by its outcome; any
// other refusal reads `rich_editor_source_refused`.
const SOURCE_NOT_SAVED = {
  read_only: 'rich_editor_source_read_only',
  stale: 'rich_editor_source_stale',
  unsent: 'rich_editor_source_unsent',
  no_answer: 'rich_editor_source_no_answer',
  note_full: 'rich_editor_source_note_full',
};
const SOURCE_NOTICES = new Set([...Object.values(SOURCE_NOT_SAVED), 'rich_editor_source_refused']);
const WORD = /[\p{L}\p{N}]+(?:['\u2019-][\p{L}\p{N}]+)*/gu;
const blockWordCounts = new WeakMap();

// ProseMirror shares unchanged immutable blocks between revisions. Words
// can cross mark boundaries inside one block, never a block separator.
function countWords(doc) {
  let total = 0;
  doc.forEach((block) => {
    let count = blockWordCounts.get(block);
    if (count === undefined) {
      count = 0;
      const text = block.textBetween(0, block.content.size, ' ', ' ');
      while (WORD.test(text)) count++;
      blockWordCounts.set(block, count);
    }
    total += count;
  });
  return total;
}

/// Two source hashes (Uint8Array) are the same.
function sameHash(a, b) {
  return a.length === b.length && a.every((byte, i) => byte === b[i]);
}

let _titleSchema = null;
function titleSchema(model) {
  if (!_titleSchema) {
    _titleSchema = new model.Schema({ nodes: { doc: { content: 'text*' }, text: {} }, marks: {} });
  }
  return _titleSchema;
}

/// Estimate the scrollbar before offscreen blocks get measured. Average
/// wrapped lines at three column widths distinguish short journals from
/// long prose without reading layout or annotating the copied markup.
function longDocumentLayout(doc) {
  let paragraphs = 0;
  let lists = 0;
  let items = 0;
  const columns = [46, 66, 96];
  const lines = [0, 0, 0];
  doc.forEach((block) => {
    if (block.type.name === 'paragraph') {
      paragraphs++;
      const length = Math.max(1, block.content.size);
      for (let i = 0; i < columns.length; i++) lines[i] += Math.ceil(length / columns[i]);
    } else if (block.type.name === 'bullet_list' || block.type.name === 'ordered_list') {
      lists++;
      items += block.childCount;
    }
  });
  const rows = lists ? items / lists : 1;
  const heights = lines.map((count) => (paragraphs ? count / paragraphs : 1).toFixed(2) + 'lh');
  return {
    class: 'tf-rich-editor__content tf-rich-editor__content--long',
    style: `--tf-editor-narrow:${heights[0]};--tf-editor-medium:${heights[1]};--tf-editor-wide:${heights[2]};`
      + `--tf-editor-list:calc(${rows.toFixed(2)}lh + ${((rows - 1) * 4).toFixed(2)}px)`,
  };
}

/// Old text offset `index` after a Yjs text delta.
function mapIndex(index, delta) {
  let oldPos = 0;
  let shift = 0;
  for (const op of delta) {
    if (oldPos > index) break;
    if (op.retain) {
      oldPos += op.retain;
    } else if (op.insert) {
      if (oldPos < index) shift += op.insert.length;
    } else if (op.delete) {
      if (oldPos < index) shift -= Math.min(op.delete, index - oldPos);
      oldPos += op.delete;
    }
  }
  return Math.max(0, index + shift);
}

class TfRichEditor extends HTMLElement {
  constructor() {
    super();
    this.options = {
      addonId: '',
      readOnly: false,
      placeholder: '',
      toolbar: true,
      mode: 'visual',
      onMode: null,
      onStatus: null,
      onWikiLink: null,
      linkCollection: null,
      linkTitleField: null,
      versionId: null,
      versionDoc: null,
      onVersion: null,
    };
    this.ref = null;
    // The document to show again when the element is re-attached.
    this.detachedRef = null;
    // Doc mode (`RichEditor.doc_id`): the view PanelDocs published last
    // (`{ phase, entry, doc, pendingTitle, retry, shelf }`); the store keeps
    // the entry, this element only shows it.
    this.docView = null;
    // The panel's versions set aside of notes not shown (`view.shelf`).
    this.shelf = null;
    this.unsubShelf = null;
    this.shelfRows = new Map();
    this.viewDoc = null;
    this.entry = null;
    this.unsubEntry = null;
    this.vendor = null;
    this.view = null;
    this.boundDoc = null;
    this.titleView = null;
    // What `refreshEditable` last applied, and to which views.
    this.refreshed = null;
    this.titleTeardown = null;
    this.toolbar = null;
    this.editing = null;
    // Dictation (N03): the session of the shown note and its dock.
    this.dictation = null;
    // Sessions not yet disposed: the live one and earlier ones still waiting
    // for their last answers.
    this.dictations = new Set();
    this.dictationDock = null;
    this.dictationPrompt = null;
    this.dictationState = 'ended';
    this.wordTimer = null;
    this.unsupported = false;
    // Source mode: { entry, editor, base, original, unwatch } while shown.
    this.source = null;
    // i18n key of the notice shown above the body, or null.
    this.notice = null;
    this.noticeButtons = new Map();
    this.bindSeq = 0;
    this.slots = null;
    this.built = false;
    this.onClick = (event) => this.clicked(event);
    this.docked = false;
    this.dockFrame = 0;
    this.onFocusIn = (event) => this.focusIn(event);
    this.onFocusOut = (event) => this.focusOut(event);
    this.onKeyDown = (event) => this.keyDown(event);
    this.onViewport = () => this.scheduleDock();
    // A window narrowed or widened past the phone width while the text has focus.
    this.onPhone = () => this.dock(!!this.phone?.matches && this.options.toolbar !== false
      && this.isEditable() && !!this.view?.hasFocus());
    this.phone = null;
    this.onResize = () => this.syncSplit();
    this.resize = null;
    // The comparison with a version picked in the history (N08), its
    // document and version list as last seen, and the live-change hook.
    this.compare = null;
    this.compareDoc = null;
    this.compareVersions = null;
    this.onCompareUpdate = () => this.compare?.liveChanged();
  }

  connectedCallback() {
    if (!this.built) this.build();
    if (typeof ResizeObserver === 'function') {
      this.resize = new ResizeObserver(this.onResize);
      this.resize.observe(this);
    }
    this.phone = typeof globalThis.matchMedia === 'function' ? globalThis.matchMedia(PHONE_QUERY) : null;
    this.phone?.addEventListener('change', this.onPhone);
    if (this.detachedRef) {
      const ref = this.detachedRef;
      this.detachedRef = null;
      this.setDocument(ref);
    }
    if (this.docView && !this.entry) {
      const view = this.docView;
      this.docView = null;
      this.viewDoc = null;
      this.showView(view);
    }
  }

  disconnectedCallback() {
    this.resize?.disconnect();
    this.resize = null;
    this.phone?.removeEventListener('change', this.onPhone);
    this.phone = null;
    this.dock(false);
    if (this.docView) {
      // Only the views go: PanelDocs decides when the document is hidden.
      this.bindSeq++;
      this.unbind();
      this.bindShelf(null);
      return;
    }
    const ref = this.ref;
    this.setDocument(null);
    this.detachedRef = ref;
  }

  build() {
    this.built = true;
    this.classList.add('tf-rich-editor');
    // Only this area scrolls: the panes around the editor stay put and the
    // status row stays below it. Menus and the bubble are placed inside
    // `page`, which scrolls with the text, so their offsets stay valid.
    this.scrollHost = document.createElement('div');
    this.scrollHost.className = 'tf-rich-editor__scroll';
    this.page = document.createElement('div');
    this.page.className = 'tf-rich-editor__page';
    const head = document.createElement('div');
    head.className = 'tf-rich-editor__head';
    // Addon slots live beside the ProseMirror views, never inside them, so
    // neither view sees, re-renders or removes the addon's fragments.
    this.asideHost = document.createElement('div');
    this.asideHost.className = 'tf-rich-editor__aside';
    this.metaHost = document.createElement('div');
    this.metaHost.className = 'tf-rich-editor__meta';
    this.toolbarHost = document.createElement('div');
    this.toolbarHost.className = 'tf-rich-editor__toolbar-host';
    // Phone (N10): ends the editing session, which puts the keyboard and the
    // docked toolbar away. It must not take the focus first, or the blur
    // would leave the dock up for a toolbar control.
    this.dockHide = document.createElement('tf-button');
    this.dockHide.className = 'tf-rich-editor__dock-hide';
    this.dockHide.setAttribute('variant', 'ghost');
    this.dockHide.setAttribute('icon', 'chevron-down');
    this.dockHide.setAttribute('aria-label', t('rich_editor_hide_keyboard'));
    this.dockHide.addEventListener('mousedown', (event) => event.preventDefault());
    this.dockHide.addEventListener('click', () => {
      this.view?.dom.blur();
      this.dock(false);
    });
    this.titleHost = document.createElement('div');
    this.titleHost.className = 'tf-rich-editor__title';
    this.noticeHost = document.createElement('div');
    this.noticeHost.className = 'tf-rich-editor__notice';
    this.noticeHost.hidden = true;
    this.noticeText = document.createElement('span');
    this.noticeHost.append(this.noticeText);
    this.shelfHost = document.createElement('div');
    this.shelfHost.className = 'tf-rich-editor__shelf';
    this.shelfHost.hidden = true;
    this.shelfHead = document.createElement('div');
    this.shelfHead.className = 'tf-rich-editor__shelf-head';
    this.shelfHost.append(this.shelfHead);
    this.bodyHost = document.createElement('div');
    this.bodyHost.className = 'tf-rich-editor__body';
    this.sourceHost = document.createElement('div');
    this.sourceHost.className = 'tf-rich-editor__source';
    this.sourceHost.hidden = true;
    this.statusHost = document.createElement('div');
    this.statusHost.className = 'tf-rich-editor__status';
    this.words = document.createElement('span');
    this.words.className = 'tf-rich-editor__words';
    this.readTime = document.createElement('span');
    this.readTime.className = 'tf-rich-editor__read-time';
    this.readTime.hidden = true;
    this.version = document.createElement('span');
    this.version.className = 'tf-rich-editor__version';
    this.version.hidden = true;
    this.saveState = document.createElement('span');
    this.saveState.className = 'tf-rich-editor__save-state';
    this.saveState.setAttribute('role', 'status');
    this.modeSwitch = document.createElement('tf-segmented');
    this.modeSwitch.setAttribute('size', 'xs');
    this.modeSwitch.setAttribute('aria-label', t('rich_editor_mode'));
    for (const mode of MODES) {
      const option = document.createElement('option');
      option.value = mode;
      option.setAttribute('icon', MODE_ICONS[mode]);
      option.textContent = t(`rich_editor_mode_${mode}`);
      this.modeSwitch.append(option);
    }
    this.modeSwitch.addEventListener('change', (event) => {
      const mode = event.detail?.value;
      if (MODES.includes(mode) && typeof this.options.onMode === 'function') this.options.onMode(mode);
    });
    const spacer = document.createElement('span');
    spacer.className = 'tf-rich-editor__status-spacer';
    this.statusHost.append(this.words, this.readTime, this.version, this.saveState, spacer, this.modeSwitch);
    head.append(this.titleHost, this.asideHost);
    this.page.append(head, this.metaHost, this.toolbarHost, this.noticeHost, this.shelfHost, this.bodyHost, this.sourceHost);
    this.scrollHost.append(this.page);
    this.compareHost = document.createElement('div');
    this.compareHost.className = 'tf-rich-editor__compare';
    this.compareHost.hidden = true;
    this.replaceChildren(this.scrollHost, this.compareHost, this.statusHost);
    this.addEventListener('click', this.onClick);
    this.addEventListener('focusin', this.onFocusIn);
    this.addEventListener('focusout', this.onFocusOut);
    this.addEventListener('keydown', this.onKeyDown);
    this.addEventListener('keydown', (event) => {
      if (event.key === 'Enter' && this.openAttachment(event)) event.stopPropagation();
    }, true);
    this.applySlots();
    this.refreshStatus();
  }

  /// Names the panel slots the addon fills beside the title (`aside`) and
  /// under it (`meta`); a slot without a name is not shown.
  /// Built at once, not on attach: the slot containers must exist from the
  /// render, so later messages of the same commit find them.
  setSlots({ aside = null, meta = null } = {}) {
    this.slots = { aside, meta };
    if (this.built) this.applySlots();
    else this.build();
  }

  applySlots() {
    const slots = this.slots ?? { aside: null, meta: null };
    for (const [host, id] of [[this.asideHost, slots.aside], [this.metaHost, slots.meta]]) {
      if (id) host.setAttribute('data-slot-id', id);
      else host.removeAttribute('data-slot-id');
      host.hidden = !id;
    }
  }

  /// Options from the renderer; may be called again when a bound value changes.
  configure(options) {
    Object.assign(this.options, options);
    if (this.built) this.refreshStatus();
    this.refreshEditable();
    this.syncSourceMode();
    this.syncCompare();
  }

  mode() {
    return MODES.includes(this.options.mode) ? this.options.mode : 'visual';
  }

  refreshStatus() {
    const hidden = typeof this.options.onMode !== 'function';
    if (this.modeSwitch.hidden !== hidden) this.modeSwitch.hidden = hidden;
    if (this.modeSwitch.getAttribute('value') !== this.mode()) this.modeSwitch.setAttribute('value', this.mode());
  }

  /// Shows note `ref` ({noteId, handle}) or nothing (null).
  setDocument(ref) {
    const same = ref && this.ref && ref.noteId === this.ref.noteId && ref.handle === this.ref.handle;
    if (same) return;
    this.ref = ref;
    this.detachedRef = null;
    const seq = ++this.bindSeq;
    if (!ref) {
      this.unbind();
      return;
    }
    if (!this.built) this.build();
    Promise.all([docStore(), loadEditorVendor()])
      .then(([store, vendor]) => {
        if (seq !== this.bindSeq) return;
        this.vendor = vendor;
        const entry = store.acquire(this.options.addonId, ref.noteId, ref.handle);
        if (entry !== this.entry) {
          this.unbind();
          this.entry = entry;
          this.unsubEntry = entry.subscribe(() => this.entryChanged());
        } else {
          // Same note under a new handle: the acquire above added a reference.
          store.release(entry);
        }
        this.entryChanged();
      })
      .catch((e) => console.error('[tf-rich-editor] open failed:', e?.message ?? e));
  }

  unbind() {
    this.destroyViews();
    setAttr(this.saveState, 'hidden', true);
    if (this.version && !this.version.hidden) this.version.hidden = true;
    if (this.unsubEntry) this.unsubEntry();
    this.unsubEntry = null;
    if (this.entry) {
      const entry = this.entry;
      this.entry = null;
      if (!this.docView) docStore().then((store) => store.release(entry)).catch(() => {});
    }
  }

  /// Doc mode: shows what PanelDocs decided for the panel's document
  /// (SPEC §2.6). A new document unpins the previous entry at once; until the
  /// entry holds Core's state the title place shows `pendingTitle`.
  showView(view) {
    if (!this.built) this.build();
    const seq = ++this.bindSeq;
    this.bindShelf(view?.shelf ?? null);
    if (!view) {
      this.unbind();
      this.docView = null;
      this.viewDoc = null;
      this.showPendingTitle(null);
      return;
    }
    this.docView = view;
    const entry = view.entry && !view.entry.destroyed ? view.entry : null;
    if (view.doc !== this.viewDoc || entry !== this.entry) {
      if (this.entry || view.doc !== this.viewDoc) this.unbind();
      this.viewDoc = view.doc;
      // The store may publish the complete document before the dynamic
      // import resolves. Subscribe only once it can be mounted.
      if (entry && this.vendor) {
        this.entry = entry;
        this.unsubEntry = entry.subscribe(() => this.entryChanged());
      }
    }
    if (!this.vendor) {
      this.showPendingTitle(view.pendingTitle);
      this.phaseNotice();
      loadEditorVendor()
        .then((vendor) => {
          if (seq !== this.bindSeq || this.docView !== view) return;
          this.vendor = vendor;
          this.showView(view);
        })
        .catch((e) => console.error('[tf-rich-editor] editor unavailable:', e?.message ?? e));
      return;
    }
    if (this.entry) {
      this.entryChanged();
      return;
    }
    this.showPendingTitle(view.pendingTitle);
    if (!this.phaseNotice()) this.hideNotice();
    this.refreshEditable();
    if (view.phase === 'loading') this.options.onStatus?.('connecting');
  }

  /// Follows the panel's versions set aside of notes not shown (§2.5): each
  /// can be copied or discarded here, while its note is hidden and also
  /// while editing is paused.
  bindShelf(shelf) {
    if (shelf === this.shelf) {
      this.renderShelf();
      return;
    }
    if (this.unsubShelf) this.unsubShelf();
    this.unsubShelf = null;
    this.shelf = shelf;
    if (shelf) this.unsubShelf = shelf.subscribe(() => this.renderShelf());
    this.renderShelf();
  }

  renderShelf() {
    if (!this.built) return;
    // Titles are read from the documents: only once the editor libraries
    // are loaded.
    const entries = this.shelf && this.vendor ? this.shelf.list() : [];
    if (!entries.length && !this.shelfRows.size) return;
    const next = new Map();
    const order = [this.shelfHead];
    for (const entry of entries) {
      // A reopened document can reuse a key. Bind recovery actions to the
      // exact object that owns the pending version, never to its position.
      const record = this.shelfRows.get(entry) ?? this.createShelfRow(entry);
      next.set(entry, record);
      order.push(record.row);
      setText(record.name, entry.shelvedTitle() || t('rich_editor_untitled'));
      setAttr(record.copy, 'label', t('rich_editor_sync_refused_copy'));
      setAttr(record.discard, 'label', t('rich_editor_source_discard'));
    }
    for (const [entry, record] of this.shelfRows) {
      if (!next.has(entry)) record.row.remove();
    }
    this.shelfRows = next;
    setText(this.shelfHead, entries.length ? t('rich_editor_shelf_title', { count: entries.length }) : '');
    placeChildren(this.shelfHost, order);
    setAttr(this.shelfHost, 'hidden', !entries.length);
  }

  createShelfRow(entry) {
    const row = document.createElement('div');
    row.className = 'tf-rich-editor__shelf-row';
    const name = document.createElement('span');
    name.className = 'tf-rich-editor__shelf-name';
    const button = (onClick) => {
      const b = document.createElement('tf-button');
      b.setAttribute('variant', 'ghost');
      b.setAttribute('size', 'sm');
      b.addEventListener('click', onClick);
      return b;
    };
    const copy = button(() => copyText(entry.shelvedText()));
    const discard = button(() => entry.discardShelved());
    row.append(name, copy, discard);
    return { row, name, copy, discard };
  }

  /// The title place before the entry holds Core's state.
  showPendingTitle(text) {
    if (!this.built || this.titleView || this.unsupported) return;
    if (typeof text === 'string' && text) {
      let span = this.titleHost.firstElementChild;
      if (!span?.classList.contains('tf-rich-editor__title-pending')) {
        span = document.createElement('span');
        span.className = 'tf-rich-editor__title-content tf-rich-editor__title-pending';
        this.titleHost.replaceChildren(span);
      }
      setText(span, text);
    } else if (this.titleHost.firstChild) {
      this.titleHost.replaceChildren();
    }
  }

  /// The notice of a doc-mode phase other than a live handle, or of edits
  /// held back while too much waits unsaved. False when there is none.
  phaseNotice() {
    const view = this.docView;
    if (!view) return false;
    const retry = typeof view.retry === 'function'
      ? [{ key: 'rich_editor_retry', onClick: () => view.retry() }]
      : [];
    switch (view.phase) {
      case 'loading':
        this.showNotice('rich_editor_loading', false);
        return true;
      case 'updating':
        this.showNotice('rich_editor_updating', false);
        return true;
      case 'unavailable':
        this.showNotice('rich_editor_unavailable', false, retry);
        return true;
      case 'busy':
        this.showNotice('rich_editor_busy', false, retry);
        return true;
      case 'retry':
        this.showNotice('rich_editor_open_failed', false, retry);
        return true;
      default:
        if (this.entry && this.entry.docMode && this.entry.store.editPaused) {
          this.showNotice('rich_editor_paused', false);
          return true;
        }
        return false;
    }
  }

  entryChanged() {
    const entry = this.entry;
    if (!entry) return;
    if (typeof this.options.onStatus === 'function') this.options.onStatus(entry.status);
    // Publishing the status can synchronously close or replace this view.
    if (this.entry !== entry || entry.destroyed) return;
    // The entry started over from Core's document (`syncRefused`): views
    // bound to the doc it set aside are rebuilt on the new one.
    if (this.boundDoc && this.boundDoc !== entry.ydoc) this.destroyViews();
    if (entry.status === 'outdated') this.showNotice('rich_editor_outdated', true);
    else if (entry.status === 'sync_refused') this.syncRefused(entry);
    else if (entry.status === 'closed') this.showNotice('rich_editor_closed', false);
    else if (entry.status === 'unavailable') this.noteUnavailable();
    else if (entry.status === 'offline' && entry.editable) {
      this.showNotice(entry.sourceDraft ? 'rich_editor_offline_source' : 'rich_editor_offline', false);
    } else if (entry.sourceDraft?.state === 'refused') this.sourceNotSaved(entry);
    else if (this.phaseNotice()) {
      // The doc-mode phase speaks (loading, updating, refused, paused).
    } else if (entry.full) this.showNotice('rich_editor_note_full', false);
    else if (entry.unindexed) this.showNotice('rich_editor_unindexed', false);
    else if (!this.unsupported && (STATUS_NOTICES.has(this.notice) || SOURCE_NOTICES.has(this.notice))) this.hideNotice();
    this.showSaveState(entry);
    if (this.version.hidden !== !entry.versionHead) this.version.hidden = !entry.versionHead;
    if (entry.versionHead) {
      const label = t('rich_editor_version', { n: entry.versionHead });
      setText(this.version, label);
    }
    if (entry.ready && !this.view && !this.unsupported) this.mount();
    else if (!entry.ready && this.docView) this.showPendingTitle(this.docView.pendingTitle);
    // Source mode shows the draft as it stood: once a save ends (written or
    // refused) or a restore reopens it, the view reads the note again.
    const draftState = entry.sourceDraft?.state ?? null;
    const held = (state) => state === 'saving' || state === 'refused';
    if (this.source && this.source.draftState !== draftState && (held(this.source.draftState) || held(draftState))) {
      this.leaveSource(false);
      this.syncSourceMode();
    }
    this.refreshEditable();
    this.syncCompare();
  }

  /// Shows the comparison while a version is picked and the note is open
  /// for writing (Core gives the history to a `Write` handle only). In doc
  /// mode the picked version belongs to `versionDoc`: during a switch the
  /// options already name the next note while the entry is still the last
  /// one, and a version must never be fetched through another note's handle.
  syncCompare() {
    const entry = this.entry;
    const id = this.options.versionId;
    const docOk = this.options.versionDoc == null || entry?.docId === this.options.versionDoc;
    if (!id || !entry || !docOk || entry.access !== 'write' || !this.view || this.unsupported) {
      this.closeCompare();
      return;
    }
    if (!this.compare) {
      this.compare = new VersionCompare({
        vendor: this.vendor,
        schema: this.view.state.schema,
        t,
        entry,
        current: () => ({ doc: this.view.state.doc, title: entry.ydoc.getText('title').toString() }),
        onSelect: (next) => this.options.onVersion?.(next),
        onClose: () => this.options.onVersion?.(null),
      });
      this.compareHost.replaceChildren(this.compare.element);
      this.compareHost.hidden = false;
      this.classList.add('tf-rich-editor--compare');
      this.compareVersions = entry.versions;
    }
    if (this.compareDoc !== entry.ydoc) {
      this.compareDoc?.off('update', this.onCompareUpdate);
      this.compareDoc = entry.ydoc;
      this.compareDoc.on('update', this.onCompareUpdate);
      this.compare.liveChanged();
    }
    if (this.compareVersions !== entry.versions) {
      this.compareVersions = entry.versions;
      this.compare.versionsChanged();
    }
    this.compare.show(id);
  }

  closeCompare() {
    if (!this.compare) return;
    this.compareDoc?.off('update', this.onCompareUpdate);
    this.compareDoc = null;
    this.compareVersions = null;
    this.compare.destroy();
    this.compare = null;
    this.compareHost.hidden = true;
    this.classList.remove('tf-rich-editor--compare');
  }

  isEditable() {
    return !!this.entry && this.entry.editable && !this.options.readOnly && this.mode() === 'visual'
      && !this.unsupported;
  }

  refreshEditable() {
    const editable = this.isEditable();
    this.classList.toggle('tf-rich-editor--readonly', !editable);
    this.classList.toggle('tf-rich-editor--reading', this.mode() === 'reading');
    if (this.source) this.refreshSourceReadOnly();
    // Reading or source mode, a read-only note or an addon that took
    // dictation away: listening stops, what was said is still written.
    if (this.dictation && this.dictation.state !== 'ended' && !this.dictationAvailable()) this.dictation.stop();
    this.syncDictationPrompt();
    if (!this.view) return;
    // Every change of the entry or of a bound option comes through here, and
    // ProseMirror redraws its decorations on each setProps: only what the
    // views or the bars show differently is refreshed.
    const { view, titleView } = this;
    const seen = this.refreshed;
    const { placeholder } = this.options;
    const same = seen?.view === view && seen.titleView === titleView && seen.editable === editable;
    // Both views and their captions already read the current options while
    // mounting. Even an empty setProps synchronizes the entire Yjs binding.
    if (seen && (!same || seen.placeholder !== placeholder)) view.setProps({});
    if (seen && !same) {
      // Image captions are edited outside ProseMirror's own editing.
      for (const caption of this.bodyHost.querySelectorAll('.tf-rich-editor__image-caption')) setCaptionEditable(caption, editable);
      titleView?.setProps({});
    }
    const bars = this.toolbarState();
    const toolbar = [bars.editable, bars.focused, bars.inert, this.dictationAvailable(), this.dictationBlocked()].join();
    if (!same || seen.toolbar !== toolbar) this.toolbar?.update(view.state, bars);
    this.refreshed = { view, titleView, editable, placeholder, toolbar };
    // A grant or mode can change under a focused view without a focusout.
    if (!editable && seen?.editable) {
      this.dock(false);
      this.options.onFocus?.(false);
    } else if (editable && seen && !seen.editable && view.hasFocus()) {
      this.onPhone();
      this.options.onFocus?.(true);
    }
  }

  toolbarState() {
    const shown = this.options.toolbar !== false;
    return {
      editable: this.isEditable() && shown,
      focused: !!this.view && this.view.hasFocus(),
      // Source mode of a note the user may edit keeps the row where it was.
      inert: shown && this.mode() === 'source' && !!this.entry?.editable && !this.options.readOnly && !this.unsupported,
    };
  }

  /// Save state of the note in the status row; offline says whether edits
  /// made here are still waiting in this tab.
  showSaveState(entry) {
    const state = SAVE_STATES.has(entry.status) ? entry.status : null;
    const waiting = entry.pending.length || entry.sourceDraft;
    const key = state === 'offline' && waiting ? 'rich_editor_state_offline_pending' : state && `rich_editor_state_${state}`;
    // An addon meta row under the title shows the save state itself (N01).
    const hidden = !key || !!this.slots?.meta;
    if (this.saveState.hidden !== hidden) this.saveState.hidden = hidden;
    if (this.saveState.dataset.state !== (state ?? '')) this.saveState.dataset.state = state ?? '';
    // This is a live region. Replacing identical text can announce it again.
    const label = key ? t(key) : '';
    setText(this.saveState, label);
  }

  /// Word count of the body, a moment after the last change.
  scheduleWordCount() {
    if (this.wordTimer !== null) return;
    this.wordTimer = setTimeout(() => {
      this.wordTimer = null;
      if (!this.view) return;
      const count = countWords(this.view.state.doc);
      const words = t('rich_editor_words', { count });
      const time = t('rich_editor_read_time', { count: Math.max(1, Math.round(count / WORDS_PER_MINUTE)) });
      setText(this.words, words);
      if (this.readTime.hidden !== (count === 0)) this.readTime.hidden = count === 0;
      setText(this.readTime, time);
    }, WORD_COUNT_DELAY_MS);
  }

  bindToolbar(commands, tables, wiki, images) {
    if (this.toolbar) {
      this.toolbar.bind(wiki, images);
      return;
    }
    this.toolbar = new EditorToolbar({
      vendor: this.vendor, t, commands, tables, wiki, images, view: () => this.view, host: this.page,
      dictation: {
        available: () => this.dictationAvailable(),
        blocked: () => this.dictationBlocked(),
        active: () => !!this.dictation && this.dictation.state !== 'ended',
        toggle: () => this.toggleDictation(),
      },
    });
    this.toolbarLanguage = I18n.getLanguage();
    this.toolbarHost.replaceChildren(this.toolbar.element, this.dockHide);
    this.page.append(this.toolbar.bubble);
  }

  // These plugins refer to the editor and its schema. Their mutable state
  // belongs to each EditorState or plugin view. Keep the document, its
  // history, pending uploads and presence out of these closures.
  editingPlugins(schema) {
    const vendor = this.vendor;
    const { state } = vendor;
    const commands = editorCommands(vendor, schema);
    const tables = tableCommands(vendor, schema);
    // Toolbar state and the word count follow the document; neither touches
    // the DOM unless something it shows changed.
    const chromePlugin = new state.Plugin({
      view: () => ({
        update: (v, prev) => {
          if (this.toolbar) this.toolbar.update(v.state, this.toolbarState());
          if (!v.state.doc.eq(prev.doc)) this.scheduleWordCount();
        },
      }),
      props: {
        handleDOMEvents: {
          focus: (v) => {
            if (this.toolbar) this.toolbar.update(v.state, this.toolbarState());
            return false;
          },
          blur: () => {
            if (this.toolbar) this.toolbar.hideBubble();
            return false;
          },
        },
      },
    });
    return {
      commands, tables,
      input: [
        buildInputRules(vendor, schema),
        ...buildKeymap(vendor, { commands, tables, schema, flush: () => this.entry?.flush() }),
        ...tablePlugins(vendor),
      ],
      content: [
        contentRulesPlugin(vendor, schema),
        vendor.gapcursor.gapCursor(),
        vendor.dropcursor.dropCursor({ color: false, class: 'tf-rich-editor__dropcursor' }),
      ],
      chromePlugin,
      dictation: dictationPlugin(vendor, () => this.dictation),
    };
  }

  mount() {
    const { Y, yPm, state, view } = this.vendor;
    const entry = this.entry;
    this.boundDoc = entry.ydoc;
    this.mountSession = ApiBinary.sessionGeneration();
    const schema = buildSchema(this.vendor.model);
    const initial = initialDocument(Y, entry.ydoc, schema);
    if (!initial.doc) {
      // Binding y-prosemirror now would delete what this page does not know
      // from the shared document, for everybody.
      this.unsupported = true;
      console.warn('[tf-rich-editor] document needs a newer editor:', initial.problem);
      this.showNotice('rich_editor_outdated', true);
      const pre = document.createElement('pre');
      pre.className = 'tf-rich-editor__fallback';
      pre.textContent = plainTextOf(Y, entry.ydoc);
      this.bodyHost.replaceChildren(pre);
      this.titleHost.textContent = entry.ydoc.getText('title').toString();
      return;
    }
    const vendor = this.vendor;
    const editable = () => this.isEditable();
    if (this.toolbar && this.toolbarLanguage !== I18n.getLanguage()) {
      this.toolbar.destroy();
      this.toolbar = null;
    }
    this.editing ??= this.editingPlugins(schema);
    const { commands, tables } = this.editing;
    const wiki = wikiLinkPlugin(vendor, this.page, schema, {
      t,
      enabled: editable,
      collection: () => (typeof this.options.linkCollection === 'function' ? this.options.linkCollection() : null),
      titleField: () => this.options.linkTitleField,
      currentId: () => this.viewDoc ?? this.ref?.noteId ?? null,
    });
    const images = imagePlugin(vendor, schema, {
      t,
      editable,
      upload: (file, onProgress, signal) => this.uploadImage(entry, file, onProgress, signal),
      failed: (file, error) => this.imageFailed(file, error),
    });
    const slash = slashMenuPlugin(vendor, this.page, schema, {
      t, commands, tables, wiki, enabled: editable, pickImage: () => this.toolbar?.pickImage(),
    });
    this.bindToolbar(commands, tables, wiki, images);
    let layout;
    let blockSize = 0;
    const placeholderPlugin = new state.Plugin({
      props: {
        attributes: (s) => {
          if (s.doc.childCount >= 128) {
            // A paste or a version restore can replace most of the text.
            // Typing should keep the existing estimate and scrollbar.
            const average = s.doc.content.size / s.doc.childCount;
            if (!layout || Math.abs(average - blockSize) > blockSize / 2) {
              layout = longDocumentLayout(s.doc);
              blockSize = average;
            }
            return layout;
          }
          layout = null;
          const first = s.doc.firstChild;
          const empty = s.doc.childCount === 1 && first.type.name === 'paragraph' && first.content.size === 0;
          return empty && this.options.placeholder
            ? { class: 'tf-rich-editor__content tf-rich-editor__content--empty', 'data-placeholder': this.options.placeholder }
            : { class: 'tf-rich-editor__content' };
        },
      },
    });
    const plugins = [
      yPm.ySyncPlugin(initial.body, { mapping: initial.mapping }),
      yPm.yCursorPlugin(entry.presence.awareness),
      yPm.yUndoPlugin(),
      // Typed menus first: while one is open it owns the arrows, Enter and Tab.
      wiki,
      slash,
      ...this.editing.input,
      tableHandlesPlugin(vendor, this.page, { t, tables, editable }),
      images,
      markdownPastePlugin(vendor, {
        editable,
        ready: () => entry.writable,
        insert: (text, index, selection) => this.insertMarkdown(entry, text, index, selection),
      }),
      ...this.editing.content,
      placeholderPlugin,
      this.editing.chromePlugin,
      this.editing.dictation,
    ];
    // The view is built detached and attached once whole: ProseMirror sets
    // contenteditable on its root before rendering the document, and on a
    // connected root that forced a style recalc of the page per editor.
    this.view = new view.EditorView(() => {}, {
      state: state.EditorState.create({ schema, plugins, doc: initial.doc }),
      // y-prosemirror 1.3.7 defers a cursor refresh after a presence change
      // and dispatches it even when the view was destroyed meanwhile (its
      // guard reads a binding flag nothing sets): a destroyed view takes
      // nothing instead of throwing.
      dispatchTransaction(tr) {
        if (!this.isDestroyed) this.updateState(this.state.apply(tr));
      },
      editable,
      nodeViews: nodeViews({
        t,
        editable,
        media: this.mediaOf(entry),
        ySync: yPm.ySyncPluginKey,
        NodeSelection: state.NodeSelection,
      }),
    });
    this.bodyHost.append(this.view.dom);
    this.scheduleWordCount();
    this.mountTitle();
    this.syncSourceMode();
  }

  // ---------------------------------------------------------------------------
  // Images and pasted markdown
  // ---------------------------------------------------------------------------

  /// Image bytes of `entry`'s note, read through Core.
  mediaOf(entry) {
    return {
      attachment: (fileId) => attachmentImage(entry, fileId),
      external: (url) => externalImage(entry, url),
      save: (url) => saveExternalImage(entry, url),
    };
  }

  /// Uploads one image as an attachment of `entry`'s note (Write handle) and
  /// resolves with its file id; `signal` is the cancel of its upload card.
  /// An upload of a session that ended (logout, another user) stops at once,
  /// and the uploads queued behind it never start.
  uploadImage(entry, file, onProgress, signal) {
    const ended = () => ApiBinary.sessionGeneration() !== this.mountSession;
    const aborted = () => Object.assign(new Error('aborted'), { code: 'aborted' });
    if (ended()) return Promise.reject(aborted());
    if (!entry.writable) return Promise.reject(Object.assign(new Error('offline'), { code: 'offline' }));
    const stop = new AbortController();
    const cancel = () => stop.abort();
    signal.addEventListener('abort', cancel, { once: true });
    const offSession = ApiBinary.onSessionChange(cancel);
    return uploadAddonFile({
      addonId: entry.addonId,
      blob: file,
      filename: file.name || 'image',
      mime: file.type,
      collabHandle: entry.handle,
      onProgress,
      signal: stop.signal,
    }).then((fileId) => {
      if (ended()) throw aborted();
      return fileId;
    }).finally(() => {
      offSession();
      signal.removeEventListener('abort', cancel);
    });
  }

  imageFailed(file, error) {
    // The session it belonged to ended: nobody is told about it any more.
    if (error?.code === 'aborted') return;
    const local = error?.code === 'not_displayable' || error?.code === 'offline' || error?.code === 'over_limit';
    TfToast.show({
      tone: 'danger',
      title: t('rich_editor_image_upload_failed', { name: file?.name || '' }),
      message: imageErrorText(t, { code: local ? error.code : uploadErrorReason(error) }),
    });
  }

  /// Sends pasted markdown to Core, to go before top-level block `index`;
  /// `selection` (the replaced selection) is deleted in the same write, so a
  /// refused paste changes nothing.
  insertMarkdown(entry, text, index, selection) {
    const { Y, yPm } = this.vendor;
    const sync = yPm.ySyncPluginKey.getState(this.view.state);
    const at = Y.encodeRelativePosition(bodyAnchor(Y, sync, index));
    insertMarkdown(entry, text, at, false, selection).then((outcome) => {
      if (outcome === 'note_full') TfToast.show({ tone: 'danger', title: t('rich_editor_note_full') });
      else if (outcome !== 'written') TfToast.show({ tone: 'danger', title: t('rich_editor_paste_failed') });
    });
  }

  // ---------------------------------------------------------------------------
  // Source mode: the note's canonical markdown in a code editor, a local copy;
  // leaving it writes the text back as one `ApplyMarkdown` against the hash it
  // was read with, so a note someone changed meanwhile is never overwritten.
  // ---------------------------------------------------------------------------

  /// Opens or closes source mode to match the mode option.
  syncSourceMode() {
    const want = this.mode() === 'source' && !!this.view && !this.unsupported;
    if (want && !this.source) this.enterSource();
    else if (!want && this.source) this.leaveSource(true);
  }

  othersInNote(entry) {
    const awareness = entry.presence?.awareness;
    if (!awareness) return false;
    for (const id of awareness.getStates().keys()) if (id !== awareness.clientID) return true;
    return false;
  }

  refreshSourceReadOnly() {
    const src = this.source;
    if (!src) return;
    const others = this.othersInNote(src.entry);
    // A draft being saved or refused is never edited over: the first must
    // land, the second waits for restore or discard.
    const savable = src.base !== null && src.entry.writable && !this.options.readOnly && !others
      && (src.draftState === null || src.draftState === 'editing');
    // Paused editing (§2.5) takes no new input; what was typed before the
    // pause is still written back when source mode closes.
    const writable = savable && !(src.entry.docMode && src.entry.store.editPaused);
    // The editor reports its text a moment after the last keystroke; what
    // was typed before it turns read-only is kept now.
    if (src.writable && !writable) this.keepSourceText(src);
    src.writable = writable;
    src.savable = savable;
    src.editor.readOnly = !writable;
    src.hint.hidden = !others;
  }

  /// Records the text of the source editor as this tab's draft. The text is
  /// local whether or not it may be sent now (offline, others in the note):
  /// only saving it needs write access.
  keepSourceText(src) {
    // Only an editor the user could type in holds text of theirs: a
    // read-only one shows Core's source (or a draft set aside) as read.
    if (src.base !== null && src.writable) src.entry.editSourceDraft(src.editor.value, src.base, src.original);
  }

  /// Shows the note's markdown source. Unsaved source text of this tab
  /// (`entry.sourceDraft`, kept by the store across note switches) is shown
  /// in place of the source read and keeps the hash it was read with, so a
  /// note someone changed meanwhile is never overwritten. A draft being
  /// saved or refused leaves the editor read-only on the source read now.
  enterSource() {
    const entry = this.entry;
    const editor = document.createElement('tf-code-editor');
    editor.setAttribute('language', 'markdown');
    editor.setAttribute('wrap', '');
    editor.setAttribute('aria-label', t('rich_editor_mode_source'));
    editor.readOnly = true;
    const hint = document.createElement('div');
    hint.className = 'tf-rich-editor__source-hint';
    hint.textContent = t('rich_editor_source_others');
    hint.hidden = true;
    // Wide panes (N02): the source on the left, Core's preview of it on the right.
    const sourcePane = document.createElement('div');
    sourcePane.className = 'tf-rich-editor__source-pane';
    const sourceLabel = document.createElement('div');
    sourceLabel.className = 'tf-rich-editor__split-label';
    sourceLabel.textContent = t('rich_editor_source_label');
    sourcePane.append(sourceLabel, editor);
    const split = document.createElement('div');
    split.className = 'tf-rich-editor__split';
    split.append(sourcePane);
    const src = {
      entry, editor, hint, split, preview: null, loaded: false,
      base: null, original: null, unwatch: null, writable: false, savable: false,
      draftState: entry.sourceDraft?.state ?? null,
    };
    const onPeers = () => this.refreshSourceReadOnly();
    const onChange = () => this.keepSourceText(src);
    entry.presence?.awareness.on('change', onPeers);
    editor.addEventListener('change', onChange);
    // The editor reports its text after a debounce; the store takes the
    // newest text itself before it decides anything about the draft.
    const offDraft = entry.addDraftSource(() => this.keepSourceText(src));
    src.unwatch = () => {
      entry.presence?.awareness.off('change', onPeers);
      editor.removeEventListener('change', onChange);
      offDraft();
    };
    this.source = src;
    if (SOURCE_NOTICES.has(this.notice) && src.draftState !== 'refused') this.hideNotice();
    this.sourceHost.replaceChildren(hint, split);
    this.sourceHost.hidden = false;
    this.bodyHost.hidden = true;
    // The source and its preview fill the pane from its top; a scroll kept
    // from the text would leave them above the visible part.
    this.scrollHost.scrollTop = 0;
    this.syncSplit();
    this.refreshEditable();
    readSource(entry)
      .then((source) => {
        if (this.source !== src) return;
        const draft = src.draftState === 'editing' ? entry.sourceDraft : null;
        if (draft) {
          src.base = draft.base;
          src.original = sameHash(draft.base, source.sha256) ? source.text : null;
          editor.value = draft.text;
        } else {
          src.base = source.sha256;
          src.original = source.text;
          editor.value = source.text;
        }
        src.loaded = true;
        src.preview?.start(editor.value);
        this.refreshSourceReadOnly();
      })
      .catch(() => {
        if (this.source !== src) return;
        this.showNotice('rich_editor_source_failed', false, [{
          key: 'rich_editor_image_retry',
          onClick: () => {
            this.hideNotice();
            this.leaveSource(false);
            this.syncSourceMode();
          },
        }]);
      });
  }

  /// Shows or drops the preview beside the source as the element is wide
  /// enough or not; nothing is asked of Core while it is not shown.
  syncSplit() {
    const src = this.source;
    const split = !!src && !!this.view && this.clientWidth > SPLIT_MIN_WIDTH;
    this.classList.toggle('tf-rich-editor--split', split);
    if (!src) return;
    if (split && !src.preview) {
      src.preview = new SourcePreview({
        vendor: this.vendor,
        schema: this.view.state.schema,
        entry: src.entry,
        t,
        editor: src.editor,
        nodeViews: nodeViews({ t, editable: () => false, media: this.mediaOf(src.entry) }),
      });
      src.split.append(src.preview.element);
      if (src.loaded) src.preview.start(src.editor.value);
    } else if (!split && src.preview) {
      src.preview.destroy();
      src.preview = null;
    }
  }

  /// Closes source mode; with `apply`, an edited draft is written back
  /// through the store, which keeps it until Core confirmed it. A draft
  /// being saved or refused is never sent again from here.
  leaveSource(apply) {
    const src = this.source;
    if (!src) return;
    this.source = null;
    src.unwatch();
    this.keepSourceText(src);
    src.preview?.destroy();
    src.preview = null;
    this.classList.remove('tf-rich-editor--split');
    this.sourceHost.replaceChildren();
    this.sourceHost.hidden = true;
    this.bodyHost.hidden = false;
    this.refreshEditable();
    if (apply && src.savable) src.entry.saveSourceDraft();
  }

  /// Source text Core did not take (the note changed meanwhile, the write
  /// was refused or the connection went), on this note or on one left
  /// before: it can be copied, opened again in source mode (with write
  /// access) or discarded.
  sourceNotSaved(entry) {
    const draft = entry.sourceDraft;
    const key = SOURCE_NOT_SAVED[draft.outcome] || 'rich_editor_source_refused';
    const actions = [
      {
        key: 'rich_editor_sync_refused_copy',
        onClick: () => copyText(entry.shelvedText()),
      },
      {
        key: 'rich_editor_source_discard',
        onClick: () => {
          this.hideNotice();
          entry.discardShelved();
        },
      },
    ];
    if (typeof this.options.onMode === 'function' && entry.access === 'write') {
      actions.unshift({
        key: 'rich_editor_source_restore',
        onClick: () => {
          this.hideNotice();
          // Leaving the editor commits an editing draft. A late read must
          // never turn a version set aside into a write on a hidden note.
          const { handle, epoch } = entry;
          const current = () => this.entry === entry && !entry.destroyed
            && entry.sourceDraft === draft && draft.state === 'refused';
          readSource(entry)
            .then((source) => {
              if (!current()) return;
              if (!entry.writable || entry.handle !== handle || entry.epoch !== epoch) {
                this.entryChanged();
                return;
              }
              entry.restoreSourceDraft(source.sha256, source.text);
              if (this.entry !== entry) return;
              if (this.mode() === 'source') this.syncSourceMode();
              else this.options.onMode?.('source');
            })
            .catch(() => { if (current()) this.entryChanged(); });
        },
      });
    }
    this.showNotice(key, false, actions);
  }

  /// Edits Core refused to take (write access withdrawn while they waited,
  /// more reconnects than one rejoin can vouch for, the note at its size
  /// limit, or the store refused a change the room had applied): the note
  /// shows
  /// Core's version and stays read-only until the user copied what they
  /// need and discarded their version.
  syncRefused(entry) {
    const key = {
      reconnects: 'rich_editor_sync_unsendable',
      note_full: 'rich_editor_note_full_refused',
      reset: 'rich_editor_store_refused',
    }[entry.refusedReason] || 'rich_editor_sync_refused';
    this.showNotice(key, false, [
      {
        key: 'rich_editor_sync_refused_copy',
        onClick: () => copyText(entry.shelvedText()),
      },
      {
        key: 'rich_editor_source_discard',
        onClick: () => {
          this.hideNotice();
          entry.discardShelved();
        },
      },
    ]);
  }

  mountTitle() {
    const { Y, model, state, view, keymap, simpleDiffStringWithCursor } = this.vendor;
    const entry = this.entry;
    const ytitle = entry.ydoc.getText('title');
    const schema = titleSchema(model);
    const origin = Symbol('tf-rich-editor-title');
    const undo = new Y.UndoManager(ytitle, { trackedOrigins: new Set([origin]) });
    const docOf = (text) => schema.node('doc', null, text ? [schema.text(text)] : []);
    let applyingRemote = false;
    const titleKeys = keymap.keymap({
      Enter: () => {
        if (this.view) this.view.focus();
        return true;
      },
      'Mod-z': () => { undo.undo(); return true; },
      'Mod-y': () => { undo.redo(); return true; },
      'Mod-Shift-z': () => { undo.redo(); return true; },
      'Mod-s': () => { entry.flush(); return true; },
    });
    // Built detached like the body (see mount).
    const titleView = new view.EditorView(() => {}, {
      state: state.EditorState.create({ schema, doc: docOf(ytitle.toString()), plugins: [titleKeys] }),
      editable: () => this.isEditable(),
      attributes: { class: 'tf-rich-editor__title-content', 'data-placeholder': t('rich_editor_untitled') },
      transformPastedText: (text) => text.replace(/\s*[\r\n]+\s*/g, ' '),
      dispatchTransaction: (tr) => {
        if (titleView.isDestroyed) return;
        const previous = titleView.state;
        titleView.updateState(previous.apply(tr));
        if (!tr.docChanged || applyingRemote) return;
        // Y.Text offsets are UTF-16. Keep surrogate pairs intact and anchor
        // repeated text at the writer's selection when edits race.
        const { index, remove, insert } = simpleDiffStringWithCursor(
          previous.doc.textContent,
          titleView.state.doc.textContent,
          Math.min(previous.selection.from, titleView.state.selection.from),
        );
        if (!remove && !insert) return;
        entry.ydoc.transact(() => {
          if (remove) ytitle.delete(index, remove);
          if (insert) ytitle.insert(index, insert);
        }, origin);
      },
    });
    const observer = (event, txn) => {
      if (txn.origin === origin) return;
      const { anchor, head } = titleView.state.selection;
      const text = ytitle.toString();
      const tr = titleView.state.tr.replaceWith(0, titleView.state.doc.content.size, docOf(text).content);
      const size = tr.doc.content.size;
      const a = Math.min(mapIndex(anchor, event.delta), size);
      const h = Math.min(mapIndex(head, event.delta), size);
      tr.setSelection(state.TextSelection.create(tr.doc, a, h));
      applyingRemote = true;
      try {
        titleView.dispatch(tr);
      } finally {
        applyingRemote = false;
      }
    };
    ytitle.observe(observer);
    this.titleHost.replaceChildren(titleView.dom);
    this.titleView = titleView;
    this.titleTeardown = () => {
      ytitle.unobserve(observer);
      undo.destroy();
    };
  }

  destroyViews() {
    const hadBody = this.view !== null;
    this.closeCompare();
    this.dock(false);
    this.endDictation();
    this.leaveSource(true);
    if (this.wordTimer !== null) clearTimeout(this.wordTimer);
    this.wordTimer = null;
    if (this.toolbar) {
      if (this.docView && this.isConnected) this.toolbar.unbind();
      else {
        this.toolbar.destroy();
        this.toolbar = null;
      }
    }
    if (this.view) this.view.destroy();
    if (this.titleView) this.titleView.destroy();
    if (this.titleTeardown) this.titleTeardown();
    this.view = null;
    this.boundDoc = null;
    this.titleView = null;
    this.refreshed = null;
    this.titleTeardown = null;
    this.wordTimer = null;
    this.unsupported = false;
    if (this.built) {
      this.titleHost.replaceChildren();
      this.bodyHost.replaceChildren();
      if (!this.toolbar) this.toolbarHost.replaceChildren();
      this.words.textContent = '';
      if (!this.readTime.hidden) this.readTime.hidden = true;
      this.hideNotice();
    }
    // Removing a focused editable need not dispatch focusout. The
    // keyboard bar must follow the next document's own focus.
    if (hadBody) this.options.onFocus?.(false);
  }

  // ---------------------------------------------------------------------------
  // Phone: the toolbar docked above the on-screen keyboard. The keyboard
  // shrinks only the visual viewport (iOS, Chrome's default), so a sticky or
  // fixed bar would stay behind it; the dock follows `visualViewport` instead.
  // ---------------------------------------------------------------------------

  focusIn(event) {
    if (!this.view || !this.isEditable() || !this.view.dom.contains(event.target)) return;
    if (this.phone?.matches && this.options.toolbar !== false) this.dock(true);
    this.options.onFocus?.(true);
  }

  focusOut(event) {
    const next = event.relatedTarget;
    // A toolbar button or one of its menus keeps the dock where it is, and
    // the text counts as focused while the user works its toolbar; the title
    // is not the text.
    if (next instanceof Element && (this.view?.dom.contains(next)
      || this.toolbarHost.contains(next) || next.closest('tf-menu'))) return;
    this.options.onFocus?.(false);
    this.dock(false);
  }

  dock(on) {
    if (on === this.docked) return;
    this.docked = on;
    this.classList.toggle('tf-rich-editor--docked', on);
    const vv = globalThis.visualViewport;
    if (on) {
      vv?.addEventListener('resize', this.onViewport);
      vv?.addEventListener('scroll', this.onViewport);
      this.placeDock();
      return;
    }
    vv?.removeEventListener('resize', this.onViewport);
    vv?.removeEventListener('scroll', this.onViewport);
    if (this.dockFrame) cancelAnimationFrame(this.dockFrame);
    this.dockFrame = 0;
    this.style.removeProperty('--tf-rich-editor-dock-bottom');
  }

  /// Viewport events come in bursts while the keyboard slides; one placement
  /// per frame is enough.
  scheduleDock() {
    if (this.dockFrame) return;
    this.dockFrame = requestAnimationFrame(() => {
      this.dockFrame = 0;
      if (this.docked) this.placeDock();
    });
  }

  placeDock() {
    const vv = globalThis.visualViewport;
    const hidden = vv ? document.documentElement.clientHeight - vv.offsetTop - vv.height : 0;
    this.style.setProperty('--tf-rich-editor-dock-bottom', `${Math.max(0, Math.round(hidden))}px`);
  }

  // ---------------------------------------------------------------------------
  // Dictation (N03): the microphone in the toolbar opens a session at the
  // caret; the dock floats over the bottom of the note (on a phone, a bar
  // above the keyboard and the docked toolbar).
  // ---------------------------------------------------------------------------

  dictationAvailable() {
    return this.hasAttribute('dictation') && !this.options.dictationBlocked && this.isEditable() && !!this.view;
  }

  /// Why dictation cannot start (the addon's text), shown on a disabled mic;
  /// null when the mic works or the note is not editable at all.
  dictationBlocked() {
    const reason = this.options.dictationBlocked;
    return reason && this.isEditable() && this.view ? reason : null;
  }

  // The host can offer a microphone for one document. An addon state
  // change or even a pre-authorized browser must never start it by itself.
  syncDictationPrompt() {
    const id = this.options.dictationPrompt;
    if (!id || id !== this.entry?.docId || !this.dictationAvailable() || this.dictationState !== 'ended') {
      this.dictationPrompt?.remove();
      this.dictationPrompt = null;
      return;
    }
    if (this.dictationPrompt?.docId === id) return;
    this.dictationPrompt?.remove();
    const prompt = document.createElement('div');
    prompt.docId = id;
    prompt.className = 'tf-rich-editor__notice tf-rich-editor__dictation-prompt';
    const start = document.createElement('tf-button');
    start.setAttribute('variant', 'primary');
    start.setAttribute('icon', 'mic');
    start.textContent = t('rich_editor_dictation_start');
    start.addEventListener('click', (event) => {
      if (!event.isTrusted || this.entry?.docId !== id || this.dictationPrompt !== prompt) return;
      this.toggleDictation();
    });
    const cancel = document.createElement('tf-button');
    cancel.setAttribute('variant', 'ghost');
    cancel.textContent = t('rich_editor_link_cancel');
    cancel.addEventListener('click', () => this.options.dismissDictation?.(id));
    prompt.append(start, cancel);
    this.noticeHost.after(prompt);
    this.dictationPrompt = prompt;
  }

  toggleDictation() {
    if (this.dictation && this.dictation.state !== 'ended') {
      this.dictation.stop();
      return;
    }
    if (!this.dictationAvailable()) return;
    if (this.dictationPrompt) this.options.dismissDictation?.(this.entry.docId);
    // A previous session still waiting for its last answers keeps writing
    // them; only its mark is no longer drawn. Each session writes only while
    // this editor shows the note it was started on. One that has nothing left
    // to write is dropped here, since no later change event would drop it.
    for (const old of this.dictations) {
      if (old.state === 'ended' && !old.pending()) this.dictations.delete(old);
    }
    const entry = this.entry;
    const session = new DictationSession({
      vendor: this.vendor,
      view: () => (this.entry === entry ? this.view : null),
      entry,
      addonId: this.entry.addonId,
      commands: this.editing.commands,
      t,
      onChange: (s) => this.dictationChanged(s),
      onError: (reason) => TfToast.show({ tone: 'danger', title: t(`rich_editor_dictation_error_${reason}`) }),
    });
    this.dictation = session;
    this.dictations.add(session);
    if (!this.dictationDock) {
      this.dictationDock = new DictationDock({
        t,
        onPause: () => this.dictation?.togglePause(),
        onStop: () => this.dictation?.stop(),
        onUndo: () => {
          if (this.dictation && !this.dictation.undoSentence()) TfToast.show({ tone: 'warning', title: t('rich_editor_dictation_undo_gone') });
        },
        onRetry: () => this.dictation?.retry(),
      });
      this.append(this.dictationDock.element);
    }
    session.start();
  }

  dictationChanged(session) {
    // An earlier session is kept until its last answer is written.
    if (!session.visible() && session !== this.dictation) this.dictations.delete(session);
    if (session !== this.dictation) return;
    this.dictationDock?.render(session);
    if (session.state === this.dictationState) return;
    this.dictationState = session.state;
    this.classList.toggle('tf-rich-editor--dictating', session.state !== 'ended');
    if (this.toolbar && this.view) this.toolbar.update(this.view.state, this.toolbarState());
  }

  /// The note went away: nothing more is recorded or inserted.
  endDictation() {
    this.dictationPrompt?.remove();
    this.dictationPrompt = null;
    // Every session, also an earlier one still waiting for answers: none of
    // them may write into the note shown next.
    for (const session of this.dictations) session.dispose();
    this.dictations.clear();
    this.dictation = null;
    this.dictationState = 'ended';
    this.dictationDock?.hide();
    this.classList.remove('tf-rich-editor--dictating');
  }

  /// Escape ends dictation unless something inside (a menu, a typeahead)
  /// took it first.
  keyDown(event) {
    if (event.key !== 'Escape' || event.defaultPrevented) return;
    if (!this.dictation || this.dictation.state === 'ended') return;
    event.preventDefault();
    this.dictation.stop();
  }

  /// Only the addon opens a collab handle, so reopening rebuilds the panel
  /// (PanelOpen), which opens the note anew; its Hello clears the refusal.
  noteUnavailable() {
    const reopen = this.options.onReopen;
    const actions = typeof reopen === 'function'
      ? [{ key: 'rich_editor_reopen', onClick: () => reopen() }]
      : [];
    this.showNotice('rich_editor_unavailable', false, actions);
  }

  showNotice(key, reload, actions = []) {
    if (reload) actions = [{ key: 'rich_editor_reload', onClick: () => globalThis.location.reload() }];
    setText(this.noticeText, t(key));
    for (const [id, record] of this.noticeButtons) {
      if (actions.some(action => action.key === id)) continue;
      this.noticeButtons.delete(id);
      record.button.remove();
    }
    const order = [this.noticeText];
    for (const { key: id, onClick } of actions) {
      let record = this.noticeButtons.get(id);
      if (!record) {
        const button = document.createElement('tf-button');
        button.setAttribute('variant', 'secondary');
        record = { button, onClick };
        button.addEventListener('click', () => {
          if (this.noticeButtons.get(id) === record) record.onClick();
        });
        this.noticeButtons.set(id, record);
      }
      record.onClick = onClick;
      setAttr(record.button, 'label', t(id));
      order.push(record.button);
    }
    placeChildren(this.noticeHost, order);
    setAttr(this.noticeHost, 'hidden', false);
    this.notice = key;
  }

  hideNotice() {
    if (this.notice === null) return;
    this.notice = null;
    this.noticeHost.hidden = true;
    setText(this.noticeText, '');
    for (const { button } of this.noticeButtons.values()) button.remove();
    this.noticeButtons.clear();
  }

  openAttachment(event) {
    if (!event.isTrusted || event.defaultPrevented || !(event.target instanceof Element)) return false;
    const link = event.target.closest('a[data-attachment]');
    if (!link || link.closest('tf-rich-editor') !== this || !link.closest('.tf-rich-editor__content')) return false;
    const fileId = attachmentId(`att:${link.dataset.attachment}`);
    const entry = this.entry;
    if (!entry || !fileId) return false;
    event.preventDefault();
    if (link.hasAttribute('aria-busy')) return true;
    link.setAttribute('aria-busy', 'true');
    const canceled = () => this.entry !== entry || !link.isConnected;
    downloadAttachment(entry, fileId, canceled).catch(() => {
      if (!canceled()) TfToast.show({ tone: 'danger', title: t('rich_editor_attachment_failed') });
    }).finally(() => link.removeAttribute('aria-busy'));
    return true;
  }

  /// A wiki link opens its note: plain click while reading, Mod+click while
  /// editing (a plain click there places the caret).
  clicked(event) {
    if (this.openAttachment(event)) return;
    const link = event.target instanceof Element ? event.target.closest('.tf-rich-editor__wikilink, .tf-rich-editor__embed') : null;
    if (!link || !this.contains(link) || typeof this.options.onWikiLink !== 'function') return;
    if (this.isEditable() && !(event.metaKey || event.ctrlKey)) return;
    event.preventDefault();
    this.options.onWikiLink(link.getAttribute('data-target'));
  }
}

if (!customElements.get('tf-rich-editor')) customElements.define('tf-rich-editor', TfRichEditor);
export { TfRichEditor };
