// =============================================================================
// File: sdk-runtime/panel-palette.js
// Purpose: The panel side of `PanelShell.palette` (ADDON_BINARY_PROTOCOL
// §10.10). Builds the host that lib/palette-registry.js `registerPanelPalette`
// asks for: section labels from BindRefs, source items from the panel's
// collections filtered by the source conditions (collection-query rules),
// newest first by `updated_at`, handlers run with `__item` = the chosen
// element, the backend section's
// action sent with `{"query": text}` and its results read from state. While
// the panel is open, a delta of a source collection tells an open palette to
// recompute its local sections (once per animation frame).
// Example:
//   const off = bindPanelPalette(`panel:${addonId}/${panelId}`, shell.palette, {
//     renderStore: () => renderer.renderStore, store: () => store, collections,
//     run: (handler, opts) => executor.run(handler, null, opts),
//     send: (actionId, params) => sendAction(addonId, panelId, epoch, actionId, params),
//   });
//   off();   // panel closed
// =============================================================================

import { registerPanelPalette, paletteProvidersChanged } from '/js/lib/palette-registry.js';
import { resolveBindRef, createStoreScope } from './bind-resolver.js';

// Source items newest first (§10.10): what an empty text lists, and the
// order ties keep while ranking. An item without the field goes last.
const RECENT_FIRST = Object.freeze([Object.freeze({ field: 'updated_at', direction: 'desc' })]);

/// The `host` of `registerPanelPalette` over one panel session.
/// env = {
///   renderStore(): store carrying i18n and collections (BindRef reads),
///   store(): the panel StateStore (backend results),
///   collections: registry with get(collectionId),
///   run(handler, { scope }): runs a handler; `scope` answers `__item`,
///   send(actionId, params, { onOutcome }): sends a backend action (Core keeps
///     it on the `latest` lane: walk_shell declares the palette action there);
///     null when nothing was sent, `onOutcome(outcome)` follows its ack,
/// }
export function createPanelPaletteHost(env) {
  // source -> { ids, items }: the item array follows the query result, which
  // the collection caches per data version and condition values.
  const itemsCache = new WeakMap();
  const resolveIn = (store) => (ref) => resolveBindRef(ref, store);
  return {
    label(bindRef) {
      if (!bindRef) return '';
      const v = resolveBindRef(bindRef, env.renderStore());
      return v == null ? '' : String(v);
    },
    sourceItems(source) {
      const collection = env.collections.get(source.collectionId);
      if (!collection) return [];
      const { ids } = collection.query(
        { conditions: source.conditions ?? [], sort: RECENT_FIRST },
        resolveIn(env.renderStore()),
      );
      const hit = itemsCache.get(source);
      if (hit && hit.ids === ids) return hit.items;
      const items = [];
      for (const id of ids) {
        const item = collection.item(id);
        if (item !== undefined) items.push(item);
      }
      itemsCache.set(source, { ids, items });
      return items;
    },
    run(handler, item) {
      const base = env.renderStore();
      const scope = item == null ? base : createStoreScope(base, { item }).store;
      return env.run(handler, { scope });
    },
    sendQuery(backend, text, onOutcome) {
      return env.send(backend.actionId, { query: text }, { onOutcome });
    },
    readResults(backend) {
      return env.store().read(backend.resultsPath);
    },
    subscribeResults(backend, fn) {
      const store = env.store();
      return store.subscribe(backend.resultsPath, () => fn(store.read(backend.resultsPath)));
    },
  };
}

/// Registers the panel's palette providers under `scope` and keeps an open
/// palette current with the source collections. Returns the unregister.
export function bindPanelPalette(scope, decl, env, { schedule = requestAnimationFrame, cancel = cancelAnimationFrame } = {}) {
  const unregister = registerPanelPalette(scope, decl, createPanelPaletteHost(env));
  const offs = [];
  let frame = 0;
  const changed = () => {
    if (frame) return;
    frame = schedule(() => {
      frame = 0;
      paletteProvidersChanged();
    });
  };
  // Sources and the collections their `collection_field` conditions read.
  const ids = new Set();
  for (const source of decl && Array.isArray(decl.sources) ? decl.sources : []) {
    ids.add(source.collectionId);
    for (const c of Array.isArray(source.conditions) ? source.conditions : []) {
      const value = c && (Array.isArray(c) ? c.find((e) => e[0] === 2)?.[1] : c.value);
      if (value && value.kind === 'collection_field') ids.add(value.collection_id);
    }
  }
  for (const id of ids) {
    const collection = env.collections.get(id);
    if (collection) offs.push(collection.subscribe(changed));
  }
  return () => {
    for (const off of offs) off();
    if (frame) cancel(frame);
    frame = 0;
    unregister();
  };
}
