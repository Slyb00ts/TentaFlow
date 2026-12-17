// =============================================================================
// File: lib/editor/images.js
// Purpose: Image uploads of the rich note editor. A pasted, dropped or picked
//          image file goes to Core as an attachment of the note (pieces of
//          512 KiB over the addon file upload, authorized by the collab write
//          handle); its file id becomes `image{src: att:<id>}`. While it
//          travels, its progress is a widget DECORATION at the insertion
//          point - never document content, so other people see nothing until
//          the image exists: a card with the picture, percent, the piece being
//          sent and a cancel button that aborts the upload at once (pieces
//          already sent expire on the server). The insertion point is a top-level block
//          boundary kept as a Yjs relative position: remote edits rebuild the
//          ProseMirror document (y-prosemirror replaces it whole), which a
//          ProseMirror mapping would not survive.
// Example: const images = imagePlugin(vendor, schema, { t, editable, upload, failed });
//          plugins.push(images);  images.insertFiles(view, fileList);
// =============================================================================

import { isRasterImage } from '/js/lib/external-image.js';
import { ADDON_FILE_CHUNK_BYTES } from '/js/lib/addon-files.js';
import '/js/components/tf-button.js';
import '/js/components/tf-progress-bar.js';

/// Top-level block index where content inserted at `$pos` goes: before the
/// block when nothing of it precedes the position, otherwise after it.
export function blockIndexAt(state, $pos) {
  if ($pos.depth === 0) return $pos.index(0);
  const index = $pos.index(0);
  const before = state.doc.textBetween($pos.before(1), $pos.pos, '\n', '\n');
  return before.length === 0 ? index : index + 1;
}

/// The Yjs relative position of top-level index `index` of the bound body.
export function bodyAnchor(Y, sync, index) {
  return Y.createRelativePositionFromTypeIndex(sync.type, index);
}

/// The ProseMirror position of `anchor` now, or null when it is gone.
export function anchorPos(Y, sync, doc, anchor) {
  const abs = Y.createAbsolutePositionFromRelativePosition(anchor, sync.doc);
  if (!abs || abs.type !== sync.type) return null;
  const index = Math.min(abs.index, doc.childCount);
  let pos = 0;
  for (let i = 0; i < index; i += 1) pos += doc.child(i).nodeSize;
  return pos;
}

/// Largest image the editor stores: the size it can read back and show
/// (lib/collab/note-media.js), checked before any upload starts.
export const EDITOR_IMAGE_MAX_BYTES = 64 * 1024 * 1024;

function imageFiles(list) {
  return [...(list || [])].filter((f) => f && typeof f.type === 'string' && f.type.startsWith('image/'));
}

/// File size for the upload card, in the page's language ("3,4 MB").
function fileSize(bytes) {
  const units = ['B', 'KB', 'MB', 'GB'];
  let value = Math.max(0, Number(bytes) || 0);
  let unit = 0;
  while (value >= 1024 && unit < units.length - 1) {
    value /= 1024;
    unit += 1;
  }
  const format = new Intl.NumberFormat(document.documentElement.lang || undefined, {
    maximumFractionDigits: unit > 0 && value < 10 ? 1 : 0,
  });
  return `${format.format(value)} ${units[unit]}`;
}

/// Progress card of one upload (N02): the picture itself, dimmed, under a
/// card with its name, percent, piece count and a cancel button.
class UploadCard {
  constructor(file, t, onCancel) {
    this.t = t;
    this.file = file;
    this.preview = null;
    this.el = document.createElement('div');
    this.el.className = 'tf-rich-editor__upload';
    this.el.contentEditable = 'false';
    if (isRasterImage(file.type)) {
      this.preview = URL.createObjectURL(file);
      const img = document.createElement('img');
      img.className = 'tf-rich-editor__upload-preview';
      img.alt = '';
      img.src = this.preview;
      this.el.append(img);
    }
    const card = document.createElement('div');
    card.className = 'tf-rich-editor__upload-card';
    card.setAttribute('role', 'group');
    card.setAttribute('aria-label', t('rich_editor_image_uploading', { name: file.name || '' }));
    const icon = document.createElement('span');
    icon.className = 'tf-rich-editor__upload-icon';
    icon.innerHTML = '<svg width="18" height="18" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><use href="#i-upload"/></svg>';
    const name = document.createElement('span');
    name.className = 'tf-rich-editor__upload-name';
    name.textContent = file.name || t('rich_editor_image');
    this.pct = document.createElement('span');
    this.pct.className = 'tf-rich-editor__upload-pct';
    const cancel = document.createElement('tf-button');
    cancel.className = 'tf-rich-editor__upload-cancel';
    cancel.setAttribute('variant', 'ghost');
    cancel.setAttribute('size', 'sm');
    cancel.setAttribute('icon', 'x');
    cancel.setAttribute('aria-label', t('rich_editor_upload_cancel'));
    cancel.setAttribute('title', t('rich_editor_upload_cancel'));
    cancel.addEventListener('mousedown', (event) => event.preventDefault());
    cancel.addEventListener('click', (event) => {
      event.preventDefault();
      event.stopPropagation();
      onCancel();
    });
    this.meta = document.createElement('span');
    this.meta.className = 'tf-rich-editor__upload-meta';
    this.bar = document.createElement('tf-progress-bar');
    this.bar.className = 'tf-rich-editor__upload-bar';
    this.bar.setAttribute('size', 'sm');
    this.bar.setAttribute('value', '0');
    this.bar.setAttribute('aria-label', card.getAttribute('aria-label'));
    card.append(icon, name, this.pct, cancel, this.meta, this.bar);
    this.el.append(card);
    this.waiting();
  }

  waiting() {
    this.pct.textContent = '';
    this.meta.textContent = this.t('rich_editor_upload_queued', { size: fileSize(this.file.size) });
  }

  /// `chunk` pieces of `chunks` are on the server.
  progress(sent, total, chunk, chunks) {
    const pct = total > 0 ? Math.round((sent / total) * 100) : 100;
    this.pct.textContent = `${pct}%`;
    this.bar.setAttribute('value', String(pct));
    this.meta.textContent = this.t('rich_editor_upload_progress', {
      size: fileSize(this.file.size),
      chunk: Math.min(chunks, chunk + 1),
      chunks,
    });
  }

  dispose() {
    if (this.preview) URL.revokeObjectURL(this.preview);
    this.preview = null;
  }
}

/**
 * @param {object} vendor
 * @param {object} schema
 * @param {object} o
 * @param {(key: string, vars?: object) => string} o.t
 * @param {() => boolean} o.editable
 * @param {(file: File, onProgress: (sent: number, total: number, chunk: number, chunks: number) => void,
 *          signal: AbortSignal) => Promise<string>} o.upload - resolves with the attachment's file id
 * @param {(file: File, error: Error) => void} o.failed
 */
export function imagePlugin(vendor, schema, { t, editable, upload, failed }) {
  const { Plugin, PluginKey } = vendor.state;
  const { Decoration, DecorationSet } = vendor.view;
  const { Y, yPm } = vendor;
  const key = new PluginKey('tf-image-upload');
  // id -> { anchor, card, alt, abort }
  const uploads = new Map();
  let nextId = 1;

  const finish = (view, id, fileId) => {
    const item = uploads.get(id);
    if (!item) return;
    uploads.delete(id);
    item.card.dispose();
    if (view.isDestroyed) return;
    const sync = yPm.ySyncPluginKey.getState(view.state);
    let tr = view.state.tr.setMeta(key, 'changed');
    if (fileId && sync) {
      const pos = anchorPos(Y, sync, view.state.doc, item.anchor);
      if (pos !== null) {
        const node = schema.nodes.image.create({ src: `att:${fileId}`, alt: item.alt });
        tr = tr.insert(pos, node);
      }
    }
    view.dispatch(tr);
  };

  /// Uploads the image files of `list` one after another; each lands where
  /// the caret was (`$pos`) when they were given, in their order. A
  /// cancelled one is dropped, queued or travelling, and the rest go on.
  const insertFiles = (view, list, $pos = view.state.selection.$from) => {
    const files = imageFiles(list);
    if (!files.length) return false;
    if (!editable()) return true;
    const sync = yPm.ySyncPluginKey.getState(view.state);
    if (!sync) return true;
    const anchor = bodyAnchor(Y, sync, blockIndexAt(view.state, $pos));
    const ids = files.map((file) => {
      const id = nextId;
      nextId += 1;
      const abort = new AbortController();
      const card = new UploadCard(file, t, () => {
        abort.abort();
        finish(view, id, null);
      });
      const alt = String(file.name || '').replace(/\.[^.]+$/, '');
      uploads.set(id, { anchor, card, alt, abort });
      return id;
    });
    view.dispatch(view.state.tr.setMeta(key, 'changed'));
    (async () => {
      for (let i = 0; i < files.length; i += 1) {
        const file = files[i];
        const id = ids[i];
        const item = uploads.get(id);
        if (!item) continue;
        if (!isRasterImage(file.type)) {
          finish(view, id, null);
          failed(file, Object.assign(new Error('not_displayable'), { code: 'not_displayable' }));
          continue;
        }
        if (file.size > EDITOR_IMAGE_MAX_BYTES) {
          finish(view, id, null);
          failed(file, Object.assign(new Error('over_limit'), { code: 'over_limit' }));
          continue;
        }
        item.card.progress(0, file.size, 0, Math.max(1, Math.ceil(file.size / ADDON_FILE_CHUNK_BYTES)));
        try {
          const fileId = await upload(file, (sent, total, chunk, chunks) => {
            uploads.get(id)?.card.progress(sent, total, chunk, chunks);
          }, item.abort.signal);
          finish(view, id, fileId);
        } catch (e) {
          finish(view, id, null);
          if (!item.abort.signal.aborted) failed(file, e);
        }
      }
    })();
    return true;
  };

  const plugin = new Plugin({
    key,
    // A note closed mid-upload stops sending its pictures.
    view: () => ({
      destroy() {
        for (const item of uploads.values()) {
          item.abort.abort();
          item.card.dispose();
        }
        uploads.clear();
      },
    }),
    props: {
      decorations(state) {
        if (!uploads.size) return null;
        const sync = yPm.ySyncPluginKey.getState(state);
        if (!sync) return null;
        const decos = [];
        for (const [id, item] of uploads) {
          const pos = anchorPos(Y, sync, state.doc, item.anchor);
          if (pos === null) continue;
          decos.push(Decoration.widget(pos, () => item.card.el, { key: `upload-${id}`, side: -1 }));
        }
        return DecorationSet.create(state.doc, decos);
      },
      handlePaste(view, event) {
        return insertFiles(view, event.clipboardData?.files);
      },
      handleDrop(view, event, _slice, moved) {
        if (moved || !imageFiles(event.dataTransfer?.files).length) return false;
        event.preventDefault();
        const hit = view.posAtCoords({ left: event.clientX, top: event.clientY });
        const $pos = hit ? view.state.doc.resolve(hit.pos) : view.state.selection.$from;
        return insertFiles(view, event.dataTransfer.files, $pos);
      },
    },
  });
  plugin.insertFiles = insertFiles;
  return plugin;
}
