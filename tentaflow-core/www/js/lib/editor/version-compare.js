// =============================================================================
// File: lib/editor/version-compare.js
// Purpose: The comparison a note's editor shows instead of the text while a
//          version is picked in the history (N08, RichEditor `version_path`).
//          The version comes from Core (`GetVersion` -> `VersionState`, a Yjs
//          update) and is compared with the live document of the room, again
//          a moment after each change of it. A bar steps to the newer or
//          older version, names the current point, restores the shown
//          version and leaves the comparison; the summary row counts what
//          changed and switches "side by side" / "in the text" (narrow panes
//          always read in the text). The versions after the compared one
//          are read too: an added word wears the colour of the person whose
//          version first held it, and the legend names who wrote what.
// Example: const cmp = new VersionCompare({ vendor, schema, t, entry, current, onSelect, onClose });
//          host.append(cmp.element);  cmp.show(versionId);  cmp.liveChanged();
// =============================================================================

import { getVersion } from '/js/lib/collab/doc-tasks.js';
import { attachmentImage } from '/js/lib/collab/note-media.js';
import { attachmentId } from './schema.js';
import { diffDocuments, diffText, attributeWords } from '/js/lib/editor/version-diff.js';
import {
  versionAvatars, authorNames, versionTitle, versionDetail, formatDate, formatTime,
  versionError, markVersionFlow, restoreVersionFlow,
} from '/js/lib/editor/version-actions.js';
import { presenceColor } from '/js/lib/collab/presence.js';
import '/js/components/tf-button.js';
import '/js/components/tf-segmented.js';

// Pause after a change of the live text before the comparison is redone.
const LIVE_DEBOUNCE_MS = 400;
// Versions after the compared one read to tell who wrote what (N08); words
// that first appear later than these stay without an author.
const ATTRIBUTION_VERSIONS = 12;
// Versions whose documents stay decoded: the compared one, those after it
// and a few for stepping back and forth.
const CACHED_VERSIONS = ATTRIBUTION_VERSIONS + 4;
// Below this width the two sides do not fit: the comparison reads in the text.
const SPLIT_MIN_WIDTH = 720;

function button(label, { icon = null, variant = 'secondary', size = 'sm', text = true } = {}) {
  const b = document.createElement('tf-button');
  b.setAttribute('variant', variant);
  b.setAttribute('size', size);
  if (icon) b.setAttribute('icon', icon);
  if (text) b.textContent = label;
  else b.setAttribute('aria-label', label);
  b.title = label;
  return b;
}

function sprite(name) {
  const svg = document.createElementNS('http://www.w3.org/2000/svg', 'svg');
  svg.setAttribute('class', 'tf-version-compare__icon');
  svg.setAttribute('aria-hidden', 'true');
  const use = document.createElementNS('http://www.w3.org/2000/svg', 'use');
  use.setAttribute('href', `#i-${name}`);
  svg.append(use);
  return svg;
}

function span(cls, text) {
  const el = document.createElement('span');
  if (cls) el.className = cls;
  if (text != null) el.textContent = text;
  return el;
}

export class VersionCompare {
  /**
   * @param {object} o
   * @param {object} o.vendor - editor vendor bundle (Y, yPm, model)
   * @param {object} o.schema - the editor schema
   * @param {(key: string, vars?: object) => string} o.t
   * @param {object} o.entry - DocEntry of the note (`versions`, tasks)
   * @param {() => {doc: object, title: string}} o.current - the live note
   * @param {(id: string) => void} o.onSelect - another version picked here
   * @param {() => void} o.onClose - back to editing
   */
  constructor({ vendor, schema, t, entry, current, onSelect, onClose }) {
    this.vendor = vendor;
    this.schema = schema;
    this.t = t;
    this.entry = entry;
    this.current = current;
    this.base = null;
    this.onSelect = onSelect;
    this.onClose = onClose;
    this.versionId = null;
    // id -> { doc, title } of decoded versions, least recently used first.
    this.cache = new Map();
    this.loadSeq = 0;
    this.error = null;
    this.layout = 'split';
    this.narrow = false;
    this.liveTimer = null;
    this.destroyed = false;
    // Image leases of the drawn comparison, released when it is drawn again.
    this.leases = [];
    // Version id whose later versions are being read for the authors.
    this.reading = null;
    // userId -> { userId, name, color }: one object per person, so equal
    // authors compare equal.
    this.people = new Map();

    this.element = document.createElement('div');
    this.element.className = 'tf-version-compare';
    this.bar = document.createElement('div');
    this.bar.className = 'tf-version-compare__bar';
    this.message = document.createElement('div');
    this.message.className = 'tf-version-compare__message';
    this.message.hidden = true;
    this.scroll = document.createElement('div');
    this.scroll.className = 'tf-version-compare__scroll';
    this.page = document.createElement('div');
    this.page.className = 'tf-version-compare__page';
    this.scroll.append(this.page);
    this.element.append(this.bar, this.message, this.scroll);

    this.resize = typeof ResizeObserver === 'function'
      ? new ResizeObserver(() => this.measure())
      : null;
    this.resize?.observe(this.element);
  }

  measure() {
    const narrow = this.element.clientWidth > 0 && this.element.clientWidth < SPLIT_MIN_WIDTH;
    if (narrow === this.narrow) return;
    this.narrow = narrow;
    this.applyLayout();
  }

  applyLayout() {
    this.element.dataset.layout = this.narrow ? 'inline' : this.layout;
    this.element.toggleAttribute('data-narrow', this.narrow);
  }

  version() {
    return this.entry.versions.find((v) => v.id === this.versionId) ?? null;
  }

  /// Compares version `id` with the live note.
  show(id) {
    if (id === this.versionId) return;
    this.versionId = id;
    this.reading = null;
    this.error = null;
    this.scroll.scrollTop = 0;
    if (this.cache.has(id)) {
      this.render();
      return;
    }
    this.render();
    this.load(id);
  }

  /// The version's document and title, decoded from Core's state.
  async decode(id) {
    const state = await getVersion(this.entry, id);
    const { Y, yPm } = this.vendor;
    const ydoc = new Y.Doc();
    Y.applyUpdate(ydoc, state);
    const doc = yPm.yXmlFragmentToProseMirrorRootNode(ydoc.getXmlFragment('body'), this.schema);
    const title = ydoc.getText('title').toString();
    ydoc.destroy();
    return { doc, title };
  }

  remember(id, decoded) {
    this.cache.delete(id);
    this.cache.set(id, decoded);
    while (this.cache.size > CACHED_VERSIONS) this.cache.delete(this.cache.keys().next().value);
  }

  async load(id) {
    const seq = ++this.loadSeq;
    try {
      const decoded = await this.decode(id);
      if (this.destroyed || seq !== this.loadSeq) return;
      this.remember(id, decoded);
    } catch (error) {
      if (this.destroyed || seq !== this.loadSeq) return;
      this.error = error?.message || 'failed';
    }
    if (id === this.versionId) this.render();
  }

  /// The versions after `version`, oldest first, read for the authors.
  newerOf(version) {
    const list = this.entry.versions;
    return list.slice(0, Math.max(0, list.indexOf(version))).reverse().slice(0, ATTRIBUTION_VERSIONS);
  }

  /// The one person who wrote `version`, or null when several did.
  authorOf(version) {
    const authors = version.authors ?? [];
    if (!authors.length || new Set(authors.map((a) => a.userId)).size !== 1) return null;
    const { userId, name, tone } = authors[0];
    if (!this.people.has(userId)) this.people.set(userId, { userId, name, color: presenceColor(tone) });
    return this.people.get(userId);
  }

  /// Reads the versions after the shown one that are not decoded yet, one
  /// at a time, and draws the comparison again with the authors. A version
  /// that cannot be read leaves the additions without authors.
  async readNewer(version) {
    this.reading = version.id;
    for (const v of this.newerOf(version)) {
      if (this.cache.has(v.id)) continue;
      let decoded;
      try {
        decoded = await this.decode(v.id);
      } catch {
        return;
      }
      if (this.destroyed || this.versionId !== version.id) return;
      this.remember(v.id, decoded);
    }
    if (!this.destroyed && this.versionId === version.id) this.renderDiff();
  }

  /// Who wrote each word of `liveDoc`, or null while the versions after
  /// `version` are still being read.
  attribution(version, liveDoc) {
    const newer = this.newerOf(version);
    if (!newer.length) return null;
    if (!newer.every((v) => this.cache.has(v.id))) {
      if (this.reading !== version.id) this.readNewer(version);
      return null;
    }
    return attributeWords(liveDoc, newer.map((v) => ({ doc: this.cache.get(v.id).doc, author: this.authorOf(v) })));
  }

  /// The live text changed: the comparison follows a moment later.
  liveChanged() {
    if (this.liveTimer !== null) return;
    this.liveTimer = setTimeout(() => {
      this.liveTimer = null;
      if (!this.destroyed && this.versionId && this.cache.has(this.versionId)) this.renderDiff();
    }, LIVE_DEBOUNCE_MS);
  }

  /// The version list changed (a push of `Versions`).
  versionsChanged() {
    if (this.versionId) this.render();
  }

  render() {
    this.applyLayout();
    this.renderBar();
    this.renderDiff();
  }

  renderBar() {
    const { t } = this;
    const version = this.version();
    const list = this.entry.versions;
    const at = version ? list.indexOf(version) : -1;
    const row = document.createElement('div');
    row.className = 'tf-version-compare__bar-row';

    const step = span('tf-version-compare__step');
    step.setAttribute('role', 'group');
    const newer = button(t('version_newer'), { icon: 'chevron-up', variant: 'ghost', text: false });
    const older = button(t('version_older'), { icon: 'chevron-down', variant: 'ghost', text: false });
    newer.toggleAttribute('disabled', at <= 0);
    older.toggleAttribute('disabled', at < 0 || at >= list.length - 1);
    newer.addEventListener('click', () => { if (at > 0) this.onSelect(list[at - 1].id); });
    older.addEventListener('click', () => { if (at >= 0 && at < list.length - 1) this.onSelect(list[at + 1].id); });
    step.append(newer, older);
    row.append(step);

    const id = span('tf-version-compare__id');
    if (version) {
      row.append(versionAvatars(version.authors, 'sm'));
      const when = `${formatDate(version.createdMs)} ${formatTime(version.createdMs)}`;
      const detail = versionDetail(t, version);
      id.append(
        span('tf-version-compare__id-title', versionTitle(t, version)),
        span('tf-version-compare__id-meta', [authorNames(version.authors), when, detail].filter(Boolean).join(' · ')),
      );
    }
    row.append(id);

    const mark = button(t('version_mark'), { icon: 'star' });
    mark.classList.add('tf-version-compare__mark');
    mark.addEventListener('click', () => markVersionFlow(this.entry, t));
    const restore = button(t('version_restore_button'), { icon: 'restore', variant: 'primary' });
    restore.toggleAttribute('disabled', !version || !this.cache.has(this.versionId));
    restore.addEventListener('click', async () => {
      const shown = this.version();
      if (!shown || !this.base) return;
      const outcome = await restoreVersionFlow(this.entry, shown, this.base, t);
      if (this.destroyed) return;
      if (outcome === 'written') this.onClose();
      // The note changed since this comparison: it is drawn again for the
      // user to check and restore again; nothing is retried by itself.
      else if (outcome === 'stale') this.render();
    });
    const close = button(t('version_exit'), { icon: 'x', variant: 'ghost', text: false });
    close.addEventListener('click', () => this.onClose());
    row.append(mark, restore, close);

    this.summary = document.createElement('div');
    this.summary.className = 'tf-version-compare__sum';
    this.bar.replaceChildren(row, this.summary);
  }

  renderSummary(stats, diff) {
    const { t } = this;
    const parts = [];
    if (stats.blocks) parts.push(t('version_summary_blocks', { count: stats.blocks }));
    if (stats.tables) parts.push(t('version_summary_tables', { count: stats.tables }));
    if (stats.images) parts.push(t('version_summary_images', { count: stats.images }));
    const what = document.createElement('b');
    what.textContent = parts.length ? parts.join(', ') : t('version_summary_none');
    const chars = span('tf-version-compare__chars');
    chars.append(span('tf-version-compare__plus', `+${stats.ins}`), ' / ', span('tf-version-compare__minus', `-${stats.del}`),
      ` ${t('version_chars_unit', { count: stats.del })}`);

    // The legend is made of the marks themselves: one sample per person
    // whose words the comparison shows as added (N08).
    const legend = span('tf-version-compare__legend');
    if (diff.wrote.length) legend.append(span('tf-version-compare__legend-label', t('version_who')));
    for (const author of diff.wrote) {
      const sample = document.createElement('ins');
      sample.textContent = author.name;
      sample.style.setProperty('--tf-version-ins', author.color);
      legend.append(sample);
    }
    if (!diff.wrote.length || diff.unattributed) {
      const added = document.createElement('ins');
      added.textContent = t('version_added');
      legend.append(added);
    }
    const removed = document.createElement('del');
    removed.textContent = t('version_removed');
    legend.append(removed);

    const layout = document.createElement('tf-segmented');
    layout.setAttribute('size', 'xs');
    layout.setAttribute('aria-label', t('version_layout'));
    layout.className = 'tf-version-compare__layout';
    for (const [value, icon] of [['split', 'columns'], ['inline', 'type']]) {
      const option = document.createElement('option');
      option.value = value;
      option.setAttribute('icon', icon);
      option.textContent = t(`version_layout_${value}`);
      layout.append(option);
    }
    layout.setAttribute('value', this.layout);
    layout.addEventListener('change', (event) => {
      const value = event.detail?.value;
      if (value !== 'split' && value !== 'inline') return;
      this.layout = value;
      this.applyLayout();
    });
    this.summary.replaceChildren(sprite('diff'), what, chars, legend, layout);
  }

  showMessage(text, retry) {
    this.message.hidden = false;
    const label = span('tf-version-compare__message-text', text);
    const children = [label];
    if (retry) {
      const again = button(this.t('version_retry'), { icon: 'refresh' });
      again.addEventListener('click', () => {
        this.error = null;
        this.render();
        this.load(this.versionId);
      });
      children.push(again);
    }
    this.message.replaceChildren(...children);
  }

  renderDiff() {
    const { t } = this;
    const version = this.version();
    const cached = this.cache.get(this.versionId);
    this.summary.hidden = !cached;
    if (this.error) {
      this.page.replaceChildren();
      this.showMessage(versionError(t, this.error), this.error !== 'not_found' && this.error !== 'denied');
      return;
    }
    if (!cached) {
      this.page.replaceChildren();
      this.showMessage(t('version_loading'), false);
      return;
    }
    this.message.hidden = true;
    const live = this.current();
    // What the user compares against: a restore names it, and Core refuses
    // the restore (`stale`) when the note moved on since. A snapshot, not a
    // state vector: it also carries deletions, and a change that only
    // deleted text must count too.
    const { Y } = this.vendor;
    this.base = Y.encodeSnapshot(Y.snapshot(this.entry.ydoc));
    const { DOMSerializer } = this.vendor.model;
    const authors = version ? this.attribution(version, live.doc) : null;
    const diff = diffDocuments(cached.doc, live.doc, { DOMSerializer, document, authors });
    const title = diffText(cached.title, live.title, 'h1', document);
    this.renderSummary(diff.stats, diff);

    const keep = this.scroll.scrollTop;
    const head = document.createElement('div');
    head.className = 'tf-version-compare__title';
    head.append(title.changed ? title.uni : title.neu);

    const cols = document.createElement('div');
    cols.className = 'tf-version-compare__cols';
    const oldCol = document.createElement('div');
    if (version) oldCol.append(versionAvatars(version.authors));
    oldCol.append(span('', version ? t('rich_editor_version', { n: version.number }) : ''));
    if (version) oldCol.append(span('tf-version-compare__when', `${formatDate(version.createdMs)} ${formatTime(version.createdMs)}`));
    const newCol = document.createElement('div');
    newCol.append(span('', t('version_current')));
    cols.append(oldCol, newCol);

    const body = document.createElement('div');
    body.className = 'tf-rich-editor__content tf-version-diff';
    if (!diff.rows.some((r) => r.type !== 'same') && !title.changed) {
      body.append(span('tf-version-diff__same', t('version_same')));
    }
    for (const row of diff.rows) body.append(this.row(row));
    this.showImages(body);
    this.page.replaceChildren(head, cols, body);
    this.scroll.scrollTop = keep;
  }

  /// Draws the attachments of the comparison as images, through the same
  /// per-tab cache the editor reads them from: an image the note shows costs
  /// no second read, and the comparison redrawn after every edit none either.
  showImages(root) {
    const previous = this.leases;
    this.leases = [];
    for (const figure of root.querySelectorAll('figure.tf-rich-editor__image[data-src]')) {
      const att = attachmentId(figure.dataset.src);
      if (!att) continue;
      const lease = attachmentImage(this.entry, att);
      this.leases.push(lease);
      lease.promise.then((url) => {
        if (!this.leases.includes(lease)) return;
        const img = document.createElement('img');
        img.className = 'tf-rich-editor__image-img';
        img.alt = figure.querySelector(':scope > .tf-rich-editor__image-alt')?.textContent || '';
        img.src = url;
        if (figure.dataset.width) img.style.width = `${figure.dataset.width}px`;
        const canvas = document.createElement('div');
        canvas.className = 'tf-rich-editor__image-canvas';
        canvas.append(img);
        figure.querySelector(':scope > .tf-rich-editor__image-alt')?.replaceWith(canvas);
      }, () => {});
    }
    // Released after the new ones are taken, so a shared image stays cached.
    for (const lease of previous) lease.release();
  }

  row(row) {
    const el = document.createElement('div');
    el.className = 'tf-version-diff__row';
    el.dataset.type = row.type;
    // An added block wears its author's colour, its tag included.
    const color = row.type === 'add' ? row.neu?.style?.getPropertyValue('--tf-version-ins') : '';
    if (color) el.style.setProperty('--tf-version-ins', color);
    const cell = (side, content) => {
      const c = document.createElement('div');
      c.className = `tf-version-diff__cell tf-version-diff__cell--${side}`;
      if (!content) {
        c.classList.add('tf-version-diff__cell--void');
        return c;
      }
      if (row.type === 'add' || row.type === 'del') {
        const block = document.createElement('div');
        block.className = 'tf-version-diff__blk';
        const tag = span('tf-version-diff__tag', this.t(`version_tag_${row.type}_${row.kind}`));
        tag.prepend(sprite(row.type === 'add' ? 'plus' : 'minus'));
        block.append(tag, content);
        c.append(block);
      } else {
        c.append(content);
      }
      return c;
    };
    el.append(cell('old', row.old), cell('new', row.neu), cell('inline', row.uni));
    return el;
  }

  destroy() {
    this.destroyed = true;
    this.loadSeq += 1;
    if (this.liveTimer !== null) clearTimeout(this.liveTimer);
    this.liveTimer = null;
    for (const lease of this.leases) lease.release();
    this.leases = [];
    this.resize?.disconnect();
    this.element.remove();
  }
}
