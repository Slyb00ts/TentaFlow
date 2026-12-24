// =============================================================================
// File: sdk-runtime/data-tree-empty-renderer.js
// Description: Renderers for Tree (0x0213) - uses the <tf-tree> web component
//              (nodes/expandedIds/selectedId properties, expand/collapse/select
//              events bridged 1:1 to SDK events) - and EmptyCell (0x0214) as a
//              plain inline placeholder span. Keyboard nav and lazy_load live
//              in <tf-tree>. When `expanded_ids` / `selected_id` are bound to a
//              client-owned path (`__ui`), expanding and selecting write there
//              with a local SetState, without a round trip. Tree updates in
//              place on a re-pushed fragment. `row_menu` gives rows a "more"
//              trigger (also right click and Shift+F10) opening one shared
//              <tf-menu>, filtered by the node's `menu` ids; a pick emits
//              `context_menu` with { node_id, node_label, id } and never selects the row.
// Spec ref: tentaflow-sdk-spec/src/protocol/ui/data/tables.rs.
// =============================================================================

import { I18n } from '../i18n.js';
import {
  registerComponentRenderer,
  lookupComponentRenderer,
  registerComponentUpdater,
  lookupComponentUpdater,
  componentDeepEqual,
  createCleanupScope,
  localBindPath,
  localSetState,
} from './component-renderer.js';
import { resolveBindRef, subscribeBindRef } from './bind-resolver.js';
import { isStateMap, subscribeChildren } from './state-store.js';
import { bindRowDrag } from './row-drag.js';
import { renderIcon } from './icon-renderer.js';
import { buildMenuItems } from './action-menu-renderer.js';
import { checkLimits, DisplayError } from './ui-limits.js';

const TREE_VARIANTS = new Set(['default', 'compact', 'with_icons']);
const EMPTY_CELL_VARIANTS = new Set(['dash', 'em_dash', 'n_a', 'none', 'loading']);
const NODE_MAX_DEPTH = 32;
const FLAT_TREE_LEVELS = 16;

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
function requirePath(v, ctx) {
  if (!Array.isArray(v)) throw new TypeError(`${ctx}: expected StatePath`);
  return v;
}
function assertOnlyKnownFields(fields, allowedKeys, name) {
  for (const [k] of fields) {
    if (!allowedKeys.has(k)) {
      throw new TypeError(`${name}: unknown field key ${k} (allowed: ${[...allowedKeys].join(',')})`);
    }
  }
}

function validateNode(node, id, ctx) {
  if (!node || typeof node !== 'object') throw new DisplayError(`${ctx}: node must be object`);
  if (typeof id !== 'string' || id.length === 0) {
    throw new DisplayError(`${ctx}.id must be non-empty string`);
  }
  if (node.label != null && typeof node.label !== 'string') {
    throw new TypeError(`${ctx}.label must be string if present`);
  }
  if (node.children != null && !Array.isArray(node.children)) {
    throw new TypeError(`${ctx}.children must be array if present`);
  }
  if (node.disabled != null && typeof node.disabled !== 'boolean') {
    throw new TypeError(`${ctx}.disabled must be boolean if present`);
  }
  if (node.has_children != null && typeof node.has_children !== 'boolean') {
    throw new TypeError(`${ctx}.has_children must be boolean if present`);
  }
  // State numbers arrive as BigInt from the codec, literals as Number.
  if (node.count != null && !(typeof node.count === 'bigint' ? node.count >= 0n
    : Number.isFinite(node.count) && node.count >= 0)) {
    throw new DisplayError(`${ctx}.count must be a number >= 0 if present`);
  }
  if (node.menu != null && !(Array.isArray(node.menu) && node.menu.every((x) => typeof x === 'string'))) {
    throw new TypeError(`${ctx}.menu must be array<string> if present`);
  }
}

// =============================================================================
// Tree (0x0213) - uses <tf-tree> web component
// =============================================================================

export const TREE_TAG = 0x0213;
const TREE_FIELD_KEYS = new Set([0, 1, 2, 3, 4, 5]);

// Parent chains can be arbitrarily deep even in a shallow CBOR map. Each
// walk marks its own start id. Reaching it again anywhere along the walk
// identifies a cycle without including the path that led into the cycle.
function arrangeTree(records) {
  const parents = new Map();
  for (const [id, entry] of records) {
    parents.set(id, records.has(entry.parent) ? entry.parent : null);
  }
  const seen = new Map();
  for (const id of records.keys()) {
    if (seen.has(id)) continue;
    let p = id;
    while (p !== null && !seen.has(p)) {
      seen.set(p, id);
      p = parents.get(p);
    }
    if (p === null || seen.get(p) !== id) continue;
    let root = p;
    for (let q = parents.get(p); q !== p; q = parents.get(q)) {
      if (q < root) root = q;
    }
    parents.set(root, null);
  }

  const groups = new Map();
  for (const [id, parent] of parents) {
    if (!groups.has(parent)) groups.set(parent, []);
    groups.get(parent).push(records.get(id));
  }
  for (const group of groups.values()) {
    group.sort((a, b) => a.position < b.position ? -1 : a.position > b.position ? 1
      : a.node.id < b.node.id ? -1 : a.node.id > b.node.id ? 1 : 0);
  }

  // Below the last visible level, preorder continues in the same list.
  const roots = [];
  const stack = [];
  function pushGroup(parent, list, level) {
    const group = groups.get(parent);
    if (!group) return;
    for (let i = group.length - 1; i >= 0; i--) {
      stack.push({ node: group[i].node, list, level });
    }
  }
  pushGroup(null, roots, 1);
  while (stack.length) {
    const { node, list, level } = stack.pop();
    list.push(node);
    if (level < FLAT_TREE_LEVELS && groups.has(node.id)) {
      (node.children ??= []).length = 0;
      pushGroup(node.id, node.children, level + 1);
    } else {
      delete node.children;
      if (level === FLAT_TREE_LEVELS) pushGroup(node.id, list, level);
    }
  }
  return roots;
}

function parseTree(component, ctx) {
  assertOnlyKnownFields(component.fields, TREE_FIELD_KEYS, 'Tree');
  const nodesPath = requirePath(ctx.readField(component.fields, 0), 'Tree.nodes_path');
  const expandedIdsBind = ctx.readField(component.fields, 1);
  if (expandedIdsBind == null) throw new TypeError('Tree.expanded_ids is required (BindRef)');
  const selectedIdBind = ctx.readField(component.fields, 2) ?? null;
  const variant = requireEnum(ctx.readField(component.fields, 3), TREE_VARIANTS, 'Tree.variant');
  const lazyLoad = requireBool(ctx.readField(component.fields, 4), 'Tree.lazy_load');
  const rowMenu = ctx.readField(component.fields, 5) ?? null;
  if (rowMenu != null && !Array.isArray(rowMenu)) throw new TypeError('Tree.row_menu must be array<MenuItem>');
  checkLimits('Tree', { row_menu: rowMenu });
  return { nodesPath, expandedIdsBind, selectedIdBind, variant, lazyLoad, rowMenu };
}

// Tree wrapper -> controller ({ update(component) -> bool }).
const TREE_CONTROLLERS = new WeakMap();

function renderTree(component, ctx) {
  let cfg = parseTree(component, ctx);

  // Wrapper is the SDK event boundary: <tf-tree> emits generic
  // expand/collapse/select with `{ id }`, the wrapper re-emits the SDK shapes.
  const wrapper = document.createElement('div');
  wrapper.classList.add('tf-tree-wrapper');

  const tfTree = document.createElement('tf-tree');
  wrapper.appendChild(tfTree);
  const drag = bindRowDrag(component, ctx, wrapper, {
    mark: 'tf-tree__row--drop-target',
    rowAt: target => tfTree.rowAt(target),
  });

  // One menu for every row, created with the first `row_menu` and rebuilt
  // only when `row_menu` itself changes. Opening and closing go through the
  // `open` attribute, tf-menu's own switch.
  const menu = document.createElement('tf-menu');
  menu.setAttribute('placement', 'bottom-start');
  const menuScope = createCleanupScope();
  let menuItems = null;
  let menuSource = null;
  let menuNodeId = null;
  // Carry the displayed label so a menu action need not decode the entire tree.
  const nodeMenus = new Map();
  let icons = new Map();
  let records = null;
  const buildMenu = () => {
    const source = JSON.stringify(cfg.rowMenu);
    if (source === menuSource) return;
    menuSource = source;
    menu.removeAttribute('open');
    menuScope.dispose();
    menu.replaceChildren();
    menuItems = null;
    if (cfg.rowMenu == null) {
      menu.remove();
      return;
    }
    wrapper.appendChild(menu);
    const scoped = Object.create(ctx);
    scoped.registerCleanup = (fn) => menuScope.add(fn);
    menuItems = buildMenuItems(cfg.rowMenu, scoped, menu);
  };

  const readExpanded = () => {
    const raw = resolveBindRef(cfg.expandedIdsBind, ctx.store);
    return Array.isArray(raw) ? raw.filter((s) => typeof s === 'string') : [];
  };
  const getSelected = () => {
    if (cfg.selectedIdBind == null) return null;
    const v = resolveBindRef(cfg.selectedIdBind, ctx.store);
    return typeof v === 'string' ? v : null;
  };

  // Validates the full CBOR node tree and maps it to the <tf-tree> node shape
  // (camelCase keys, icons pre-rendered to DOM nodes).
  function mapNode(node, depth, mapped = { id: node?.id }, previousIcons = icons) {
    const { id } = mapped;
    validateNode(node, id, `Tree.node[${id}]`);
    if (depth > NODE_MAX_DEPTH) {
      throw new TypeError(`Tree: node nesting > ${NODE_MAX_DEPTH} (id=${node.id})`);
    }
    mapped.label = node.label ?? undefined;
    mapped.disabled = node.disabled === true;
    mapped.hasChildren = node.has_children === true;
    mapped.count = node.count == null ? undefined : Number(node.count);
    mapped.menu = false;
    nodeMenus.delete(id);
    if (menuItems) {
      let ids = null;
      if (Array.isArray(node.menu)) {
        for (const action of node.menu) {
          if (!menuItems.ids.includes(action)) {
            throw new DisplayError(`Tree.node[${id}].menu: '${action}' is not a row_menu item`);
          }
        }
        ids = new Set(node.menu);
      }
      if (ids == null || ids.size > 0) {
        mapped.menu = true;
        nodeMenus.set(id, { ids, label: mapped.label });
      }
    }
    if (cfg.variant === 'with_icons' && node.icon != null) {
      // The store can edit a nested field in place. Keep a value snapshot
      // of the scalar IconRef fields, never a reference into that store.
      let icon = previousIcons.get(id);
      if (!icon || !componentDeepEqual(icon.spec, node.icon)) {
        icon = { spec: { ...node.icon }, element: renderIcon(node.icon, `Tree.node[${id}].icon`) };
      }
      if (previousIcons !== icons) previousIcons.delete(id);
      icons.set(id, icon);
      mapped.icon = icon.element;
    } else {
      mapped.icon = undefined;
      icons.delete(id);
    }
    if (Array.isArray(node.children)) {
      mapped.children = node.children.map((c) => mapNode(c, depth + 1, undefined, previousIcons));
    }
    return mapped;
  }

  const applyFlatNodes = (nodes, keys) => {
    const initial = !records;
    let structural = initial;
    if (!records) {
      records = new Map();
      nodeMenus.clear();
      icons.clear();
      keys = Object.keys(nodes);
    }
    if (!keys) keys = new Set([...records.keys(), ...Object.keys(nodes)]);
    const changed = new Set();
    for (const id of keys) {
      if (!Object.hasOwn(nodes, id)) {
        if (records.delete(id)) structural = true;
        nodeMenus.delete(id);
        icons.delete(id);
        continue;
      }
      const raw = nodes[id];
      if (!isStateMap(raw) || raw.children != null || typeof raw.position !== 'string'
        || typeof raw.label !== 'string' || (raw.parent_id != null && typeof raw.parent_id !== 'string')) {
        throw new DisplayError(`Tree.node[${id}]: expected label, position and a string or null parent_id`);
      }
      let record = records.get(id);
      if (!record) {
        record = { node: { id } };
        records.set(id, record);
        structural = true;
      }
      const parent = raw.parent_id ?? null;
      const { node } = record;
      const { disabled, menu, hasChildren, count, label, icon } = node;
      mapNode(raw, 0, node);
      const rowShape = disabled !== node.disabled || menu !== node.menu || hasChildren !== node.hasChildren;
      if (parent !== record.parent || raw.position !== record.position || rowShape) structural = true;
      record.parent = parent;
      record.position = raw.position;
      if (!initial && (rowShape || count !== node.count || label !== node.label || icon !== node.icon)) {
        changed.add(node);
      }
    }
    if (initial) tfTree.nodes = arrangeTree(records);
    else if (structural || changed.size) tfTree.updateRows(changed, structural ? arrangeTree(records) : null);
  };
  const syncMenu = () => {
    if (menu.anchor && !tfTree.contains(menu.anchor)) {
      menu.removeAttribute('open');
      menu.anchor = null;
    }
    if (menuNodeId == null) return;
    const node = nodeMenus.get(menuNodeId);
    if (!node || !menu.anchor) menu.removeAttribute('open');
    else menuItems.only(node.ids);
  };
  const applyNodes = (keys) => {
    let nodes;
    try { nodes = ctx.store.read(cfg.nodesPath); } catch { nodes = undefined; }
    if (isStateMap(nodes)) {
      applyFlatNodes(nodes, keys);
    } else {
      records = null;
      nodeMenus.clear();
      const previousIcons = icons;
      icons = new Map();
      tfTree.nodes = Array.isArray(nodes) ? nodes.map((n) => mapNode(n, 0, undefined, previousIcons)) : [];
    }
    drag?.verify();
    syncMenu();
  };
  const applyState = () => {
    tfTree.expandedIds = readExpanded();
    tfTree.selectedId = getSelected();
    drag?.verify();
    syncMenu();
  };

  const bindScope = createCleanupScope();
  const bind = () => {
    bindScope.dispose();
    if (tfTree.getAttribute('variant') !== cfg.variant) tfTree.setAttribute('variant', cfg.variant);
    tfTree.toggleAttribute('lazy', cfg.lazyLoad);
    buildMenu();
    applyState();
    applyNodes();
    bindScope.add(subscribeChildren(ctx.store, cfg.nodesPath, applyNodes));
    bindScope.add(subscribeBindRef(cfg.expandedIdsBind, ctx.store, applyState));
    if (cfg.selectedIdBind != null) {
      bindScope.add(subscribeBindRef(cfg.selectedIdBind, ctx.store, applyState));
    }
  };
  bind();
  ctx.registerCleanup(() => bindScope.dispose());
  ctx.registerCleanup(() => menuScope.dispose());

  const emit = (kind, detail) => {
    wrapper.dispatchEvent(
      new (globalThis.CustomEvent || globalThis.Event)(kind, { bubbles: false, detail })
    );
  };
  // tf-tree is controlled: expanding changes nothing until the id set comes
  // back. With a client-owned binding the set is written here, locally.
  const writeExpanded = (id, open) => {
    const path = localBindPath(cfg.expandedIdsBind);
    if (!path) return;
    const current = readExpanded();
    const has = current.includes(id);
    if (open === has) return;
    const next = open ? [...current, id] : current.filter((x) => x !== id);
    ctx.runLocal(localSetState(path, next), { node_id: id });
  };
  const onExpand = (e) => {
    writeExpanded(e.detail.id, true);
    emit('expand', { node_id: e.detail.id, lazy_load: cfg.lazyLoad });
  };
  const onCollapse = (e) => {
    writeExpanded(e.detail.id, false);
    emit('collapse', { node_id: e.detail.id });
  };
  const onSelect = (e) => {
    const path = cfg.selectedIdBind == null ? null : localBindPath(cfg.selectedIdBind);
    if (path) ctx.runLocal(localSetState(path, e.detail.id), { node_id: e.detail.id });
    emit('select', { node_id: e.detail.id });
  };
  // The row keeps its trigger shown while the menu is open: tf-menu closes
  // itself once its anchor stops being visible.
  let openRow = null;
  const markOpenRow = (row) => {
    openRow?.classList.remove('tf-tree__row--menu-open');
    openRow = row;
    openRow?.classList.add('tf-tree__row--menu-open');
  };
  const onMenu = (e) => {
    const { id, anchor, keyboard } = e.detail;
    if (!menuItems || !nodeMenus.has(id)) return;
    if (menu.hasAttribute('open') && menuNodeId === id) {
      menu.removeAttribute('open');
      return;
    }
    menuNodeId = id;
    menuItems.only(nodeMenus.get(id).ids);
    menu.anchor = anchor;
    markOpenRow(anchor.closest('.tf-tree__row'));
    menu.setAttribute('open', '');
    // Opened from the keyboard: focus goes into the list, as a menu button's
    // arrow keys do; a pointer leaves it where it was.
    if (keyboard) menu.focusFirst();
  };
  const onMenuClose = () => {
    menuNodeId = null;
    markOpenRow(null);
  };
  // The handler fires on `contextmenu` (the DOM name of context_menu), so the
  // browser's own event from a row must not reach it - only the pick does.
  const onNativeContextMenu = (e) => {
    if (!e.__tfReemit) e.stopPropagation();
  };
  const onPick = (e) => {
    e.stopPropagation();
    const id = menuNodeId;
    const action = e.detail?.action;
    const node = nodeMenus.get(id);
    if (!menu.hasAttribute('open') || !node || !menuItems?.ids.includes(action)
      || (node.ids && !node.ids.has(action))) return;
    menu.removeAttribute('open');
    const ce = new (globalThis.CustomEvent || globalThis.Event)('contextmenu', {
      bubbles: false,
      detail: { node_id: id, node_label: node.label ?? null, id: action },
    });
    ce.__tfReemit = true;
    wrapper.dispatchEvent(ce);
  };
  tfTree.addEventListener('expand', onExpand);
  tfTree.addEventListener('collapse', onCollapse);
  tfTree.addEventListener('select', onSelect);
  tfTree.addEventListener('menu', onMenu);
  tfTree.addEventListener('contextmenu', onNativeContextMenu);
  menu.addEventListener('tf-menu-select', onPick);
  menu.addEventListener('close', onMenuClose);
  ctx.registerCleanup(() => {
    tfTree.removeEventListener('expand', onExpand);
    tfTree.removeEventListener('collapse', onCollapse);
    tfTree.removeEventListener('select', onSelect);
    tfTree.removeEventListener('menu', onMenu);
    tfTree.removeEventListener('contextmenu', onNativeContextMenu);
    menu.removeEventListener('tf-menu-select', onPick);
    menu.removeEventListener('close', onMenuClose);
  });

  TREE_CONTROLLERS.set(wrapper, {
    update(next) {
      cfg = parseTree(next, ctx);
      bind();
      return true;
    },
  });
  return wrapper;
}

function updateTree(_prev, next, el) {
  const controller = TREE_CONTROLLERS.get(el);
  return controller ? controller.update(next) : false;
}

// =============================================================================
// EmptyCell (0x0214) - plain inline <span> placeholder (table cell context,
//                       not a full empty-state panel)
// =============================================================================

export const EMPTY_CELL_TAG = 0x0214;
const EMPTY_CELL_FIELD_KEYS = new Set([0]);

function renderEmptyCell(component, ctx) {
  assertOnlyKnownFields(component.fields, EMPTY_CELL_FIELD_KEYS, 'EmptyCell');

  const variant = requireEnum(ctx.readField(component.fields, 0), EMPTY_CELL_VARIANTS, 'EmptyCell.variant');

  // Simple inline variants stay as <span> (EmptyCell is a table cell placeholder,
  // not a full empty-state panel)
  const el = document.createElement('span');
  el.classList.add('tf-empty-cell');
  el.classList.add(`tf-empty-cell--${variant}`);
  switch (variant) {
    case 'dash':    el.textContent = '–'; break;
    case 'em_dash': el.textContent = '-'; break;
    case 'n_a':
      el.textContent = I18n.t('sdk_runtime.not_available');
      break;
    case 'none':
      el.setAttribute('aria-hidden', 'true');
      el.textContent = '';
      break;
    case 'loading':
      el.setAttribute('role', 'status');
      el.setAttribute('aria-label', I18n.t('common.loading'));
      el.textContent = '…';
      break;
  }
  return el;
}

// =============================================================================
// Registration
// =============================================================================

export function registerDataTreeEmptyRenderers() {
  if (!lookupComponentRenderer(TREE_TAG)) registerComponentRenderer(TREE_TAG, renderTree);
  if (!lookupComponentUpdater(TREE_TAG)) registerComponentUpdater(TREE_TAG, updateTree);
  if (!lookupComponentRenderer(EMPTY_CELL_TAG)) registerComponentRenderer(EMPTY_CELL_TAG, renderEmptyCell);
}
