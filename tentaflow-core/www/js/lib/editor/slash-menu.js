// =============================================================================
// File: lib/editor/slash-menu.js
// Purpose: The `/` menu of the rich note editor: typed at the start of a line
//          or after a space, it lists block and insert commands filtered by
//          the text typed after the slash (label and keywords, accents
//          ignored). The pick removes `/query` and runs the command. A text
//          mark picked here (strike, highlight) covers the caret's whole line:
//          a slash command has no selection to work on.
// Example: plugins.push(slashMenuPlugin(vendor, host, schema, {
//            t, commands, tables, wiki, pickImage, enabled: () => true }));
// =============================================================================

import { typeaheadPlugin } from './suggest.js';

const fold = (text) => text.normalize('NFD').replace(/\p{M}/gu, '').toLowerCase();

/**
 * @param {object} opts
 * @param {(key: string) => string} opts.t
 * @param {object} opts.commands - editorCommands()
 * @param {object} opts.tables - tableCommands()
 * @param {object} opts.wiki - the wiki-link typeahead plugin (`start`)
 * @param {() => void} opts.pickImage - opens the image file picker
 * @param {() => boolean} opts.enabled
 */
export function slashMenuPlugin(vendor, host, schema, opts) {
  const { t, commands: cmd, tables } = opts;
  const { TextSelection } = vendor.state;

  /// Applies a mark command to the caret's whole textblock, caret at its end.
  const onLine = (command) => (view) => {
    const { $from } = view.state.selection;
    if (!$from.parent.isTextblock || $from.parent.content.size === 0) return;
    const select = view.state.tr.setSelection(TextSelection.create(view.state.doc, $from.start(), $from.end()));
    view.dispatch(select);
    command(view.state, view.dispatch);
    view.dispatch(view.state.tr.setSelection(TextSelection.create(view.state.doc, view.state.selection.to)));
  };
  const run = (command) => (view) => command(view.state, view.dispatch);

  const ENTRIES = [
    { key: 'block_h1', icon: 'heading', shortcut: '#', words: 'h1 title', action: run(cmd.setBlock('h1')) },
    { key: 'block_h2', icon: 'heading', shortcut: '##', words: 'h2', action: run(cmd.setBlock('h2')) },
    { key: 'block_h3', icon: 'heading', shortcut: '###', words: 'h3', action: run(cmd.setBlock('h3')) },
    { key: 'bullet_list', icon: 'list', shortcut: '-', words: 'ul', action: run(cmd.toggleList('bullet_list')) },
    { key: 'ordered_list', icon: 'list-ordered', shortcut: '1.', words: 'ol', action: run(cmd.toggleList('ordered_list')) },
    { key: 'task_list', icon: 'check-square', shortcut: '[ ]', words: 'todo checkbox', action: run(cmd.toggleList('task_list')) },
    { key: 'table', icon: 'table', words: 'grid', action: run(tables.insert(3, 3)) },
    { key: 'image_insert', icon: 'image', words: 'image picture photo', action: () => opts.pickImage() },
    { key: 'callout', icon: 'callout', words: 'note', action: run(cmd.toggleCallout) },
    { key: 'block_quote', icon: 'quote', shortcut: '>', words: 'blockquote', action: run(cmd.setBlock('blockquote')) },
    { key: 'block_code', icon: 'code', shortcut: '```', words: 'pre', action: run(cmd.setBlock('code_block')) },
    { key: 'rule', icon: 'minus', shortcut: '---', words: 'hr divider', action: run(cmd.insertRule) },
    { key: 'wikilink', icon: 'wikilink', shortcut: '[[', words: 'note', action: (view) => opts.wiki.start(view) },
    { key: 'strike', icon: 'strikethrough', words: 'strikethrough', action: onLine(cmd.toggle('strike')) },
    { key: 'highlight', icon: 'highlighter', words: 'mark', action: onLine(cmd.toggle('highlight')) },
    { key: 'indent', icon: 'indent', shortcut: 'Tab', words: '', action: run(cmd.indent) },
    { key: 'outdent', icon: 'outdent', shortcut: 'Shift+Tab', words: '', action: run(cmd.outdent) },
  ];

  let folded = null;
  const haystacks = () => {
    // Texts are read on first use, after the i18n tables are in place.
    if (!folded) folded = ENTRIES.map((e) => fold(`${t(`rich_editor_${e.key}`)} ${e.key} ${e.words}`));
    return folded;
  };

  return typeaheadPlugin(vendor, host, {
    name: 'slash',
    trigger: '/',
    // At the start of a line or after a space; `a/b` stays text.
    opensAfter: (before) => before === '' || /\s$/.test(before),
    maxQuery: 24,
    queryChars: /^\S*$/,
    enabled: opts.enabled,
    t: t,
    items(query) {
      const terms = fold(query).split(/\s+/).filter(Boolean);
      const texts = haystacks();
      const items = [];
      ENTRIES.forEach((entry, i) => {
        if (!terms.every((term) => texts[i].includes(term))) return;
        items.push({ label: t(`rich_editor_${entry.key}`), icon: entry.icon, shortcut: entry.shortcut, entry });
      });
      if (!items.length) items.push({ label: t('rich_editor_slash_empty'), disabled: true });
      return { items };
    },
    pick(view, item, range) {
      if (!item.entry) return;
      view.dispatch(view.state.tr.delete(range.from, range.to));
      item.entry.action(view);
    },
  });
}
