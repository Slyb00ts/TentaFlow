// =============================================================================
// File: lib/editor/toolbar.js
// Purpose: Toolbar of the rich note editor (NOTATKI_PLAN §7.4, one short row):
//          undo / redo | paragraph style | size | bold, italic, underline |
//          bullet, numbered, task list | link, image, table | "more" (strike,
//          highlight, inline code, colour, wiki link, callout, divider,
//          indent). A row too narrow folds the lists, then link / image /
//          table, into "more" (N02). A selection shows a small bubble with bold, italic, link
//          and size. Every control is a tf-button / tf-menu; a click never
//          takes the caret out of the note. Button states follow the caret
//          through `update(state)`, which touches the DOM only when a state
//          changed, so a keystroke costs a few comparisons.
// Example: const bar = new EditorToolbar({ vendor, t, commands, tables, wiki, view: () => view });
//          host.prepend(bar.element); host.append(bar.bubble);
//          bar.update(view.state);
// =============================================================================

import '/js/components/tf-modal.js';
import '/js/components/tf-file-input.js';
import '/js/components/tf-grid-picker.js';
import { GRID_MAX_COLS, GRID_MAX_ROWS } from './tables.js';
import { RASTER_IMAGE_TYPES } from '/js/lib/external-image.js';
import { RICHDOC_SIZES, RICHDOC_COLORS } from '/js/generated/richdoc-schema.js';

const BLOCKS = ['paragraph', 'h1', 'h2', 'h3', 'blockquote', 'code_block'];
const BLOCK_LABEL = {
  paragraph: 'block_paragraph', h1: 'block_h1', h2: 'block_h2', h3: 'block_h3',
  blockquote: 'block_quote', code_block: 'block_code',
};
// The size scale of the design system; M is text without a size mark.
const SIZE_STEPS = ['s', 'm', 'l', 'xl'].filter((s) => s === 'm' || RICHDOC_SIZES.includes(s));

function button(icon, label, extra = {}) {
  const b = document.createElement('tf-button');
  b.setAttribute('variant', 'ghost');
  b.setAttribute('size', 'sm');
  if (icon) b.setAttribute('icon', icon);
  b.setAttribute('aria-label', label);
  b.setAttribute('title', extra.shortcut ? `${label} (${extra.shortcut})` : label);
  if (extra.text) b.textContent = extra.text;
  if (extra.trailing) b.setAttribute('trailing-icon', extra.trailing);
  if (extra.pressable) b.setAttribute('aria-pressed', 'false');
  if (extra.popup) b.setAttribute('aria-haspopup', 'menu');
  return b;
}

function menuItem(action, label, icon, extra = {}) {
  const item = document.createElement('tf-menu-item');
  item.setAttribute('action', action);
  item.setAttribute('label', label);
  if (icon) item.setAttribute('icon', icon);
  if (extra.shortcut) item.setAttribute('shortcut', extra.shortcut);
  if (extra.danger) item.setAttribute('danger', '');
  return item;
}

const MOD = /Mac|iPhone|iPad/.test(globalThis.navigator?.platform || '') ? 'Cmd' : 'Ctrl';

export class EditorToolbar {
  /**
   * @param {object} o
   * @param {object} o.vendor
   * @param {(key: string, vars?: object) => string} o.t
   * @param {object} o.commands - editorCommands()
   * @param {object} o.tables - tableCommands()
   * @param {object} o.wiki - wiki-link typeahead plugin (`start`)
   * @param {object} o.images - image upload plugin (`insertFiles`)
   * @param {() => object|null} o.view - the body EditorView
   * @param {HTMLElement} o.host - positioned element for the bubble
   * @param {object} o.dictation - `available()`, `blocked()` (why the mic is
   *   disabled, or null), `active()`, `toggle()`
   */
  constructor({ vendor, t, commands, tables, wiki, images, view, host, dictation }) {
    this.vendor = vendor;
    this.t = t;
    this.cmd = commands;
    this.tables = tables;
    this.wiki = wiki;
    this.images = images;
    this.view = view;
    this.host = host;
    this.dictation = dictation;
    this.last = new Map();
    this.menus = [];
    this.element = document.createElement('div');
    this.element.className = 'tf-rich-editor__toolbar';
    this.element.setAttribute('role', 'toolbar');
    this.element.setAttribute('aria-label', t('rich_editor_toolbar'));
    this.bubble = document.createElement('div');
    this.bubble.className = 'tf-rich-editor__bubble';
    this.bubble.setAttribute('role', 'toolbar');
    this.bubble.setAttribute('aria-label', t('rich_editor_selection_toolbar'));
    this.bubble.hidden = true;
    // A pointer press on a control must leave focus (and the selection) in
    // the note; keyboard use of the toolbar is unaffected.
    for (const bar of [this.element, this.bubble]) {
      bar.addEventListener('mousedown', (event) => {
        if (!(event.target instanceof Element) || !event.target.closest('tf-grid-picker')) event.preventDefault();
      });
    }
    this.build();
  }

  bind(wiki, images) {
    this.wiki = wiki;
    this.images = images;
    // A native dialog can complete after the switch. Only its outstanding
    // input must stay associated with the previous document.
    if (this.buttons.image.picking) {
      const picker = this.imagePicker();
      this.buttons.image.replaceWith(picker);
      this.buttons.image = picker;
    }
  }

  unbind() {
    this.wiki = null;
    this.images = null;
    this.put(this.element, 'hidden', true);
    this.put(this.element, 'inert', true);
    this.closePopups();
  }

  closePopups() {
    this.tableTarget = null;
    this.hideBubble();
    for (const menu of this.menus) {
      menu.close();
      if (menu.firstChild) menu.replaceChildren();
    }
    this.linkDialog?.remove();
    this.linkDialog = null;
  }

  /// Runs `command` on the body view and puts focus back into the note.
  run(command) {
    const view = this.view();
    if (!view?.editable || view.isDestroyed) return false;
    const ok = command(view.state, view.dispatch);
    view.focus();
    return ok;
  }

  group(...children) {
    const g = document.createElement('div');
    g.className = 'tf-rich-editor__toolbar-group';
    g.append(...children);
    return g;
  }

  /// Folds the lowest-priority groups into "more" until the row fits (N02:
  /// lists go first, then link / image / table), so the row never clips.
  fit() {
    const bar = this.element;
    if (bar.hidden) return;
    const width = bar.clientWidth;
    if (!width) return;
    // A switch hides the row while a document joins. When it returns at
    // the same width, unfolding and measuring every group forces layout
    // again, including the newly attached document.
    const mic = !this.micGroup.hidden;
    if (this.fittedWidth === width && this.fittedMic === mic && bar.scrollWidth <= width + 1) return;
    this.fittedWidth = width;
    this.fittedMic = mic;
    for (const g of this.foldable) g.hidden = false;
    for (const g of this.foldable) {
      if (bar.scrollWidth <= width + 1) break;
      g.hidden = true;
    }
  }

  /// A dropdown: a tf-menu anchored at `trigger`, filled by `fill()` on open.
  dropdown(trigger, fill, onAction, parent) {
    const menu = document.createElement('tf-menu');
    menu.classList.add('tf-rich-editor__menu');
    // Bubbling open/close of this menu belongs to the toolbar only.
    menu.addEventListener('open', (event) => event.stopPropagation());
    menu.addEventListener('close', (event) => {
      event.stopPropagation();
      if (this.tableTarget?.menu === menu) this.tableTarget = null;
    });
    menu.addEventListener('action', (event) => {
      event.stopPropagation();
      if (menu.hasAttribute('open') && this.view()?.editable) onAction(event.detail.action);
    });
    trigger.addEventListener('click', (event) => {
      if (menu.hasAttribute('open')) {
        menu.close();
        return;
      }
      if (!this.view()?.editable) return;
      for (const other of this.menus) if (other !== menu) other.close();
      menu.anchor = trigger;
      menu.replaceChildren(...fill(menu));
      menu.open();
      // Opened from the keyboard: the arrows work inside the menu.
      if (event.detail === 0) menu.focusFirst();
    });
    (parent || this.element).append(menu);
    this.menus.push(menu);
    return menu;
  }

  build() {
    const { t, cmd } = this;
    const b = {};

    b.undo = button('undo', t('rich_editor_undo'), { shortcut: `${MOD}+Z` });
    b.redo = button('redo', t('rich_editor_redo'), { shortcut: `${MOD}+Shift+Z` });
    b.undo.addEventListener('click', () => this.run(cmd.undo));
    b.redo.addEventListener('click', () => this.run(cmd.redo));

    b.block = button(null, t('rich_editor_block'), { text: t('rich_editor_block_paragraph'), trailing: 'chevron-down', popup: true });
    b.block.classList.add('tf-rich-editor__select');
    this.dropdown(
      b.block,
      () => BLOCKS.map((kind) => menuItem(kind, t(`rich_editor_${BLOCK_LABEL[kind]}`), kind === 'blockquote' ? 'quote' : kind === 'code_block' ? 'code' : kind === 'paragraph' ? 'type' : 'heading')),
      (kind) => this.run(cmd.setBlock(kind)),
    );

    b.size = this.sizeButton();

    b.strong = button('bold', t('rich_editor_bold'), { pressable: true, shortcut: `${MOD}+B` });
    b.em = button('italic', t('rich_editor_italic'), { pressable: true, shortcut: `${MOD}+I` });
    b.underline = button('underline', t('rich_editor_underline'), { pressable: true, shortcut: `${MOD}+U` });
    for (const name of ['strong', 'em', 'underline']) b[name].addEventListener('click', () => this.run(cmd.toggle(name)));

    b.bullet_list = button('list', t('rich_editor_bullet_list'), { pressable: true });
    b.ordered_list = button('list-ordered', t('rich_editor_ordered_list'), { pressable: true });
    b.task_list = button('check-square', t('rich_editor_task_list'), { pressable: true });
    for (const name of ['bullet_list', 'ordered_list', 'task_list']) b[name].addEventListener('click', () => this.run(cmd.toggleList(name)));

    b.link = button('link', t('rich_editor_link'), { pressable: true });
    b.link.addEventListener('click', () => this.editLink());

    b.image = this.imagePicker();

    b.table = button('table', t('rich_editor_table'), { pressable: true, popup: true });
    this.dropdown(b.table, (menu) => this.tableMenu(menu), (action) => this.tableAction(action));

    b.mic = button('mic', t('rich_editor_dictation_start'), { pressable: true });
    b.mic.classList.add('tf-rich-editor__mic');
    b.mic.addEventListener('click', () => this.dictation.toggle());

    b.more = button('more', t('rich_editor_more'), { popup: true });
    this.dropdown(b.more, (menu) => this.moreMenu(menu), (action) => this.moreAction(action));

    this.lists = this.group(b.bullet_list, b.ordered_list, b.task_list);
    this.inserts = this.group(b.link, b.image, b.table);
    this.micGroup = this.group(b.mic);
    const moreGroup = this.group(b.more);
    moreGroup.classList.add('tf-rich-editor__toolbar-more');
    // Fold order: the first entry leaves the row first.
    this.foldable = [this.lists, this.inserts];
    this.element.append(
      this.group(b.undo, b.redo),
      this.group(b.block),
      this.group(b.size),
      this.group(b.strong, b.em, b.underline),
      this.lists,
      this.inserts,
      this.micGroup,
      moreGroup,
    );
    // Absent outside a browser (the DOM test environment): the row stays whole.
    if (typeof ResizeObserver === 'function') {
      this.resize = new ResizeObserver(() => this.fit());
      this.resize.observe(this.element);
    }

    // Selection bubble: what is used on a selection all the time.
    const bb = {
      strong: button('bold', t('rich_editor_bold'), { pressable: true, shortcut: `${MOD}+B` }),
      em: button('italic', t('rich_editor_italic'), { pressable: true, shortcut: `${MOD}+I` }),
      link: button('link', t('rich_editor_link'), { pressable: true }),
    };
    bb.strong.addEventListener('click', () => this.run(cmd.toggle('strong')));
    bb.em.addEventListener('click', () => this.run(cmd.toggle('em')));
    bb.link.addEventListener('click', () => this.editLink());
    bb.size = this.sizeButton(this.bubble);
    this.bubble.append(bb.strong, bb.em, bb.link, bb.size);

    this.buttons = b;
    this.bubbleButtons = bb;
  }

  sizeButton(parent) {
    const { t, cmd } = this;
    const b = button(null, t('rich_editor_size'), { text: 'M', trailing: 'chevron-down', popup: true });
    b.classList.add('tf-rich-editor__select', 'tf-rich-editor__size');
    this.dropdown(
      b,
      () => SIZE_STEPS.map((s) => menuItem(s, t(`rich_editor_size_${s}`), null, { shortcut: s.toUpperCase() })),
      (s) => this.run(cmd.setSize(s === 'm' ? null : s)),
      parent,
    );
    return b;
  }

  moreMenu(menu) {
    const { t } = this;
    const view = this.view();
    const folded = [];
    if (this.lists.hidden) {
      const list = view ? this.cmd.listKind(view.state) : null;
      folded.push(
        menuItem('bullet_list', t('rich_editor_bullet_list'), list === 'bullet_list' ? 'check' : 'list'),
        menuItem('ordered_list', t('rich_editor_ordered_list'), list === 'ordered_list' ? 'check' : 'list-ordered'),
        menuItem('task_list', t('rich_editor_task_list'), list === 'task_list' ? 'check' : 'check-square'),
        document.createElement('tf-menu-divider'),
      );
    }
    if (this.inserts.hidden) {
      folded.push(
        menuItem('link', t('rich_editor_link'), 'link'),
        menuItem('image', t('rich_editor_image_insert'), 'image'),
      );
      // Inside a table the folded table button offers what its own menu does.
      if (view && this.tables.inTable(view.state)) {
        folded.push(document.createElement('tf-menu-divider'));
        for (const item of this.tableMenu(menu)) {
          const action = item.getAttribute?.('action');
          if (action) item.setAttribute('action', `table:${action}`);
          folded.push(item);
        }
      } else {
        folded.push(menuItem('table', t('rich_editor_table'), 'table'));
      }
      folded.push(document.createElement('tf-menu-divider'));
    }
    const items = [
      ...folded,
      menuItem('strike', t('rich_editor_strike'), 'strikethrough'),
      menuItem('highlight', t('rich_editor_highlight'), 'highlighter'),
      menuItem('code', t('rich_editor_code'), 'code'),
      document.createElement('tf-menu-divider'),
      menuItem('wikilink', t('rich_editor_wikilink'), 'wikilink', { shortcut: '[[' }),
      menuItem('callout', t('rich_editor_callout'), 'callout'),
      menuItem('rule', t('rich_editor_rule'), 'minus'),
      menuItem('indent', t('rich_editor_indent'), 'indent', { shortcut: 'Tab' }),
      menuItem('outdent', t('rich_editor_outdent'), 'outdent', { shortcut: 'Shift+Tab' }),
      document.createElement('tf-menu-divider'),
      menuItem('color:', t('rich_editor_color_default'), 'color'),
      ...RICHDOC_COLORS.map((c) => {
        const item = menuItem(`color:${c}`, t(`rich_editor_color_${c}`), 'color');
        item.setAttribute('data-color', c);
        return item;
      }),
    ];
    return items;
  }

  moreAction(action) {
    const { cmd } = this;
    if (action.startsWith('color:')) {
      this.run(cmd.setColor(action.slice(6) || null));
      return;
    }
    if (action.startsWith('table:')) {
      this.tableAction(action.slice(6));
      return;
    }
    switch (action) {
      case 'bullet_list':
      case 'ordered_list':
      case 'task_list':
        this.run(cmd.toggleList(action));
        break;
      case 'link': this.editLink(); break;
      case 'image': this.pickImage(); break;
      case 'table': this.run(this.tables.insert(3, 3)); break;
      case 'strike':
      case 'highlight':
      case 'code':
        this.run(cmd.toggle(action));
        break;
      case 'wikilink': {
        const view = this.view();
        if (view) this.wiki?.start(view);
        break;
      }
      case 'callout': this.run(cmd.toggleCallout); break;
      case 'rule': this.run(cmd.insertRule); break;
      case 'indent': this.run(cmd.indent); break;
      case 'outdent': this.run(cmd.outdent); break;
      default: break;
    }
  }

  tableMenu(menu) {
    const { t, tables } = this;
    const view = this.view();
    if (!view || !tables.inTable(view.state)) return [this.gridPicker()];
    const state = view.state;
    const rect = this.vendor.tables.selectedRect(state);
    this.tableTarget = { menu, rect };
    const header = rect.top === 0;
    const align = tables.columnAlign(state);
    const items = [
      menuItem('row-before', t('rich_editor_table_row_before'), 'arrow-up'),
      menuItem('row-after', t('rich_editor_table_row_after'), 'arrow-down'),
      menuItem('col-before', t('rich_editor_table_col_before'), 'arrow-left'),
      menuItem('col-after', t('rich_editor_table_col_after'), 'arrow-right'),
      document.createElement('tf-menu-divider'),
      ...['left', 'center', 'right'].map((a) =>
        menuItem(`align-${a}`, t(`rich_editor_table_align_${a}`), (align ?? 'left') === a ? 'check' : null)),
      document.createElement('tf-menu-divider'),
      menuItem('row-delete', t('rich_editor_table_row_delete'), 'trash', { danger: true }),
      menuItem('col-delete', t('rich_editor_table_col_delete'), 'trash', { danger: true }),
      menuItem('table-delete', t('rich_editor_table_delete'), 'trash', { danger: true }),
    ];
    // GFM needs the header row: it is never added before or removed alone.
    if (header) {
      for (const item of items) {
        const action = item.getAttribute?.('action');
        if (action === 'row-before' || action === 'row-delete') item.setAttribute('disabled', '');
      }
    }
    return items;
  }

  tableAction(action) {
    const { tables } = this;
    const map = {
      'row-before': tables.addRowBefore,
      'row-after': tables.addRowAfter,
      'col-before': tables.addColumnBefore,
      'col-after': tables.addColumnAfter,
      'row-delete': tables.deleteRow,
      'col-delete': tables.deleteColumn,
      'table-delete': tables.deleteTable,
      'align-left': tables.alignColumn(null),
      'align-center': tables.alignColumn('center'),
      'align-right': tables.alignColumn('right'),
    };
    if (map[action]) this.run(map[action]);
  }

  /// Size grid: hover or arrows pick columns x rows, click or Enter inserts.
  gridPicker() {
    const { t, tables } = this;
    const picker = document.createElement('tf-grid-picker');
    picker.setAttribute('max-cols', String(GRID_MAX_COLS));
    picker.setAttribute('max-rows', String(GRID_MAX_ROWS));
    // GFM needs the header row and one body row.
    picker.setAttribute('min-rows', '2');
    picker.setAttribute('label', t('rich_editor_table'));
    picker.format = ({ cols, rows }) => t('rich_editor_table_grid', { cols, rows });
    picker.addEventListener('pick', (event) => {
      if (!picker.closest('tf-menu[open]')) return;
      for (const menu of this.menus) menu.close();
      this.run(tables.insert(event.detail.cols, event.detail.rows));
    });
    requestAnimationFrame(() => picker.focus());
    return picker;
  }

  imagePicker() {
    const picker = document.createElement('tf-file-input');
    picker.setAttribute('variant', 'icon');
    picker.setAttribute('icon', 'image');
    picker.setAttribute('label', this.t('rich_editor_image_insert'));
    picker.setAttribute('accept', RASTER_IMAGE_TYPES.join(','));
    picker.setAttribute('multiple', '');
    picker.addEventListener('change', (event) => {
      const files = event.detail?.files;
      const view = this.view();
      if (picker === this.buttons.image && this.images && view?.editable && files?.length) {
        this.images.insertFiles(view, files);
        view.focus();
      }
      picker.clear();
    });
    return picker;
  }

  /// Opens the image file picker (the `/` menu's image entry).
  pickImage() {
    this.buttons.image.open();
  }

  /// Link dialog: the address of the link at the caret / selection.
  editLink() {
    const view = this.view();
    if (!view?.editable || view.isDestroyed || this.linkDialog) return;
    const { t, cmd } = this;
    const range = cmd.linkRange(view.state);
    const modal = document.createElement('tf-modal');
    this.linkDialog = modal;
    modal.setAttribute('title', t('rich_editor_link'));
    modal.setAttribute('size', 'sm');
    const body = document.createElement('div');
    body.slot = 'body';
    const input = document.createElement('tf-input');
    input.setAttribute('label', t('rich_editor_link_url'));
    input.setAttribute('placeholder', 'https://');
    input.setAttribute('autocomplete', 'off');
    if (range?.href) input.setAttribute('value', range.href);
    body.append(input);
    const footer = document.createElement('div');
    footer.slot = 'footer';
    const close = () => {
      modal.removeAttribute('open');
      setTimeout(() => modal.remove(), 300);
      if (this.linkDialog === modal) this.linkDialog = null;
      if (this.view() === view && !view.isDestroyed) view.focus();
    };
    // A close or a permission change can precede an already queued click.
    const current = () => this.linkDialog === modal && this.view() === view && !view.isDestroyed && view.editable;
    const apply = () => {
      if (!current()) return;
      const value = input.value ?? input.getAttribute('value') ?? '';
      if (!cmd.setLink(value)(view.state, view.dispatch)) {
        input.setAttribute('error', t('rich_editor_link_invalid'));
        return;
      }
      close();
    };
    const actions = [];
    if (range?.href) {
      const remove = document.createElement('tf-button');
      remove.setAttribute('variant', 'ghost');
      remove.setAttribute('tone', 'critical');
      remove.textContent = t('rich_editor_link_remove');
      remove.addEventListener('click', () => {
        if (!current()) return;
        cmd.removeLink(view.state, view.dispatch);
        close();
      });
      actions.push(remove);
    }
    const cancel = document.createElement('tf-button');
    cancel.setAttribute('variant', 'secondary');
    cancel.textContent = t('rich_editor_link_cancel');
    cancel.addEventListener('click', close);
    const ok = document.createElement('tf-button');
    ok.setAttribute('variant', 'primary');
    ok.textContent = t('rich_editor_link_apply');
    ok.addEventListener('click', apply);
    actions.push(cancel, ok);
    footer.append(...actions);
    input.addEventListener('keydown', (event) => {
      if (event.key === 'Enter') {
        event.preventDefault();
        apply();
      }
    });
    modal.addEventListener('close', close, { once: true });
    modal.append(body, footer);
    document.body.append(modal);
    modal.setAttribute('open', '');
  }

  /// Sets `attr` of `el` when the value changed since the last call.
  put(el, attr, value) {
    const key = el;
    let cache = this.last.get(key);
    if (!cache) {
      cache = {};
      this.last.set(key, cache);
    }
    if (cache[attr] === value) return;
    cache[attr] = value;
    if (attr === 'text') {
      const span = el.querySelector('.tf-btn > span');
      if (span) span.textContent = value;
      else el.setAttribute('label', value);
    } else if (value === null || value === false) {
      el.removeAttribute(attr);
    } else {
      el.setAttribute(attr, value === true ? '' : String(value));
    }
  }

  /// Button states for `state`; `editable` hides the bars of a read-only note.
  update(state, { editable, focused, inert = false }) {
    const { cmd, tables } = this;
    const b = this.buttons;
    this.put(this.element, 'hidden', !editable && !inert);
    this.put(this.element, 'inert', !editable);
    this.element.classList.toggle('tf-rich-editor__toolbar--inert', !editable && inert);
    if (!editable) {
      this.closePopups();
      return;
    }
    if (this.tableTarget) {
      // A peer may have removed the selected cell. The command must never
      // act on its neighbor. Edits before the table only shift its offset.
      const { menu, rect } = this.tableTarget;
      const next = tables.inTable(state) && this.vendor.tables.selectedRect(state);
      if (!next || next.table !== rect.table || next.top !== rect.top || next.bottom !== rect.bottom
        || next.left !== rect.left || next.right !== rect.right) menu.close();
    }
    const history = this.vendor.yPm.yUndoPluginKey.getState(state);
    this.put(b.undo, 'disabled', !history?.hasUndoOps);
    this.put(b.redo, 'disabled', !history?.hasRedoOps);
    const kind = cmd.blockKind(state);
    this.put(b.block, 'text', this.t(`rich_editor_${BLOCK_LABEL[kind] || 'block_paragraph'}`));
    const size = cmd.sizeOf(state);
    const sizeText = (size || 'm').toUpperCase();
    this.put(b.size, 'text', sizeText);
    const code = cmd.inCode(state);
    for (const name of ['strong', 'em', 'underline']) {
      this.put(b[name], 'data-pressed', String(cmd.isMarkActive(state, name)));
      this.put(b[name], 'disabled', code);
    }
    const list = cmd.listKind(state);
    for (const name of ['bullet_list', 'ordered_list', 'task_list']) this.put(b[name], 'data-pressed', String(list === name));
    const link = cmd.isMarkActive(state, 'link');
    this.put(b.link, 'data-pressed', String(link));
    this.put(b.table, 'data-pressed', String(tables.inTable(state)));
    const dictating = this.dictation.active();
    const blocked = this.dictation.blocked();
    this.put(this.micGroup, 'hidden', !this.dictation.available() && !blocked);
    this.put(b.mic, 'disabled', !!blocked);
    this.put(b.mic, 'data-pressed', String(dictating));
    const micLabel = this.t(dictating ? 'rich_editor_dictation_stop' : 'rich_editor_dictation_start');
    this.put(b.mic, 'aria-label', micLabel);
    this.put(b.mic, 'title', blocked ?? micLabel);

    const bb = this.bubbleButtons;
    const sel = state.selection;
    const showBubble = focused && !sel.empty && sel instanceof this.vendor.state.TextSelection && !code;
    if (!showBubble) {
      this.hideBubble();
      return;
    }
    this.put(bb.strong, 'data-pressed', String(cmd.isMarkActive(state, 'strong')));
    this.put(bb.em, 'data-pressed', String(cmd.isMarkActive(state, 'em')));
    this.put(bb.link, 'data-pressed', String(link));
    this.put(bb.size, 'text', sizeText);
    this.placeBubble(sel);
  }

  placeBubble(sel) {
    const view = this.view();
    if (!view) return;
    const start = view.coordsAtPos(sel.from);
    const end = view.coordsAtPos(sel.to);
    const hostRect = this.host.getBoundingClientRect();
    if (this.bubble.hidden) this.bubble.hidden = false;
    const width = this.bubble.offsetWidth;
    const height = this.bubble.offsetHeight;
    const center = (Math.min(start.left, end.left) + Math.max(start.right, end.right)) / 2;
    const left = Math.min(Math.max(center - hostRect.left - width / 2, 0), Math.max(0, hostRect.width - width));
    const above = start.top - hostRect.top - height - 8;
    const top = above >= 0 ? above : end.bottom - hostRect.top + 8;
    this.bubble.style.left = `${left}px`;
    this.bubble.style.top = `${top}px`;
  }

  hideBubble() {
    if (!this.bubble.hidden) this.bubble.hidden = true;
  }

  destroy() {
    this.unbind();
    this.resize?.disconnect();
    for (const menu of this.menus) menu.remove();
    this.menus = [];
    this.element.remove();
    this.bubble.remove();
  }
}
