// =============================================================================
// File: lib/editor/node-views.js
// Purpose: Node views of the rich note editor.
//          - image: never an <img> with the stored address.
//            * `att:<id>` - an attachment of the note: its bytes come through
//              Core (read grant of this connection) into a `blob:` URL of this
//              tab (lib/collab/note-media.js).
//            * `http(s)` - a web image: a placeholder with its host and
//              description, nothing requested from that host (CSP `img-src
//              'self' blob: data:`, P5). "Load" asks Core for the bytes, which
//              reach this tab only; "Save in note" stores them as an
//              attachment and points the node at it (shared with everybody).
//            A loaded image has width handles while selected (one stored
//            change per drag) and a caption, the `title` attribute.
//          - task_item: a `tf-checkbox` before the item's text; toggling it is
//            one attribute change of the shared document.
// Example: new EditorView(host, { nodeViews: nodeViews({ t, editable, media, ySync: yPm.ySyncPluginKey }) });
// =============================================================================

import '/js/components/tf-button.js';
import '/js/components/tf-spinner.js';
import { TfToast } from '/js/components/tf-toast.js';
import { setAttr, setText } from '../dom-patch.js';
import { attachmentId } from './schema.js';

const WEB_IMAGE = /^https?:\/\//i;

function hostOf(src) {
  try {
    return new URL(src).host;
  } catch {
    return src;
  }
}

// Error code (CollabTaskError name, upload reason, read availability) ->
// i18n key suffix.
const IMAGE_ERRORS = {
  denied: 'denied',
  private_address: 'private_address',
  not_image: 'not_image',
  too_large: 'too_large',
  rate_limited: 'rate_limited',
  not_found: 'not_found',
  NotFound: 'not_found',
  not_displayable: 'not_displayable',
  over_limit: 'over_limit',
  offline: 'offline',
  busy: 'busy',
  Remote: 'remote',
  Offline: 'remote',
  Fetching: 'remote',
  Deleted: 'deleted',
};

/// Text of an image task error for the user.
export function imageErrorText(t, error) {
  return t(`rich_editor_image_error_${IMAGE_ERRORS[error?.code] || 'failed'}`);
}

function smallButton(label, icon, onClick) {
  const b = document.createElement('tf-button');
  b.setAttribute('variant', 'secondary');
  b.setAttribute('size', 'sm');
  if (icon) b.setAttribute('icon', icon);
  b.textContent = label;
  b.addEventListener('click', (event) => {
    event.preventDefault();
    event.stopPropagation();
    onClick();
  });
  return b;
}

// Width of an image set by its handles (N02): the bounds and the step the
// stored value keeps, so a drag writes a round number once.
const IMAGE_MIN_WIDTH = 120;
const IMAGE_MAX_WIDTH = 760;
const IMAGE_WIDTH_STEP = 10;

class ImageView {
  constructor(node, view, getPos, ctx) {
    this.view = view;
    this.getPos = getPos;
    this.ctx = ctx;
    this.lease = null;
    this.img = null;
    this.badge = null;
    this.caption = null;
    this.captionBase = null;
    this.captionEdited = false;
    this.dom = document.createElement('figure');
    this.dom.contentEditable = 'false';
    this.render(node);
  }

  release() {
    this.widthObserver?.disconnect();
    this.widthObserver = null;
    if (this.lease) this.lease.release();
    this.lease = null;
  }

  render(node) {
    this.node = node;
    this.release();
    this.img = null;
    this.badge = null;
    const src = String(node.attrs.src || '');
    const att = attachmentId(src);
    this.applyWidth(node.attrs.width);
    if (att) {
      this.dom.className = 'tf-rich-editor__image';
      this.showLease(() => this.ctx.media?.attachment(att), null);
    } else if (WEB_IMAGE.test(src)) {
      this.dom.className = 'tf-rich-editor__image tf-rich-editor__image--external';
      this.showExternal(src);
    } else {
      this.dom.className = 'tf-rich-editor__image';
      this.showLabel(node.attrs.alt || this.ctx.t('rich_editor_image'));
    }
  }

  /// Body of the figure, then its caption.
  setBody(children) {
    this.dom.replaceChildren(...children, this.captionElement());
  }

  /// The caption (`title`): edited in place while the note is editable,
  /// written as one change when it loses focus or on Enter.
  captionElement() {
    const { t } = this.ctx;
    const caption = document.createElement('figcaption');
    caption.className = 'tf-rich-editor__image-caption';
    caption.textContent = this.node.attrs.title || '';
    caption.setAttribute('data-placeholder', t('rich_editor_image_caption_placeholder'));
    caption.setAttribute('aria-label', t('rich_editor_image_caption'));
    setCaptionEditable(caption, this.ctx.editable());
    caption.addEventListener('keydown', (event) => {
      if (event.key === 'Enter') {
        event.preventDefault();
        this.view.focus();
      } else if (event.key === 'Escape') {
        event.preventDefault();
        event.stopPropagation();
        caption.textContent = this.node.attrs.title || '';
        this.captionEdited = false;
        this.view.focus();
      }
    });
    // The title the edit started from, and whether the user typed: a blur
    // without typing must not write the text the caption showed over a
    // collaborator's newer one.
    caption.addEventListener('focus', () => {
      this.captionBase = this.node.attrs.title || null;
      this.captionEdited = false;
    });
    caption.addEventListener('input', () => { this.captionEdited = true; });
    caption.addEventListener('blur', () => this.commitCaption(caption));
    this.caption = caption;
    this.captionEdited = false;
    return caption;
  }

  commitCaption(caption) {
    if (caption !== this.caption) return;
    const edited = this.captionEdited;
    this.captionEdited = false;
    const current = this.node.attrs.title || null;
    const title = caption.textContent.replace(/\s+/g, ' ').trim() || null;
    const pos = this.getPos();
    // Not typed, changed by someone else meanwhile (their change stays), or
    // no longer writable: the caption shows the note's title.
    if (!edited || current !== this.captionBase || !this.ctx.editable() || typeof pos !== 'number') {
      caption.textContent = current || '';
      return;
    }
    if (title === current) return;
    this.view.dispatch(this.view.state.tr.setNodeMarkup(pos, null, { ...this.node.attrs, title }));
  }

  applyWidth(width) {
    setAttr(this.dom, 'data-width', width || null);
    if (this.img) {
      if (width) this.img.style.width = `${width}px`;
      else this.img.style.removeProperty('width');
    }
  }

  watchWidth() {
    // A cached image can finish loading while its pane is still hidden.
    // Only the selected image has a visible badge and needs measurements.
    if (!this.img || this.widthObserver || !this.dom.classList.contains('tf-rich-editor__image--selected')) return;
    this.widthObserver = new ResizeObserver(([box]) => {
      if (box?.target === this.img) this.showWidth(Math.round(box.contentRect.width));
    });
    this.widthObserver.observe(this.img);
  }

  showWidth(width) {
    if (width > 0) setText(this.badge, this.ctx.t('rich_editor_image_width', { width }));
  }

  /// Widest the image may be drawn: the text column, at most IMAGE_MAX_WIDTH.
  maxWidth() {
    const style = getComputedStyle(this.view.dom);
    const column = this.view.dom.clientWidth - parseFloat(style.paddingLeft) - parseFloat(style.paddingRight);
    return Math.max(IMAGE_MIN_WIDTH, Math.min(IMAGE_MAX_WIDTH, Math.floor(column / IMAGE_WIDTH_STEP) * IMAGE_WIDTH_STEP));
  }

  clampWidth(width) {
    const stepped = Math.round(width / IMAGE_WIDTH_STEP) * IMAGE_WIDTH_STEP;
    return Math.max(IMAGE_MIN_WIDTH, Math.min(this.maxWidth(), stepped));
  }

  /// One stored change; the image stays selected so the handles stay up.
  commitWidth(width) {
    const pos = this.getPos();
    if (!this.ctx.editable() || typeof pos !== 'number' || width === this.node.attrs.width) {
      this.applyWidth(this.node.attrs.width);
      return;
    }
    const tr = this.view.state.tr.setNodeMarkup(pos, null, { ...this.node.attrs, width });
    if (this.ctx.NodeSelection) tr.setSelection(this.ctx.NodeSelection.create(tr.doc, pos));
    this.view.dispatch(tr);
  }

  resizeHandle(side) {
    const { t } = this.ctx;
    const handle = document.createElement('tf-button');
    handle.className = `tf-rich-editor__image-handle tf-rich-editor__image-handle--${side < 0 ? 'left' : 'right'}`;
    handle.setAttribute('variant', 'ghost');
    handle.setAttribute('aria-label', t(side < 0 ? 'rich_editor_image_resize_left' : 'rich_editor_image_resize_right'));
    handle.addEventListener('pointerdown', (event) => {
      if (event.button !== 0 || !this.ctx.editable() || !this.img) return;
      event.preventDefault();
      const x0 = event.clientX;
      const w0 = this.img.getBoundingClientRect().width;
      const pointer = event.pointerId;
      const win = handle.ownerDocument.defaultView;
      let width = null;
      handle.setAttribute('data-active', '');
      // The image is centred while it has a width, so the pointer travels
      // half of the width change.
      const move = (e) => {
        if (e.pointerId !== pointer) return;
        const next = this.clampWidth(w0 + side * (e.clientX - x0) * 2);
        if (width === next) return;
        width = next;
        this.applyWidth(width);
        this.showWidth(width);
      };
      const up = (e) => {
        if (e.pointerId !== pointer) return;
        win.removeEventListener('pointermove', move);
        win.removeEventListener('pointerup', up);
        win.removeEventListener('pointercancel', up);
        handle.removeAttribute('data-active');
        if (width === null) return;
        if (e.type === 'pointerup') this.commitWidth(width);
        else this.applyWidth(this.node.attrs.width);
      };
      win.addEventListener('pointermove', move);
      win.addEventListener('pointerup', up);
      win.addEventListener('pointercancel', up);
    });
    handle.addEventListener('keydown', (event) => {
      const dir = event.key === 'ArrowLeft' ? -1 : event.key === 'ArrowRight' ? 1 : 0;
      if (!dir || !this.img) return;
      event.preventDefault();
      // Outward grows the image from either handle.
      const grow = side < 0 ? -dir : dir;
      this.commitWidth(this.clampWidth(this.img.getBoundingClientRect().width + grow * IMAGE_WIDTH_STEP));
    });
    return handle;
  }

  selectNode() {
    this.dom.classList.add('tf-rich-editor__image--selected');
    this.watchWidth();
  }

  deselectNode() {
    this.dom.classList.remove('tf-rich-editor__image--selected');
    this.widthObserver?.disconnect();
    this.widthObserver = null;
    if (this.badge) setText(this.badge, '');
  }

  showLabel(text, extra = []) {
    const label = document.createElement('span');
    label.className = 'tf-rich-editor__image-label';
    label.textContent = text;
    this.setBody([label, ...extra]);
  }

  /// Placeholder of a web image: host, description, load / save.
  showExternal(src, error = null) {
    const { t } = this.ctx;
    const label = document.createElement('span');
    label.className = 'tf-rich-editor__image-label';
    label.textContent = t('markdown_external_image', { host: hostOf(src) });
    const children = [label];
    if (this.node.attrs.alt) {
      const alt = document.createElement('span');
      alt.className = 'tf-rich-editor__image-alt';
      alt.textContent = this.node.attrs.alt;
      children.push(alt);
    }
    if (error) {
      const msg = document.createElement('span');
      msg.className = 'tf-rich-editor__image-error';
      msg.textContent = imageErrorText(t, error);
      children.push(msg);
    }
    if (this.ctx.media) {
      const actions = document.createElement('span');
      actions.className = 'tf-rich-editor__image-actions';
      actions.append(smallButton(t('rich_editor_image_load'), 'download', () => {
        this.showLease(() => this.ctx.media.external(src), (e) => this.showExternal(src, e), src);
      }));
      actions.append(this.saveButton(src));
      children.push(actions);
    }
    this.setBody(children);
  }

  /// "Save in note": the web image becomes an attachment (write access).
  saveButton(src) {
    const { t } = this.ctx;
    const b = smallButton(t('rich_editor_image_save'), 'save', async () => {
      if (!this.ctx.editable()) return;
      b.setAttribute('disabled', '');
      const element = this.yElement();
      try {
        const fileId = await this.ctx.media.save(src);
        this.pointAt(element, src, `att:${fileId}`);
      } catch (e) {
        TfToast.show({ tone: 'danger', title: t('rich_editor_image_save_failed'), message: imageErrorText(t, e) });
        b.removeAttribute('disabled');
      }
    });
    b.classList.add('tf-rich-editor__image-save');
    return b;
  }

  /// The Yjs element this image is drawn from (y-prosemirror's mapping).
  yElement() {
    const sync = this.ctx.ySync?.getState(this.view.state);
    if (!sync) return null;
    for (const [element, node] of sync.binding.mapping) if (node === this.node) return element;
    return null;
  }

  /// Replaces web address `from` by `to` in the image of Yjs `element`, the
  /// one the save began on. An image deleted, or changed by anyone, meanwhile
  /// is left alone; another image with the same address is never touched.
  pointAt(element, from, to) {
    const view = this.view;
    if (view.isDestroyed || !element || element._item?.deleted) return;
    const node = this.ctx.ySync.getState(view.state)?.binding.mapping.get(element);
    if (!node || node.type.name !== 'image' || node.attrs.src !== from) return;
    let pos = null;
    view.state.doc.descendants((n, p) => {
      if (pos !== null) return false;
      if (n === node) pos = p;
      return pos === null;
    });
    if (pos === null) return;
    view.dispatch(view.state.tr.setNodeMarkup(pos, null, { ...node.attrs, src: to }));
  }

  /// Shows the image a lease resolves to; `onError` draws a failure itself
  /// (otherwise: description, error and a retry button).
  showLease(take, onError, saveSrc = null) {
    const { t } = this.ctx;
    const lease = take();
    if (!lease) {
      this.showLabel(this.node.attrs.alt || t('rich_editor_image'));
      return;
    }
    this.lease = lease;
    const spinner = document.createElement('tf-spinner');
    spinner.setAttribute('size', 'sm');
    this.showLabel(t('rich_editor_image_loading'), [spinner]);
    lease.promise.then((url) => {
      if (this.lease !== lease) return;
      const img = document.createElement('img');
      img.className = 'tf-rich-editor__image-img';
      img.alt = this.node.attrs.alt || '';
      img.src = url;
      const canvas = document.createElement('div');
      canvas.className = 'tf-rich-editor__image-canvas';
      const badge = document.createElement('span');
      badge.className = 'tf-rich-editor__image-badge';
      canvas.append(img, this.resizeHandle(-1), this.resizeHandle(1), badge);
      this.img = img;
      this.badge = badge;
      this.applyWidth(this.node.attrs.width);
      const children = [canvas];
      if (saveSrc) children.push(this.saveButton(saveSrc));
      this.setBody(children);
      this.watchWidth();
    }, (error) => {
      if (this.lease !== lease) return;
      this.release();
      if (onError) {
        onError(error);
        return;
      }
      const msg = document.createElement('span');
      msg.className = 'tf-rich-editor__image-error';
      msg.textContent = imageErrorText(t, error);
      const retry = smallButton(t('rich_editor_image_retry'), 'refresh', () => this.render(this.node));
      this.showLabel(this.node.attrs.alt || t('rich_editor_image'), [msg, retry]);
    });
  }

  update(node) {
    if (node.type !== this.node.type) return false;
    if (node.attrs === this.node.attrs) return true;
    if (node.attrs.src !== this.node.attrs.src || node.attrs.alt !== this.node.attrs.alt) {
      this.render(node);
      return true;
    }
    // Width and caption change in place: the image is not loaded again.
    const width = node.attrs.width !== this.node.attrs.width;
    this.node = node;
    if (width) this.applyWidth(node.attrs.width);
    // A caption being typed in keeps the typing; an untouched one follows.
    if (this.caption && !(this.captionEdited && this.caption.ownerDocument.activeElement === this.caption)) {
      this.caption.textContent = node.attrs.title || '';
      this.captionBase = node.attrs.title || null;
    }
    return true;
  }

  stopEvent(event) {
    return event.target instanceof Element
      && (!!event.target.closest('tf-button') || !!event.target.closest('figcaption'));
  }

  ignoreMutation() {
    return true;
  }

  destroy() {
    this.release();
  }
}

/// Whether captions take typing follows the editor (read-only, reading mode).
export function setCaptionEditable(caption, editable) {
  if (!editable) {
    caption.contentEditable = 'false';
    return;
  }
  caption.contentEditable = 'plaintext-only';
  // A browser without plain-text editing takes rich editing; the caption
  // is read back as text either way.
  if (caption.contentEditable !== 'plaintext-only') caption.contentEditable = 'true';
}

class TaskItemView {
  constructor(node, view, getPos, editable) {
    this.node = node;
    this.dom = document.createElement('li');
    this.box = document.createElement('span');
    this.box.className = 'tf-rich-editor__task-check';
    this.box.contentEditable = 'false';
    this.check = document.createElement('tf-checkbox');
    this.box.append(this.check);
    this.contentDOM = document.createElement('div');
    this.contentDOM.className = 'tf-rich-editor__task-text';
    this.dom.append(this.box, this.contentDOM);
    this.check.addEventListener('change', (event) => {
      const pos = getPos();
      if (!editable() || typeof pos !== 'number') {
        this.check.checked = this.node.attrs.checked;
        return;
      }
      const checked = event.detail.checked === true;
      view.dispatch(view.state.tr.setNodeMarkup(pos, null, { ...this.node.attrs, checked }));
    });
    this.sync();
  }

  sync() {
    this.dom.setAttribute('data-checked', String(this.node.attrs.checked));
    this.check.checked = this.node.attrs.checked;
  }

  update(node) {
    if (node.type !== this.node.type) return false;
    this.node = node;
    this.sync();
    return true;
  }

  stopEvent(event) {
    return this.box.contains(event.target);
  }

  ignoreMutation(mutation) {
    return !this.contentDOM.contains(mutation.target);
  }
}

/**
 * @param {object} o
 * @param {(key: string, vars?: object) => string} o.t
 * @param {() => boolean} o.editable
 * @param {{attachment(fileId: string): object, external(url: string): object,
 *          save(url: string): Promise<string>}|null} o.media - leases of
 *        lib/collab/note-media.js bound to the note's entry
 * @param {object} [o.NodeSelection] - keeps a resized image selected
 */
export function nodeViews({ t, editable, media, ySync = null, NodeSelection = null }) {
  const ctx = { t, editable, media, ySync, NodeSelection };
  return {
    image: (node, view, getPos) => new ImageView(node, view, getPos, ctx),
    task_item: (node, view, getPos) => new TaskItemView(node, view, getPos, editable),
  };
}
