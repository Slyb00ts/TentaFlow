// =============================================================================
// File: sdk-runtime/panel-palette.test.js
// Description: The panel side of PanelShell.palette over the real registry
// (lib/palette-registry.js): collection sources filtered by their
// conditions and folded search, commands, handlers run with `__item` = the
// chosen element, the backend section (query sent once, results shown only
// for the current text), refresh after a collection delta, unregister.
// =============================================================================

import './_dom-test-harness.js';
import { test } from 'node:test';
import assert from 'node:assert/strict';

const { StateStore, UiState } = await import('./state-store.js');
const { CollectionRegistry } = await import('./collection-store.js');
const { installFoldTable } = await import('./collection-query.js');
installFoldTable([['ł', 'l'], ['ó', 'o'], ['ź', 'z'], ['Ł', 'l']]);
const { createStoreScope } = await import('./bind-resolver.js');
const { createPanelPaletteHost } = await import('./panel-palette.js');

const P = (...segs) => segs.map((value) => ({ kind: 'key', value }));
const LIT = (value) => ({ kind: 'literal', value });
const BOUND = (...segs) => ({ kind: 'bound', path: P(...segs) });

function env() {
  const ui = new UiState({ storage: null });
  const store = new StateStore({ addon_id: 'a', panel_id: 'p', panel_epoch: 1, ui });
  store.applySnapshot({ entries: [], state_revision: 0, truncated: false });
  const collections = new CollectionRegistry({ onGap: () => {} });
  collections.declare([{ id: 'notes', maxItems: 100 }]);
  collections.applyDelta({
    collectionId: 'notes', baseSeq: 0, seq: 1, reset: true, finalChunk: true, removes: [],
    upserts: [
      { id: 'n1', title: 'Łódź - wyjazd', folder: 'Praca', trashed: false },
      { id: 'n2', title: 'Lista zakupów', folder: 'Dom', trashed: false },
      { id: 'n3', title: 'Stara łódka', folder: 'Dom', trashed: true },
    ],
  });
  const renderStore = createStoreScope(store, {
    i18n: { locale: 'pl', texts: { 'palette.notes': 'Notatki', 'palette.new': 'Nowa notatka', 'palette.fts': 'W treści' } },
    collections,
  }).store;
  const runs = [];
  const sentQueries = [];
  const e = {
    renderStore: () => renderStore,
    store: () => store,
    collections,
    run: (handler, { scope }) => runs.push({ handler, item: scope.read(P('__item')), id: scope.read(P('__item', 'id')) }),
    send: (actionId, params) => sentQueries.push({ actionId, params }),
  };
  return { e, store, ui, collections, runs, sentQueries };
}

const decl = {
  sources: [{
    id: 'notes', label: { kind: 'i18n', key: 'palette.notes' }, collectionId: 'notes',
    titleField: 'title', subtitleField: 'folder',
    conditions: [{ field: 'trashed', op: 'eq', value: LIT(false) }],
    handler: { kind: 'local', action: { kind: 'list_add', path: P('__ui', 'tabs'), value: BOUND('__item', 'id'), max_len: 8 } },
  }],
  commands: [{ id: 'new', label: { kind: 'i18n', key: 'palette.new' }, handler: { kind: 'backend', action_id: 'new_note', params: {} } }],
  backend: {
    label: { kind: 'i18n', key: 'palette.fts' }, actionId: 'fts_search', resultsPath: P('search', 'palette'),
    minQueryChars: 2, handler: { kind: 'backend', action_id: 'open_note', params: {} },
  },
};

test('host: labels, source items through their conditions, handlers with __item', () => {
  const { e, runs, ui } = env();
  const host = createPanelPaletteHost(e);
  assert.equal(host.label(decl.sources[0].label), 'Notatki');
  const items = host.sourceItems(decl.sources[0]);
  assert.deepEqual(items.map((i) => i.id), ['n1', 'n2'], 'trashed notes are not offered');
  assert.equal(host.sourceItems(decl.sources[0]), items, 'unchanged collection: same array');
  ui.write(P('__ui', 'folder'), 'Dom');
  const bound = { ...decl.sources[0], conditions: [{ field: 'folder', op: 'eq', value: BOUND('__ui', 'folder') }] };
  assert.deepEqual(host.sourceItems(bound).map((i) => i.id), ['n2', 'n3']);
  host.run(decl.sources[0].handler, items[0]);
  host.run(decl.commands[0].handler, null);
  assert.equal(runs[0].id, 'n1');
  assert.equal(runs[1].item, undefined, 'a command has no __item');
});
