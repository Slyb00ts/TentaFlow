// =============================================================================
// File: lib/editor/suggest.js
// Purpose: Typed menus of the rich note editor (`/` commands, `[[` note
//          links): a plugin that opens when the trigger is TYPED (not when the
//          caret wanders into old text), follows the query typed after it and
//          closes when the caret leaves it, plus the list shown in a `tf-menu`
//          anchored at the trigger, with the keys it answers to in its footer. Focus never leaves the note: arrows move
//          the `active` item, Enter / Tab pick it, Escape closes. While closed
//          the plugin costs one comparison per keystroke.
// Example: plugins.push(typeaheadPlugin(vendor, host, {
//            name: 'slash', trigger: '/', opensAfter: (before) => /^$|\s$/.test(before),
//            maxQuery: 24, items: (q) => [...], pick: (view, item, range) => {...} }));
// =============================================================================

/// Footer of a typed menu (N02): the keys it answers to.
function keyHints(t) {
  const hint = (keys, key) => {
    const span = document.createElement('span');
    span.className = 'tf-menu-hint';
    span.slot = 'footer';
    for (const k of keys) {
      const kbd = document.createElement('kbd');
      kbd.textContent = k;
      span.append(kbd);
    }
    span.append(t(key));
    return span;
  };
  return [
    hint(['\u2191', '\u2193'], 'rich_editor_menu_hint_choose'),
    hint(['Enter'], 'rich_editor_menu_hint_insert'),
    hint(['Esc'], 'rich_editor_menu_hint_close'),
  ];
}

/// The list under a trigger. Items: `{label, hint?, icon?, shortcut?, match?}`;
/// `match` is the typed text marked in the label.
class SuggestMenu {
  constructor(host, t, onPick, onDismiss) {
    this.host = host;
    this.t = t;
    this.footer = null;
    this.onPick = onPick;
    this.onDismiss = onDismiss;
    this.menu = null;
    this.anchor = null;
    this.items = [];
    this.active = 0;
    this.shown = false;
    this.hiding = false;
  }

  ensure() {
    if (this.menu) return;
    this.anchor = document.createElement('span');
    this.anchor.className = 'tf-rich-editor__caret-anchor';
    this.menu = document.createElement('tf-menu');
    this.menu.classList.add('tf-rich-editor__suggest');
    this.menu.setAttribute('placement', 'bottom-start');
    this.host.append(this.anchor, this.menu);
    this.menu.anchor = this.anchor;
    // Picking with the pointer must not take the caret out of the note.
    this.menu.addEventListener('pointerdown', (event) => event.preventDefault());
    this.menu.addEventListener('action', (event) => {
      event.stopPropagation();
      const index = Number(event.detail.action);
      if (Number.isInteger(index)) this.onPick(index);
    });
    // The menu's open/close events bubble; nothing outside the editor owns them.
    this.menu.addEventListener('open', (event) => {
      event.stopPropagation();
      this.shown = true;
    });
    this.menu.addEventListener('close', (event) => {
      event.stopPropagation();
      // tf-menu also reports `close` for an attribute change while closed; only
      // a menu that was open and closed by the user (Escape, outside click)
      // dismisses the typed trigger. A close the editor asked for does not.
      const wasShown = this.shown;
      const asked = this.hiding;
      this.shown = false;
      this.hiding = false;
      if (wasShown && !asked) this.onDismiss();
    });
  }

  /// Shows `items` under the viewport rectangle `rect` of the trigger.
  show(items, heading, rect) {
    this.ensure();
    const hostRect = this.host.getBoundingClientRect();
    this.anchor.style.left = `${rect.left - hostRect.left}px`;
    this.anchor.style.top = `${rect.top - hostRect.top}px`;
    this.anchor.style.height = `${Math.max(1, rect.bottom - rect.top)}px`;
    this.items = items;
    this.active = Math.min(this.active, Math.max(0, items.length - 1));
    if (heading) this.menu.setAttribute('heading', heading);
    else this.menu.removeAttribute('heading');
    const rows = items.map((item, i) => {
      const row = document.createElement('tf-menu-item');
      row.setAttribute('action', String(i));
      row.setAttribute('label', item.label);
      if (item.icon) row.setAttribute('icon', item.icon);
      if (item.hint) row.setAttribute('hint', item.hint);
      if (item.shortcut) row.setAttribute('shortcut', item.shortcut);
      if (item.match) row.setAttribute('match', item.match);
      if (item.disabled) row.setAttribute('disabled', '');
      if (i === this.active) row.setAttribute('active', '');
      return row;
    });
    if (!this.footer) this.footer = keyHints(this.t);
    this.menu.replaceChildren(...rows, ...this.footer);
    if (!this.menu.hasAttribute('open')) this.menu.open();
  }

  move(delta) {
    if (!this.items.length) return;
    this.active = (this.active + delta + this.items.length) % this.items.length;
    [...this.menu.querySelectorAll(':scope > tf-menu-item')].forEach((row, i) => row.toggleAttribute('active', i === this.active));
  }

  hide() {
    this.active = 0;
    this.items = [];
    if (!this.menu || !this.menu.hasAttribute('open')) return;
    this.hiding = true;
    this.menu.close();
  }

  destroy() {
    this.hide();
    this.menu?.remove();
    this.anchor?.remove();
    this.menu = null;
    this.anchor = null;
  }
}

/**
 * @param {object} vendor - editor vendor bundle
 * @param {HTMLElement} host - positioned element the menu is placed in
 * @param {object} cfg
 * @param {string} cfg.name - plugin key name
 * @param {string} cfg.trigger - text that opens the menu (`/`, `[[`)
 * @param {(before: string) => boolean} cfg.opensAfter - whether the text
 *   before the trigger (in its block) lets it open there
 * @param {number} cfg.maxQuery - longest query kept open
 * @param {RegExp} cfg.queryChars - characters a query may hold
 * @param {(query: string, state) => {items: object[], heading?: string}} cfg.items
 * @param {(view, item, range: {from, to}) => void} cfg.pick
 * @param {() => boolean} cfg.enabled
 * @param {(key: string) => string} cfg.t - i18n of the key hints
 */
export function typeaheadPlugin(vendor, host, cfg) {
  const { Plugin, PluginKey } = vendor.state;
  const key = new PluginKey(`tf-rich-editor-${cfg.name}`);
  const last = cfg.trigger[cfg.trigger.length - 1];
  const lead = cfg.trigger.slice(0, -1);

  const range = (state, open) => {
    const { selection, doc } = state;
    if (!selection.empty) return null;
    const head = selection.head;
    const queryFrom = open.from + cfg.trigger.length;
    if (head < queryFrom || head - queryFrom > cfg.maxQuery) return null;
    const $from = doc.resolve(open.from);
    if (!$from.parent.isTextblock || $from.end() < head || $from.start() > open.from) return null;
    if (doc.textBetween(open.from, queryFrom, '\n', '\ufffc') !== cfg.trigger) return null;
    const query = doc.textBetween(queryFrom, head, '\n', '\ufffc');
    if (!cfg.queryChars.test(query)) return null;
    return { from: open.from, to: head, query };
  };

  let menu = null;
  let current = null;

  const pick = (view, index) => {
    const open = key.getState(view.state);
    const item = current && current.items[index];
    if (!open || !item || item.disabled) return;
    view.dispatch(view.state.tr.setMeta(key, { close: true }));
    cfg.pick(view, item, { from: open.from, to: open.to });
    view.focus();
  };

  const plugin = new Plugin({
    key,
    state: {
      init: () => null,
      apply(tr, value, _old, state) {
        const meta = tr.getMeta(key);
        if (meta?.close) return null;
        if (meta?.open !== undefined) return range(state, { from: meta.open });
        if (!value) return null;
        if (!tr.docChanged && !tr.selectionSet) return value;
        return range(state, { from: tr.mapping.map(value.from, -1) });
      },
    },
    props: {
      handleTextInput(view, from, to, text) {
        if (text !== last || !cfg.enabled() || key.getState(view.state)) return false;
        const $from = view.state.doc.resolve(from);
        if (!$from.parent.isTextblock || $from.parent.type.spec.code) return false;
        const before = $from.parent.textBetween(0, $from.parentOffset, '\n', '\ufffc');
        if (lead && !before.endsWith(lead)) return false;
        if (!cfg.opensAfter(before.slice(0, before.length - lead.length))) return false;
        const tr = view.state.tr.insertText(text, from, to);
        view.dispatch(tr.setMeta(key, { open: from - lead.length }));
        return true;
      },
      handleKeyDown(view, event) {
        if (!key.getState(view.state) || !current) return false;
        if (event.key === 'ArrowDown' || event.key === 'ArrowUp') {
          menu.move(event.key === 'ArrowDown' ? 1 : -1);
          return true;
        }
        const chosen = current.items[menu.active];
        if ((event.key === 'Enter' || event.key === 'Tab') && chosen && !chosen.disabled) {
          pick(view, menu.active);
          return true;
        }
        if (event.key === 'Escape') {
          view.dispatch(view.state.tr.setMeta(key, { close: true }));
          return true;
        }
        return false;
      },
    },
    view(editorView) {
      menu = new SuggestMenu(
        host,
        cfg.t,
        (index) => pick(editorView, index),
        () => {
          if (key.getState(editorView.state)) editorView.dispatch(editorView.state.tr.setMeta(key, { close: true }));
        },
      );
      return {
        update(view, prevState) {
          const open = key.getState(view.state);
          const before = key.getState(prevState);
          if (open === before) return;
          if (!open) {
            current = null;
            menu.hide();
            return;
          }
          if (before && before.query === open.query && before.from === open.from && current) return;
          current = cfg.items(open.query, view.state);
          menu.show(current.items, current.heading || '', view.coordsAtPos(open.from));
        },
        destroy() {
          menu.destroy();
          menu = null;
          current = null;
        },
      };
    },
  });

  /// Types the trigger at the caret and opens the menu (toolbar, slash menu).
  plugin.start = (view) => {
    const { from, to } = view.state.selection;
    const tr = view.state.tr.insertText(cfg.trigger, from, to);
    view.dispatch(tr.setMeta(key, { open: from }).scrollIntoView());
    view.focus();
  };
  return plugin;
}
