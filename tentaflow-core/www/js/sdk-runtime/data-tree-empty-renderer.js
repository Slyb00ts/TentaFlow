// =============================================================================
// File: sdk-runtime/data-tree-empty-renderer.js
// Description: Renderers for Tree (0x0213) - uses the <tf-tree> web component
//              (nodes/expandedIds/selectedId properties, expand/collapse/select
//              events bridged 1:1 to SDK events) - and EmptyCell (0x0214) as a
//              plain inline placeholder span. Keyboard nav and lazy_load live
//              in <tf-tree>. When `expanded_ids` / `selected_id` are bound to a
//              client-owned path (`__ui`), expanding and selecting write there
//              with a local SetState, without a round trip. Tree updates in
//              place on a re-pushed fragment.
// Spec ref: tentaflow-sdk-spec/src/protocol/ui/data/tables.rs.
// =============================================================================

import {
  registerComponentRenderer,
  lookupComponentRenderer,
  registerComponentUpdater,
  lookupComponentUpdater,
  createCleanupScope,
  localBindPath,
  localSetState,
} from './component-renderer.js';
import { resolveBindRef, subscribeBindRef } from './bind-resolver.js';
import { renderIcon } from './icon-renderer.js';

const TREE_VARIANTS = new Set(['default', 'compact', 'with_icons']);
const EMPTY_CELL_VARIANTS = new Set(['dash', 'em_dash', 'n_a', 'none', 'loading']);
const NODE_MAX_DEPTH = 32;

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

function validateNode(node, ctx) {
  if (!node || typeof node !== 'object') throw new TypeError(`${ctx}: node must be object`);
  if (typeof node.id !== 'string' || node.id.length === 0) {
    throw new TypeError(`${ctx}.id must be non-empty string`);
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
}

// =============================================================================
// Tree (0x0213) - uses <tf-tree> web component
// =============================================================================

export const TREE_TAG = 0x0213;
const TREE_FIELD_KEYS = new Set([0, 1, 2, 3, 4]);

function parseTree(component, ctx) {
  assertOnlyKnownFields(component.fields, TREE_FIELD_KEYS, 'Tree');
  const nodesPath = requirePath(ctx.readField(component.fields, 0), 'Tree.nodes_path');
  const expandedIdsBind = ctx.readField(component.fields, 1);
  if (expandedIdsBind == null) throw new TypeError('Tree.expanded_ids is required (BindRef)');
  const selectedIdBind = ctx.readField(component.fields, 2) ?? null;
  const variant = requireEnum(ctx.readField(component.fields, 3), TREE_VARIANTS, 'Tree.variant');
  const lazyLoad = requireBool(ctx.readField(component.fields, 4), 'Tree.lazy_load');
  return { nodesPath, expandedIdsBind, selectedIdBind, variant, lazyLoad };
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
  function mapNode(node, depth) {
    validateNode(node, `Tree.node[${node.id}]`);
    if (depth > NODE_MAX_DEPTH) {
      throw new TypeError(`Tree: node nesting > ${NODE_MAX_DEPTH} (id=${node.id})`);
    }
    const mapped = {
      id: node.id,
      label: node.label != null ? node.label : undefined,
      disabled: node.disabled === true,
      hasChildren: node.has_children === true,
    };
    if (cfg.variant === 'with_icons' && node.icon != null) {
      mapped.icon = renderIcon(node.icon, `Tree.node[${node.id}].icon`);
    }
    if (Array.isArray(node.children)) {
      mapped.children = node.children.map((c) => mapNode(c, depth + 1));
    }
    return mapped;
  }

  // Nodes are mapped again only when the node data changes; expanding or
  // selecting only hands tf-tree the new id set.
  const applyNodes = () => {
    let nodes;
    try { nodes = ctx.store.read(cfg.nodesPath); } catch { nodes = undefined; }
    tfTree.nodes = Array.isArray(nodes) ? nodes.map((n) => mapNode(n, 0)) : [];
    applyState();
  };
  const applyState = () => {
    tfTree.expandedIds = new Set(readExpanded());
    tfTree.selectedId = getSelected();
  };

  const bindScope = createCleanupScope();
  const bind = () => {
    bindScope.dispose();
    tfTree.setAttribute('variant', cfg.variant);
    tfTree.toggleAttribute('lazy', cfg.lazyLoad);
    applyNodes();
    bindScope.add(ctx.store.subscribe(cfg.nodesPath, applyNodes));
    bindScope.add(subscribeBindRef(cfg.expandedIdsBind, ctx.store, applyState));
    if (cfg.selectedIdBind != null) {
      bindScope.add(subscribeBindRef(cfg.selectedIdBind, ctx.store, applyState));
    }
  };
  bind();
  ctx.registerCleanup(() => bindScope.dispose());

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
  tfTree.addEventListener('expand', onExpand);
  tfTree.addEventListener('collapse', onCollapse);
  tfTree.addEventListener('select', onSelect);
  ctx.registerCleanup(() => {
    tfTree.removeEventListener('expand', onExpand);
    tfTree.removeEventListener('collapse', onCollapse);
    tfTree.removeEventListener('select', onSelect);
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
      el.textContent = 'N/A';
      el.setAttribute('aria-label', 'Not available');
      break;
    case 'none':
      el.setAttribute('aria-hidden', 'true');
      el.textContent = '';
      break;
    case 'loading':
      el.setAttribute('role', 'status');
      el.setAttribute('aria-label', 'Loading');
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
