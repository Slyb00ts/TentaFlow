// =============================================================================
// File: sdk-runtime/slot-manager.js
// Description: Connects addon wire messages (SlotContent/SlotClear/SlotShow/
// SlotHide) to DOM containers that renderers create with data-slot-id attrs.
// Tracks containers by slot_id, renders fragment Components into them via
// ComponentRenderer and reconciles a re-pushed fragment by component id
// (in-place `update` where a renderer has one, focus-preserving reorder),
// manages visibility, default states and conditional visibility subscriptions. A MutationObserver auto-registers/unregisters
// elements with data-slot-id as they enter/leave the DOM.
// =============================================================================

import {
  transparentContainerChildKey,
  readContainerChildren,
  shellEqualsExceptChildKey,
  componentDeepEqual,
  validateFragmentTree,
} from './component-renderer.js';

const SLOT_SEMANTICS = new Set([
  'main_content', 'modal', 'drawer', 'toast', 'side_panel',
  'tab_pane', 'popover', 'custom',
]);

const DEFAULT_STATE_KINDS = new Set(['empty', 'loading', 'static']);
const CACHE_POLICY_KINDS = new Set(['none', 'on_navigate_back', 'ttl_seconds']);
const VISIBILITY_KINDS = new Set(['always', 'hidden', 'conditional']);

// linkedom does not expose Node.ELEMENT_NODE as a static constant
const ELEMENT_NODE = globalThis.Node.ELEMENT_NODE ?? 1;

// =============================================================================
// SlotDecl parsing
// =============================================================================

function parseSlotDecl(raw) {
  if (raw == null) return null;
  if (typeof raw !== 'object') {
    throw new TypeError('SlotDecl must be object');
  }
  const decl = {};

  if (raw.semantics != null) {
    if (!SLOT_SEMANTICS.has(raw.semantics)) {
      throw new TypeError(`SlotDecl.semantics: unknown value '${raw.semantics}'`);
    }
    decl.semantics = raw.semantics;
  }

  if (raw.default_state != null) {
    const ds = raw.default_state;
    if (!ds || typeof ds !== 'object' || !DEFAULT_STATE_KINDS.has(ds.kind)) {
      throw new TypeError(`SlotDecl.default_state.kind must be one of: ${[...DEFAULT_STATE_KINDS].join(', ')}`);
    }
    decl.default_state = ds;
  }

  if (raw.cache_policy != null) {
    const cp = raw.cache_policy;
    if (!cp || typeof cp !== 'object' || !CACHE_POLICY_KINDS.has(cp.kind)) {
      throw new TypeError(`SlotDecl.cache_policy.kind must be one of: ${[...CACHE_POLICY_KINDS].join(', ')}`);
    }
    decl.cache_policy = cp;
  }

  if (raw.visibility != null) {
    const vis = raw.visibility;
    if (!vis || typeof vis !== 'object' || !VISIBILITY_KINDS.has(vis.kind)) {
      throw new TypeError(`SlotDecl.visibility.kind must be one of: ${[...VISIBILITY_KINDS].join(', ')}`);
    }
    decl.visibility = vis;
  }

  return decl;
}

// =============================================================================
// Keyed child placement
// =============================================================================

/// Reconcile key per sibling: `id:<id>` for a non-empty id unique in the
/// list, `pos:<index>` otherwise (a repeated id cannot identify a child).
function siblingKeys(children) {
  const counts = new Map();
  for (const c of children) {
    if (c.id) counts.set(c.id, (counts.get(c.id) || 0) + 1);
  }
  return children.map((c, i) => (c.id && counts.get(c.id) === 1 ? `id:${c.id}` : `pos:${i}`));
}

/// Puts `nodes` in order as the only children of `parent` (stale children
/// are already removed). The node containing focus is the anchor and never
/// moves: nodes before it are chained in front of it right to left, nodes
/// after it are chained behind it left to right. A node already next to the
/// right neighbour is not touched, so an unchanged order costs no DOM write.
function placeChildren(parent, nodes) {
  const active = globalThis.document ? document.activeElement : null;
  let anchor = -1;
  if (active) {
    anchor = nodes.findIndex((n) => n === active || n.contains(active));
  }
  if (anchor < 0) {
    let ref = null;
    for (let i = nodes.length - 1; i >= 0; i--) {
      const node = nodes[i];
      if (node.parentNode !== parent || node.nextSibling !== ref) parent.insertBefore(node, ref);
      ref = node;
    }
    return;
  }
  for (let i = anchor - 1; i >= 0; i--) {
    const node = nodes[i];
    const ref = nodes[i + 1];
    if (node.parentNode !== parent || node.nextSibling !== ref) parent.insertBefore(node, ref);
  }
  for (let i = anchor + 1; i < nodes.length; i++) {
    const node = nodes[i];
    const prev = nodes[i - 1];
    if (node.parentNode !== parent || node.previousSibling !== prev) {
      parent.insertBefore(node, prev.nextSibling);
    }
  }
}

// =============================================================================
// SlotManager
// =============================================================================

export class SlotManager {
  /// @param {object} opts
  /// @param {StateStore} opts.store - reactive state store for conditional visibility
  /// @param {ComponentRenderer} opts.componentRenderer - renders fragment Components to DOM
  constructor({ store, componentRenderer } = {}) {
    if (!store || typeof store.subscribe !== 'function') {
      throw new TypeError('SlotManager: store must be a StateStore');
    }
    if (!componentRenderer || typeof componentRenderer.render !== 'function') {
      throw new TypeError('SlotManager: componentRenderer must have .render()');
    }
    this._store = store;
    this._renderer = componentRenderer;
    // Map<string, { element, decl, currentFragment, cleanups: Array<fn> }>
    this._slots = new Map();
    // Buffer for SlotContent that arrived before its container was registered.
    // Overlay renderers (modal/drawer body+footer) create dynamic data-slot-id
    // containers that the MutationObserver auto-registers asynchronously, so a
    // SlotContent sent right after the panel content can race ahead of the
    // registration. We keep the last content per slot_id and replay it on
    // register. Map<string, { fragment, state_overlay, basis }> (last write wins).
    this._pendingContent = new Map();
    this._observer = null;
    this._observedRoot = null;
    this._destroyed = false;
  }

  // ---------------------------------------------------------------------------
  // Registration
  // ---------------------------------------------------------------------------

  registerSlot(slotId, element, slotDeclRaw) {
    this._assertAlive();
    if (typeof slotId !== 'string' || slotId.length === 0) {
      throw new TypeError('SlotManager.registerSlot: slotId must be non-empty string');
    }
    if (!(element instanceof globalThis.Element)) {
      throw new TypeError('SlotManager.registerSlot: element must be an Element');
    }
    const decl = parseSlotDecl(slotDeclRaw);
    const entry = {
      slotId,
      element,
      decl,
      currentFragment: null,
      cleanups: [],
    };
    this._slots.set(slotId, entry);
    this._applyDefaultState(entry);
    this._applyVisibility(entry);

    // Replay any content buffered before this slot existed (dynamic overlay
    // containers auto-registered after their SlotContent already arrived).
    const pending = this._pendingContent.get(slotId);
    if (pending) {
      this._pendingContent.delete(slotId);
      this._applySlotContent(entry, pending.fragment, pending.state_overlay, pending.basis);
    }
  }

  unregisterSlot(slotId) {
    // A removed overlay container must not leave a stale pending replay behind.
    this._pendingContent.delete(slotId);
    const entry = this._slots.get(slotId);
    if (!entry) return;
    // Tear down rendered content too, otherwise the fragment's live store
    // subscriptions outlive the slot and leak.
    this._clearContainerContent(entry);
    this._runCleanups(entry);
    this._slots.delete(slotId);
  }

  // ---------------------------------------------------------------------------
  // Wire message handlers
  // ---------------------------------------------------------------------------

  /// `basis` is the intent the message is based on; the store uses it to tell
  /// an answer to a pending user edit from a value computed before that edit.
  handleSlotContent({ slot_id, fragment, state_overlay, basis }) {
    this._assertAlive();
    const entry = this._slots.get(slot_id);
    if (!entry) {
      // Container not registered yet - buffer the latest content and replay it
      // when the slot is registered (dynamic overlay containers register
      // asynchronously via MutationObserver). Last write wins.
      this._pendingContent.set(slot_id, { fragment, state_overlay, basis });
      return;
    }

    this._applySlotContent(entry, fragment, state_overlay, basis);
  }

  _applySlotContent(entry, fragment, state_overlay, basis) {
    // Apply state overlay before rendering so bindings (and reconcile, which
    // leaves unchanged reactive nodes alone) see the updated store values.
    if (state_overlay != null && Array.isArray(state_overlay) && state_overlay.length > 0) {
      this._store.applyOverlay(state_overlay, basis);
    }

    if (fragment == null) {
      // Explicit empty fragment - tear the slot down (mirrors clear).
      this._clearContainerContent(entry);
      entry.currentFragment = null;
      return;
    }

    // Validate the new fragment with the SAME rigor as ComponentRenderer.render
    // BEFORE any DOM patching. The reconcile path reuses the wrapper and its
    // helpers (fieldsToMap/readContainerChildren) silently tolerate malformed or
    // duplicate-key FieldMap entries, so without this a bad fragment could be
    // accepted (stale DOM + a wrong currentFragment). On throw we leave DOM and
    // currentFragment untouched; handleSlotContent's caller logs it.
    validateFragmentTree(fragment, 'SlotManager._applySlotContent');

    const existingRoot = entry.element.firstChild;
    const prev = entry.currentFragment;

    // Reconcile in place only when we already have a rendered tree and the
    // slot holds exactly that one root element. Otherwise clear + render
    // (first render, or a slot that default-state put extra nodes into).
    const canReconcile =
      prev != null &&
      existingRoot instanceof globalThis.Element &&
      entry.element.childNodes.length === 1;

    if (canReconcile) {
      this._reconcile(existingRoot, prev, fragment);
      entry.currentFragment = fragment;
      return;
    }

    this._clearContainerContent(entry);
    const el = this._renderer.render(fragment);
    entry.element.appendChild(el);
    entry.currentFragment = fragment;
  }

  /// Patches `domNode` (showing `oldComp`) toward `newComp` and returns the
  /// node that now shows it - `domNode` itself, or its replacement.
  ///
  ///   1. byte-identical component      -> nothing to do; the node and its
  ///                                       live subscriptions stay as they are.
  ///   2. transparent container whose
  ///      shell is unchanged            -> keep the wrapper, reconcile the
  ///                                       children by key.
  ///   3. renderer with an updater       -> `update(prev, next, el)` patches
  ///                                       the element in place (a container
  ///                                       updater reconciles its children
  ///                                       through the same keyed pass).
  ///   4. anything else (tag changed,
  ///      no updater, updater declined)  -> render new, swap, destroy old.
  _reconcile(domNode, oldComp, newComp) {
    if (oldComp.tag !== newComp.tag) return this._replaceNode(domNode, newComp);
    if (componentDeepEqual(oldComp, newComp)) return domNode;

    const childKey = transparentContainerChildKey(newComp.tag);
    if (childKey !== undefined && shellEqualsExceptChildKey(oldComp, newComp, childKey)) {
      const oldChildren = readContainerChildren(oldComp);
      const newChildren = readContainerChildren(newComp);
      if (oldChildren != null && newChildren != null
        && this._reconcileChildren(domNode, oldChildren, newChildren)) {
        return domNode;
      }
      return this._replaceNode(domNode, newComp);
    }

    const updated = this._renderer.update(oldComp, newComp, domNode, {
      reconcileChildren: (parentEl, prevChildren, nextChildren) =>
        this._reconcileChildren(parentEl, prevChildren, nextChildren),
    });
    if (updated) return domNode;
    return this._replaceNode(domNode, newComp);
  }

  /// Keyed reconciliation of a container's children. The DOM element children
  /// of `parentEl` show `oldChildren` one to one. A child is matched by its
  /// `Component.id` when that id is non-empty and unique among its siblings,
  /// otherwise by position. Matched children are reconciled, new ones
  /// rendered, unmatched old ones destroyed. The node holding focus is never
  /// moved - its siblings are placed around it, so the focused element keeps
  /// its identity, caret and selection. Returns false when the DOM does not
  /// line up with `oldChildren` (the caller then replaces the container).
  _reconcileChildren(parentEl, oldChildren, newChildren) {
    const domChildren = Array.from(parentEl.children);
    if (domChildren.length !== oldChildren.length) return false;

    const oldByKey = new Map();
    const oldKeys = siblingKeys(oldChildren);
    oldChildren.forEach((comp, i) => {
      oldByKey.set(oldKeys[i], { comp, dom: domChildren[i] });
    });

    const nextNodes = [];
    const newKeys = siblingKeys(newChildren);
    newChildren.forEach((comp, i) => {
      const match = oldByKey.get(newKeys[i]);
      if (match) {
        oldByKey.delete(newKeys[i]);
        nextNodes.push(this._reconcile(match.dom, match.comp, comp));
      } else {
        nextNodes.push(this._renderer.render(comp));
      }
    });

    for (const { dom } of oldByKey.values()) {
      this._renderer.destroy(dom);
      dom.remove();
    }

    placeChildren(parentEl, nextNodes);
    return true;
  }

  /// Render `newComp` fresh and swap it in for `domNode`, freeing the old
  /// subtree's store subscriptions / DOM listeners. Used whenever in-place
  /// patching is unsafe (tag change, no updater, updater declined).
  _replaceNode(domNode, newComp) {
    const fresh = this._renderer.render(newComp);
    domNode.replaceWith(fresh);
    if (domNode instanceof globalThis.Element) {
      this._renderer.destroy(domNode);
    }
    return fresh;
  }

  handleSlotClear({ slot_id }) {
    this._assertAlive();
    const entry = this._slots.get(slot_id);
    if (!entry) {
      console.warn(`[slot-manager] handleSlotClear: unknown slot '${slot_id}'`);
      return;
    }
    this._clearContainerContent(entry);
    entry.currentFragment = null;
    this._applyDefaultState(entry);
  }

  handleSlotShow({ slot_id }) {
    this._assertAlive();
    const entry = this._slots.get(slot_id);
    if (!entry) {
      console.warn(`[slot-manager] handleSlotShow: unknown slot '${slot_id}'`);
      return;
    }
    entry.element.removeAttribute('hidden');
  }

  handleSlotHide({ slot_id }) {
    this._assertAlive();
    const entry = this._slots.get(slot_id);
    if (!entry) {
      console.warn(`[slot-manager] handleSlotHide: unknown slot '${slot_id}'`);
      return;
    }
    entry.element.setAttribute('hidden', '');
  }

  // ---------------------------------------------------------------------------
  // Query
  // ---------------------------------------------------------------------------

  getSlotElement(slotId) {
    const entry = this._slots.get(slotId);
    return entry ? entry.element : null;
  }

  hasSlot(slotId) {
    return this._slots.has(slotId);
  }

  // ---------------------------------------------------------------------------
  // MutationObserver for auto-registration
  // ---------------------------------------------------------------------------

  observe(root) {
    this._assertAlive();
    if (this._observer) return;
    if (!(root instanceof globalThis.Node)) {
      throw new TypeError('SlotManager.observe: root must be a Node');
    }

    // Register any existing data-slot-id elements already in the tree
    const existing = root.querySelectorAll('[data-slot-id]');
    for (const el of existing) {
      const id = el.getAttribute('data-slot-id');
      if (id && !this._slots.has(id)) {
        this.registerSlot(id, el);
      }
    }

    this._observedRoot = root;
    this._observer = new MutationObserver((mutations) => {
      // Process ALL removals across the whole batch BEFORE ANY additions.
      // A reconcile _replaceNode (element.replaceWith(newEl)) on a component that
      // carries a dynamic data-slot-id (e.g. modal body/footer) yields a single
      // mutation record with removedNodes=[old] AND addedNodes=[new] for the same
      // slot_id. If we registered the new node first, the guard `!_slots.has(id)`
      // would skip it because the stale entry still exists, and the subsequent
      // removal would then unregister the slot entirely - leaving the visible new
      // div unregistered. Unregistering first frees the id so the new div
      // registers cleanly and replays its buffered/current content.
      // A node a keyed reorder moved (insertBefore) is reported as removed and
      // added in the same batch; it never left the tree, so its slots - and
      // the content in them - stay registered.
      for (const mutation of mutations) {
        for (const node of mutation.removedNodes) {
          if (node.nodeType !== ELEMENT_NODE) continue;
          this._autoUnregisterTree(node);
        }
      }
      for (const mutation of mutations) {
        for (const node of mutation.addedNodes) {
          if (node.nodeType !== ELEMENT_NODE) continue;
          this._autoRegisterTree(node);
        }
      }
    });

    this._observer.observe(root, { childList: true, subtree: true });
  }

  // ---------------------------------------------------------------------------
  // Lifecycle
  // ---------------------------------------------------------------------------

  destroy() {
    if (this._destroyed) return;
    this._destroyed = true;
    if (this._observer) {
      this._observer.disconnect();
      this._observer = null;
    }
    this._observedRoot = null;
    for (const entry of this._slots.values()) {
      // Free both the slot-level subscriptions and the rendered fragment's
      // store subscriptions - otherwise a panel rebuild leaks the old tree.
      this._clearContainerContent(entry);
      this._runCleanups(entry);
    }
    this._slots.clear();
    this._pendingContent.clear();
  }

  // ---------------------------------------------------------------------------
  // Internals
  // ---------------------------------------------------------------------------

  _assertAlive() {
    if (this._destroyed) {
      throw new Error('SlotManager: instance was destroyed');
    }
  }

  _clearContainerContent(entry) {
    // Destroy rendered children via componentRenderer to free store subscriptions
    while (entry.element.firstChild) {
      const child = entry.element.firstChild;
      if (child instanceof globalThis.Element) {
        this._renderer.destroy(child);
      }
      entry.element.removeChild(child);
    }
  }

  _applyDefaultState(entry) {
    if (!entry.decl || !entry.decl.default_state) return;
    const ds = entry.decl.default_state;

    if (ds.kind === 'loading') {
      const spinner = document.createElement('div');
      spinner.classList.add('tf-slot-loading');
      spinner.setAttribute('role', 'status');
      spinner.setAttribute('aria-label', 'Loading');
      entry.element.appendChild(spinner);
    } else if (ds.kind === 'static' && ds.fragment != null) {
      const el = this._renderer.render(ds.fragment);
      entry.element.appendChild(el);
    }
    // 'empty' - leave container empty (no action needed)
  }

  _applyVisibility(entry) {
    if (!entry.decl || !entry.decl.visibility) return;
    const vis = entry.decl.visibility;

    if (vis.kind === 'hidden') {
      entry.element.setAttribute('hidden', '');
    } else if (vis.kind === 'conditional') {
      if (!Array.isArray(vis.path) || vis.path.length === 0) {
        throw new TypeError('SlotDecl.visibility.conditional requires non-empty path');
      }
      // Initial check
      const applyVis = () => {
        const v = this._store.read(vis.path);
        if (v) {
          entry.element.removeAttribute('hidden');
        } else {
          entry.element.setAttribute('hidden', '');
        }
      };
      applyVis();
      const unsub = this._store.subscribe(vis.path, applyVis);
      entry.cleanups.push(unsub);
    }
    // 'always' - no action needed (default visible)
  }

  _runCleanups(entry) {
    for (const fn of entry.cleanups) {
      try {
        fn();
      } catch (e) {
        console.error('[slot-manager] cleanup threw:', e);
      }
    }
    entry.cleanups.length = 0;
  }

  _autoRegisterTree(node) {
    const id = node.getAttribute && node.getAttribute('data-slot-id');
    if (id && !this._slots.has(id)) {
      this.registerSlot(id, node);
    }
    if (node.querySelectorAll) {
      const descendants = node.querySelectorAll('[data-slot-id]');
      for (const el of descendants) {
        const elId = el.getAttribute('data-slot-id');
        if (elId && !this._slots.has(elId)) {
          this.registerSlot(elId, el);
        }
      }
    }
  }

  _autoUnregisterTree(node) {
    // Still in the observed tree after the batch: moved, not removed.
    if (node.isConnected && this._observedRoot && this._observedRoot.contains(node)) return;
    const id = node.getAttribute && node.getAttribute('data-slot-id');
    if (id && this._slots.has(id)) {
      this.unregisterSlot(id);
    }
    if (node.querySelectorAll) {
      const descendants = node.querySelectorAll('[data-slot-id]');
      for (const el of descendants) {
        const elId = el.getAttribute('data-slot-id');
        if (elId && this._slots.has(elId)) {
          this.unregisterSlot(elId);
        }
      }
    }
  }
}
