// =============================================================================
// File: sdk-runtime/data-list-renderer.js
// Description: Renderer for Data Display List (0x0212) on the <tf-list> web
// component. Rows come from exactly one source:
//   - `items_path`: an array in panel state (each item should carry a string
//     `id`, the row key);
//   - `collection_id`: a client-side collection (PanelShell.collections)
//     filtered and sorted by `query`, whose bound values (typically `__ui`)
//     are read from the store, so a filter changes the list with no traffic.
// A row is an instance of `item_template_id` from PanelShell.templates, with
// `__item` paths reading that row's element; when the panel declares no such
// template an items_path list shows the default title/sub rows. With
// `row_height_px` and `virtualize` (always for a collection) the list is
// virtual: only rows near the viewport exist, an element change updates its
// own row subtree. Collection deltas are batched per animation frame; a
// filter change refreshes in a microtask, so the result reaches the DOM in
// the task of the input that caused it. A sort preset (`query.sort_presets`)
// is chosen by the value at `query.sort_preset_path`.
// A click emits `item_click` with `{ id, index }`. With `selected_path` (a
// `__ui` path holding the selected id - the item's `id`, or a text item
// itself) the selected row is highlighted and the list is a focusable
// listbox: ArrowUp / ArrowDown move the selection in display order, Enter
// emits `item_click` for it, and a click writes the path before its
// `item_click`. None of it sends anything to the addon.
// `orientation` 'horizontal' lays the rows out in one row (a tab bar); with
// `selected_path` it is a tab list moved through with ArrowLeft /
// ArrowRight / Home / End, activated on selection: each move writes the
// path and emits `item_click`, like a click (Enter adds nothing). Delete
// clicks the selected tab's single control (its close button). It is never
// virtual. `orientation` 'wrap' lays the rows out from the left over as many
// lines as they need (a tag cloud): every row clicks like a vertical one,
// the arrows are those of the horizontal list, and it is never virtual
// either. A click on a control inside a row (a tab's close button) runs
// only that control's handler: no selection, no `item_click`.
// Mod+click (Cmd on Apple) or a middle click on a row writes the path the
// same way and emits `item_aux_click` with `{ id, index }`; a list without
// that handler takes it as `item_click`. The keyboard never emits it.
//
// Empty state: with no rows, the optional `empty_state` EmptyState (0x0003)
// is shown. `max_visible` limits a non-virtual list to its first N rows.
//
// Spec ref: tentaflow-sdk-spec/src/protocol/ui/data/tables.rs List,
// docs/ADDON_BINARY_PROTOCOL_v1.md §6.9, §10.5, §10.7.
// =============================================================================

import { cloneStateValue, stateValuesEqual, subscribeChildren } from './state-store.js';
import {
  registerComponentRenderer,
  lookupComponentRenderer,
  registerComponentUpdater,
  lookupComponentUpdater,
  createCleanupScope,
  jsonKey,
} from './component-renderer.js';
import { resolveBindRef, subscribeBindRef, assertConditionValue } from './bind-resolver.js';
import { localSetState } from './component-renderer.js';
import { checkLimits } from './ui-limits.js';
import { setAttr } from '../lib/dom-patch.js';
import { updateListBody } from '../components/tf-list.js';
import { bindRowDrag } from './row-drag.js';

const DENSITIES = new Set(['compact', 'default', 'comfortable']);
const ORIENTATIONS = new Set(['vertical', 'horizontal', 'wrap']);
const EMPTY_STATE_TAG = 0x0003;

function requireEnum(v, set, ctx) {
  if (typeof v !== 'string' || !set.has(v)) {
    throw new TypeError(`${ctx}: expected one of ${[...set].join('/')}, got ${JSON.stringify(v)}`);
  }
  return v;
}
function requireBool(v, ctx) {
  if (typeof v !== 'boolean') throw new TypeError(`${ctx}: expected boolean, got ${typeof v}`);
  return v;
}
function requireU32(v, ctx) {
  if (typeof v === 'bigint') {
    if (v < 0n || v > 0xFFFFFFFFn) throw new TypeError(`${ctx}: expected u32`);
    return Number(v);
  }
  if (!Number.isInteger(v) || v < 0 || v > 0xFFFFFFFF) {
    throw new TypeError(`${ctx}: expected u32, got ${v}`);
  }
  return v;
}
function requirePath(v, ctx) {
  if (!Array.isArray(v)) throw new TypeError(`${ctx}: expected StatePath`);
  return v;
}
function requireString(v, ctx) {
  if (typeof v !== 'string') throw new TypeError(`${ctx}: expected string`);
  return v;
}
function assertOnlyKnownFields(fields, allowedKeys, name) {
  for (const [k] of fields) {
    if (!allowedKeys.has(k)) {
      throw new TypeError(`${name}: unknown field key ${k} (allowed: ${[...allowedKeys].join(',')})`);
    }
  }
}

function assertEmptyStateRef(c, ctx) {
  if (!c || typeof c !== 'object' || Array.isArray(c)) {
    throw new TypeError(`${ctx}: Component must be object`);
  }
  if (c.tag !== EMPTY_STATE_TAG) {
    throw new TypeError(`${ctx}: expected EmptyState (0x0003), got tag 0x${(c.tag || 0).toString(16)}`);
  }
  if (typeof c.id !== 'string') {
    throw new TypeError(`${ctx}.id must be a string`);
  }
  if (!Array.isArray(c.fields)) {
    throw new TypeError(`${ctx}.fields must be Array<[u8, Value]>`);
  }
}

/// Default row model for a list without a template (items_path only).
function itemToTfListItem(item, index) {
  if (item == null) return { id: `item-${index}`, title: '' };
  if (typeof item === 'string') return { id: `item-${index}`, title: item };
  if (typeof item !== 'object') return { id: `item-${index}`, title: String(item) };
  return {
    id: typeof item.id === 'string' ? item.id : `item-${index}`,
    title: item.label || item.title || item.id || '',
    sub: item.sub || item.subtitle || item.description || '',
    icon: item.icon || undefined,
    severity: item.severity || item.tone || undefined,
    chip: item.chip || undefined,
    chipTone: item.chipTone || item.chip_tone || undefined,
  };
}

// =============================================================================
// CollectionQuery (List field 8)
// =============================================================================

const QUERY_OPS = new Set(['eq', 'ne', 'lt', 'lte', 'gt', 'gte', 'in', 'contains', 'prefix']);
const SORT_DIRECTIONS = new Set(['asc', 'desc']);

/// Reads key `key` (named `name`) of an inline struct, decoded either as a
/// FieldMap `[[k, v], ...]` or as an object with named fields.
function inlineField(raw, key, name) {
  if (Array.isArray(raw)) {
    for (const entry of raw) {
      if (Array.isArray(entry) && entry.length === 2 && entry[0] === key) return entry[1];
    }
    return undefined;
  }
  return raw[name];
}

function assertInline(raw, keys, ctx) {
  if (raw == null || typeof raw !== 'object') throw new TypeError(`${ctx}: expected struct`);
  if (Array.isArray(raw)) {
    for (const entry of raw) {
      if (!Array.isArray(entry) || entry.length !== 2 || !keys.includes(entry[0])) {
        throw new TypeError(`${ctx}: unknown field ${Array.isArray(entry) ? entry[0] : entry}`);
      }
    }
  }
}

function parseSortKeys(raw, ctx) {
  return (raw ?? []).map((k, i) => {
    assertInline(k, [0, 1], `${ctx}[${i}]`);
    return {
      field: requireString(inlineField(k, 0, 'field'), `${ctx}[${i}].field`),
      direction: requireEnum(inlineField(k, 1, 'direction'), SORT_DIRECTIONS, `${ctx}[${i}].direction`),
    };
  });
}

/// Normalizes `CollectionQuery` to `{ conditions: [{ field, op, value }],
/// sort: [{ field, direction }], text_fields: [...], text, sort_presets:
/// [{ id, sort }], sort_preset_path }` where `value` and `text` stay
/// BindRefs and `sort_preset_path` is a `__ui` StatePath or null.
export function parseCollectionQuery(raw) {
  if (raw == null) {
    return { conditions: [], sort: [], text_fields: [], text: null, sort_presets: [], sort_preset_path: null };
  }
  assertInline(raw, [0, 1, 2, 3, 4, 5], 'List.query');
  const conditions = (inlineField(raw, 0, 'conditions') ?? []).map((c, i) => {
    assertInline(c, [0, 1, 2], `List.query.conditions[${i}]`);
    const field = requireString(inlineField(c, 0, 'field'), `List.query.conditions[${i}].field`);
    const op = requireEnum(inlineField(c, 1, 'op'), QUERY_OPS, `List.query.conditions[${i}].op`);
    const value = inlineField(c, 2, 'value');
    assertConditionValue(value, `List.query.conditions[${i}].value`);
    return { field, op, value };
  });
  const sort = parseSortKeys(inlineField(raw, 1, 'sort'), 'List.query.sort');
  const textFields = inlineField(raw, 2, 'text_fields') ?? [];
  if (!Array.isArray(textFields) || !textFields.every((f) => typeof f === 'string')) {
    throw new TypeError('List.query.text_fields must be Array<string>');
  }
  const text = inlineField(raw, 3, 'text') ?? null;
  const sortPresets = (inlineField(raw, 4, 'sort_presets') ?? []).map((p, i) => {
    assertInline(p, [0, 1], `List.query.sort_presets[${i}]`);
    return {
      id: requireString(inlineField(p, 0, 'id'), `List.query.sort_presets[${i}].id`),
      sort: parseSortKeys(inlineField(p, 1, 'sort'), `List.query.sort_presets[${i}].sort`),
    };
  });
  const presetPathRaw = inlineField(raw, 5, 'sort_preset_path') ?? null;
  const presetPath = presetPathRaw == null ? null : requireUiPath(presetPathRaw, 'List.query.sort_preset_path');
  if ((sortPresets.length > 0) !== (presetPath !== null)) {
    throw new TypeError('List.query: sort_presets and sort_preset_path go together');
  }
  return {
    conditions, sort, text_fields: textFields, text, sort_presets: sortPresets, sort_preset_path: presetPath,
  };
}

function requireUiPath(v, ctx) {
  const path = requirePath(v, ctx);
  const root = path[0];
  if (path.length < 2 || !root || root.kind !== 'key' || root.value !== '__ui') {
    throw new TypeError(`${ctx} must be a __ui path`);
  }
  return path;
}

function subscribeQuery(query, store, callback) {
  const offs = [];
  for (const c of query.conditions) offs.push(subscribeBindRef(c.value, store, callback));
  if (query.text != null) offs.push(subscribeBindRef(query.text, store, callback));
  if (query.sort_preset_path) offs.push(store.subscribe(query.sort_preset_path, callback));
  return () => { for (const off of offs) off(); };
}

// =============================================================================
// List (0x0212)
// =============================================================================

export const LIST_TAG = 0x0212;
const LIST_FIELD_KEYS = new Set([0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11]);

function parseList(component, ctx) {
  assertOnlyKnownFields(component.fields, LIST_FIELD_KEYS, 'List');

  const itemsPath = requirePath(ctx.readField(component.fields, 0), 'List.items_path');
  const itemTemplateId = requireString(ctx.readField(component.fields, 1), 'List.item_template_id');
  const divider = requireBool(ctx.readField(component.fields, 2), 'List.divider');
  const density = requireEnum(ctx.readField(component.fields, 3), DENSITIES, 'List.density');
  const virtualize = requireBool(ctx.readField(component.fields, 4), 'List.virtualize');
  const emptyStateRaw = ctx.readField(component.fields, 5) ?? null;
  if (emptyStateRaw != null) assertEmptyStateRef(emptyStateRaw, 'List.empty_state');
  const maxVisibleRaw = ctx.readField(component.fields, 6);
  const maxVisible = maxVisibleRaw == null ? null : requireU32(maxVisibleRaw, 'List.max_visible');
  const collectionIdRaw = ctx.readField(component.fields, 7);
  const collectionId = collectionIdRaw == null
    ? null : requireString(collectionIdRaw, 'List.collection_id');
  if (collectionId != null && itemsPath.length > 0) {
    throw new TypeError('List: collection_id and a non-empty items_path are exclusive');
  }
  const queryRaw = ctx.readField(component.fields, 8) ?? null;
  if (queryRaw != null && collectionId == null) {
    throw new TypeError('List.query requires collection_id');
  }
  const query = parseCollectionQuery(queryRaw);
  const rowHeightRaw = ctx.readField(component.fields, 9);
  const rowHeight = rowHeightRaw == null ? null : requireU32(rowHeightRaw, 'List.row_height_px');
  checkLimits('List', { max_visible: maxVisible, row_height_px: rowHeight });

  const selectedRaw = ctx.readField(component.fields, 10);
  const selectedPath = selectedRaw == null ? null : requireUiPath(selectedRaw, 'List.selected_path');
  const orientationRaw = ctx.readField(component.fields, 11);
  const orientation = orientationRaw == null
    ? 'vertical' : requireEnum(orientationRaw, ORIENTATIONS, 'List.orientation');
  if (orientation !== 'vertical' && virtualize) {
    throw new TypeError(`List: a ${orientation} list cannot be virtualized`);
  }

  const hasTemplate = ctx.templates.has(itemTemplateId);
  if (collectionId != null && !hasTemplate) {
    throw new TypeError(`List: collection rows need template '${itemTemplateId}'`);
  }
  return {
    itemsPath,
    itemTemplateId,
    hasTemplate,
    divider,
    density,
    // A collection holds up to 10 000 elements, so it is always virtual -
    // unless its items run along a line, which shows them all.
    virtual: orientation === 'vertical' && rowHeight != null && (virtualize || collectionId != null),
    rowHeight,
    emptyStateRaw,
    maxVisible,
    collectionId,
    query,
    selectedPath,
    orientation,
    // Handler kinds never change on an update (a new set re-renders), so
    // this is fixed for the element.
    hasAuxHandler: Array.isArray(component.handlers)
      && component.handlers.some((h) => Array.isArray(h) && h[0] === 'item_aux_click'),
  };
}

// List wrapper -> controller ({ update(component) -> bool }).
const LIST_CONTROLLERS = new WeakMap();

function renderList(component, ctx) {
  let cfg = parseList(component, ctx);

  const wrapper = document.createElement('div');
  wrapper.classList.add('tf-list-wrapper');
  const tfList = document.createElement('tf-list');
  wrapper.appendChild(tfList);

  let emptyStateEl = null;
  // Everything bound to the current configuration lives in `scope`; an update
  // that changes the source or the row shape disposes it and binds again,
  // keeping the wrapper and the tf-list element.
  const scope = createCleanupScope();
  // key -> template instance of a rendered row
  const instances = new Map();
  // key -> { body, item, index } of a rendered default row (no template)
  const defaultRows = new Map();
  let frame = 0;
  let dirtyRows = null;
  // Current row keys and the element behind each.
  let keys = [];
  let itemOf = () => undefined;
  let arraySource = null;
  let total = 0;
  // Selection id <-> row key: the same for a collection; an items_path row
  // is selected by its item's `id` or by the text item itself.
  let selectionOf = (key) => key;
  let keyOfSelection = (id) => id;
  // key -> display index, built when the keyboard first asks.
  let indexByKey = null;
  let duplicateIds = null;
  const drag = bindRowDrag(component, ctx, wrapper, {
    list: tfList,
    collectionId: () => cfg.collectionId,
    mark: 'tf-list-item--drop-target',
    rowAt(target) {
      const hit = tfList.rowAt(target);
      if (!hit || keys[hit.index] !== hit.key) return null;
      const item = itemOf(hit.key);
      if (!item || item.disabled === true || typeof item.id !== 'string' || !item.id) return null;
      if (cfg.collectionId != null) {
        const coll = ctx.collections.get(cfg.collectionId);
        if (coll.loading || coll.stalled || item.id !== hit.key) return null;
        // A removal or a changed filter may already be committed while
        // the virtual window is still waiting for its animation frame.
        if ((frame || queryQueued)
          && !coll.matches(hit.key, cfg.query, ref => resolveBindRef(ref, ctx.store))) return null;
      } else if (duplicateIds?.has(item.id)) return null;
      return { row: hit.row, id: item.id };
    },
  });

  const showEmpty = (empty) => {
    if (emptyStateEl && emptyStateEl.hidden !== !empty) emptyStateEl.hidden = !empty;
  };

  const applyLook = () => {
    setAttr(wrapper, 'data-template-id', cfg.itemTemplateId);
    wrapper.classList.toggle('tf-list-wrapper--divider', cfg.divider);
    tfList.toggleAttribute('compact', cfg.density === 'compact');
    if (cfg.virtual) tfList.style.setProperty('--tf-list-row-height', `${cfg.rowHeight}px`);
    else tfList.style.removeProperty('--tf-list-row-height');
  };

  const itemKey = (item, index) => typeof item?.id === 'string' ? item.id : `item-${index}`;
  const selectionId = (item, key) => typeof item === 'string' ? item
    : typeof item?.id === 'string' ? item.id : key;

  // Reads the source into `keys` / `itemOf`.
  const readSource = () => {
    arraySource = null;
    if (cfg.collectionId != null) {
      duplicateIds = null;
      const coll = ctx.collections && ctx.collections.get(cfg.collectionId);
      if (!coll) {
        keys = [];
        itemOf = () => undefined;
        total = 0;
        return;
      }
      // The collection resolves the query's BindRefs through this reader; a
      // condition whose value is null is switched off (§10.7).
      const result = coll.query(cfg.query, (ref) => resolveBindRef(ref, ctx.store));
      keys = Array.isArray(result && result.ids) ? result.ids : [];
      total = keys.length;
      itemOf = (key) => coll.item(key);
      selectionOf = (key) => key;
      keyOfSelection = (id) => id;
      return;
    }
    let items;
    try { items = ctx.store.read(cfg.itemsPath); } catch { items = undefined; }
    if (!Array.isArray(items)) items = [];
    if (drag?.destination) {
      const seen = new Set();
      duplicateIds = new Set();
      for (const item of items) {
        if (typeof item?.id !== 'string') continue;
        if (seen.has(item.id)) duplicateIds.add(item.id);
        seen.add(item.id);
      }
    }
    const source = items;
    if (!cfg.virtual && cfg.maxVisible != null) items = items.slice(0, cfg.maxVisible);
    const byKey = new Map();
    let unique = true;
    keys = items.map((item, i) => {
      let key = itemKey(item, i);
      if (byKey.has(key)) {
        unique = false;
        key = `${key}#${i}`;
      }
      byKey.set(key, item);
      return key;
    });
    total = keys.length;
    itemOf = (key) => byKey.get(key);
    const idByKey = new Map();
    const keyById = new Map();
    for (const key of keys) {
      const item = byKey.get(key);
      const id = selectionId(item, key);
      idByKey.set(key, id);
      if (!keyById.has(id)) keyById.set(id, key);
    }
    // A drop destination also checks duplicates outside the visible slice.
    if (unique && !drag?.destination && usesRowSource()) {
      arraySource = { source, length: source.length, byKey, idByKey };
    }
    selectionOf = (key) => idByKey.get(key) ?? key;
    keyOfSelection = (id) => keyById.get(id) ?? null;
  };

  // The row of the id at `selected_path`; a filtered-out id highlights
  // nothing but stays selected.
  const applySelection = () => {
    if (!cfg.selectedPath) return;
    let id;
    try { id = ctx.store.read(cfg.selectedPath); } catch { id = undefined; }
    tfList.selectedKey = typeof id === 'string' ? keyOfSelection(id) : null;
  };

  const writeSelection = (key) => {
    if (!cfg.selectedPath || key == null) return;
    ctx.runLocal(localSetState(cfg.selectedPath, selectionOf(String(key))), null);
  };

  // Template rows, a virtual window and a selectable list keep rows by key.
  const usesRowSource = () => cfg.hasTemplate || cfg.virtual || cfg.selectedPath != null;

  const syncInstances = (dirty) => {
    const mounted = cfg.hasTemplate ? instances : defaultRows;
    for (const key of dirty ?? mounted.keys()) {
      const row = mounted.get(key);
      if (!row) continue;
      const item = itemOf(key);
      if (item === undefined) continue;
      if (cfg.hasTemplate) {
        if (cfg.collectionId == null || item !== row.item) row.setItem(item);
      } else if (!stateValuesEqual(item, row.item)) {
        row.item = cloneStateValue(item);
        updateListBody(itemToTfListItem(item, row.index), row.body);
      }
    }
  };

  const refresh = (dataOnly = false) => {
    const dirty = dataOnly === true ? dirtyRows : null;
    dirtyRows = null;
    if (frame) {
      cancelAnimationFrame(frame);
      frame = 0;
    }
    const previous = keys;
    readSource();
    if (dataOnly && cfg.collectionId == null && stateValuesEqual(previous, keys)) keys = previous;
    if (keys !== previous) indexByKey = null;
    showEmpty(keys.length === 0);
    if (wrapper.getAttribute('aria-rowcount') !== String(total)) wrapper.setAttribute('aria-rowcount', String(total));
    if (usesRowSource()) {
      syncInstances(dirty);
      applySelection();
      if (dataOnly !== true || keys !== previous) tfList.refresh();
      else if (cfg.hasTemplate && cfg.orientation === 'horizontal') tfList.refresh(dirty ?? instances.keys());
      drag?.verify();
      return;
    }
    tfList.items = keys.map((key, i) => ({ ...itemToTfListItem(itemOf(key), i), id: key }));
    drag?.verify();
  };

  const refreshItems = (indices) => {
    if (!indices || !arraySource) return refresh(true);
    const { source, length, byKey, idByKey } = arraySource;
    // A Set can append an item by writing its first field at length.
    if (source.length !== length || ctx.store.read(cfg.itemsPath) !== source) return refresh(true);
    const dirty = new Set();
    for (const index of indices) {
      if (typeof index !== 'number') return refresh(true);
      if (index >= keys.length) continue;
      const key = keys[index];
      const item = source[index];
      if (key !== itemKey(item, index) || idByKey.get(key) !== selectionId(item, key)) return refresh(true);
      byKey.set(key, item);
      dirty.add(key);
    }
    syncInstances(dirty);
    if (cfg.hasTemplate && cfg.orientation === 'horizontal') tfList.refresh(dirty);
    drag?.verify();
  };

  // Collection deltas come in bursts (the chunks of a reset): the list is
  // refreshed once per animation frame.
  const scheduleRefresh = (_collection, { reset, changes }) => {
    // Rows entering the window before repaint read the latest value on mount.
    // Once a reset is queued, later deltas must not narrow that full refresh.
    if (reset) dirtyRows = null;
    else if (!frame) dirtyRows = new Set();
    if (dirtyRows) {
      const mounted = cfg.hasTemplate ? instances : defaultRows;
      for (const { prev, next } of changes) {
        const key = (next ?? prev).id;
        if (mounted.has(key)) dirtyRows.add(key);
      }
    }
    if (!frame) {
      frame = requestAnimationFrame(() => {
        frame = 0;
        refresh(true);
      });
    }
    drag?.verify();
  };

  // A filter value changed (a keystroke, a category click). One handler may
  // write several bound values, so the writes are coalesced in a microtask,
  // not a frame: waiting for the next frame only delays the DOM, and a
  // refresh still pending for a delta is folded into this one.
  let queryQueued = false;
  let disposed = false;
  const scheduleQueryRefresh = () => {
    if (queryQueued) return;
    queryQueued = true;
    drag?.verify();
    queueMicrotask(() => {
      queryQueued = false;
      if (disposed) return;
      // Another filter is another list: it starts from its first row.
      tfList.scrollToTop();
      refresh();
    });
  };

  const bind = () => {
    drag?.invalidate();
    scope.dispose();
    for (const inst of instances.values()) inst.destroy();
    instances.clear();
    if (emptyStateEl) {
      ctx.engine.destroy(emptyStateEl);
      emptyStateEl.remove();
      emptyStateEl = null;
    }
    if (cfg.emptyStateRaw != null) {
      emptyStateEl = ctx.renderChild(cfg.emptyStateRaw);
      emptyStateEl.classList.add('tf-list__empty-state');
      emptyStateEl.hidden = true;
      wrapper.appendChild(emptyStateEl);
    }
    applyLook();

    tfList.orientation = cfg.orientation;
    tfList.navigable = cfg.selectedPath != null;
    if (usesRowSource()) {
      tfList.rowSource = {
        get count() { return keys.length; },
        draggable: drag?.source && cfg.collectionId != null,
        keyAt: (i) => keys[i],
        indexOf: (key) => {
          if (!indexByKey) indexByKey = new Map(keys.map((k, i) => [k, i]));
          return indexByKey.get(key) ?? -1;
        },
        rowHeight: cfg.virtual ? cfg.rowHeight : null,
        renderRow: (index, key) => {
          if (!cfg.hasTemplate) {
            const item = itemOf(key);
            const body = updateListBody(itemToTfListItem(item, index));
            defaultRows.set(key, { body, item: cloneStateValue(item), index });
            return body;
          }
          const inst = ctx.renderTemplate(cfg.itemTemplateId, itemOf(key));
          instances.set(key, inst);
          return inst.element;
        },
        releaseRow: (_el, key) => {
          drag?.invalidate(key);
          defaultRows.delete(key);
          const inst = instances.get(key);
          if (!inst) return;
          instances.delete(key);
          inst.destroy();
        },
      };
    } else {
      tfList.rowSource = null;
    }

    if (cfg.collectionId != null) {
      const coll = ctx.collections && ctx.collections.get(cfg.collectionId);
      if (!coll) throw new TypeError(`List: unknown collection '${cfg.collectionId}'`);
      scope.add(coll.subscribe(scheduleRefresh));
      scope.add(subscribeQuery(cfg.query, ctx.store, scheduleQueryRefresh));
    } else {
      scope.add(subscribeChildren(ctx.store, cfg.itemsPath, refreshItems));
    }
    if (cfg.selectedPath) scope.add(ctx.store.subscribe(cfg.selectedPath, applySelection));
    refresh();
  };

  // `aux` (Mod+click, middle click) goes to `item_aux_click` when the list
  // handles it, otherwise it is a plain `item_click`.
  const emitItemClick = (id, index, aux = false) => {
    const kind = aux && cfg.hasAuxHandler ? 'item_aux_click' : 'item_click';
    wrapper.dispatchEvent(
      new (globalThis.CustomEvent || globalThis.Event)(kind, {
        bubbles: false,
        detail: { id, index },
      })
    );
  };

  const onItemClick = (e) => {
    const detail = e.detail || {};
    if (detail.key != null) {
      // The handler of item_click may read the clicked id from selected_path.
      writeSelection(detail.key);
      emitItemClick(
        cfg.selectedPath ? selectionOf(String(detail.key)) : detail.key, detail.index, detail.aux === true,
      );
      return;
    }
    const id = detail.item && detail.item.id;
    if (id != null) emitItemClick(id, detail.index, detail.aux === true);
  };
  // A tab bar activates on selection (WAI-ARIA automatic activation): the
  // arrows that move the highlighted tab also switch the pane, so its
  // content always belongs to the highlighted tab. A vertical list only
  // selects; Enter activates.
  const tabBar = () => cfg.orientation === 'horizontal';
  const onItemSelect = (e) => {
    const detail = e.detail || {};
    if (detail.key == null) return;
    writeSelection(detail.key);
    if (tabBar()) emitItemClick(selectionOf(String(detail.key)), detail.index);
  };
  const onItemActivate = (e) => {
    const detail = e.detail || {};
    // The selected tab is already the active one.
    if (tabBar()) return;
    if (detail.key != null) emitItemClick(selectionOf(String(detail.key)), detail.index);
  };
  tfList.addEventListener('item-click', onItemClick);
  tfList.addEventListener('item-select', onItemSelect);
  tfList.addEventListener('item-activate', onItemActivate);

  bind();
  ctx.registerCleanup(() => {
    tfList.removeEventListener('item-click', onItemClick);
    tfList.removeEventListener('item-select', onItemSelect);
    tfList.removeEventListener('item-activate', onItemActivate);
    disposed = true;
    dirtyRows = null;
    if (frame) cancelAnimationFrame(frame);
    frame = 0;
    scope.dispose();
    tfList.rowSource = null;
    for (const inst of instances.values()) inst.destroy();
    instances.clear();
  });

  LIST_CONTROLLERS.set(wrapper, {
    update(next) {
      const nextCfg = parseList(next, ctx);
      const shape = (c) => jsonKey([
        c.itemsPath, c.itemTemplateId, c.hasTemplate, c.collectionId, c.virtual, c.rowHeight,
        c.emptyStateRaw, c.selectedPath, c.orientation,
      ]);
      const sameShape = shape(nextCfg) === shape(cfg);
      const sameQuery = jsonKey(nextCfg.query) === jsonKey(cfg.query);
      cfg = nextCfg;
      if (!sameShape) {
        bind();
        return true;
      }
      applyLook();
      if (!sameQuery) {
        scope.dispose();
        const coll = ctx.collections.get(cfg.collectionId);
        scope.add(coll.subscribe(scheduleRefresh));
        scope.add(subscribeQuery(cfg.query, ctx.store, scheduleQueryRefresh));
        if (cfg.selectedPath) scope.add(ctx.store.subscribe(cfg.selectedPath, applySelection));
      }
      refresh();
      return true;
    },
  });
  return wrapper;
}

function updateList(_prev, next, el) {
  const controller = LIST_CONTROLLERS.get(el);
  return controller ? controller.update(next) : false;
}

// =============================================================================
// Registration
// =============================================================================

export function registerDataListRenderer() {
  if (!lookupComponentRenderer(LIST_TAG)) registerComponentRenderer(LIST_TAG, renderList);
  if (!lookupComponentUpdater(LIST_TAG)) registerComponentUpdater(LIST_TAG, updateList);
}
