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
  containerOf,
  readContainerChildren,
  readContainerEntries,
  placeEntries,
  shellEqualsExceptChildKey,
  componentDeepEqual,
  validateFragmentTree,
} from './component-renderer.js';
import {
  commitScope, defer, inCommit, journal, onRollback, runCommit,
} from './apply-transaction.js';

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

export function parseSlotDecl(raw) {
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

// The detached root of a tree built inside a commit and attached only when
// the commit holds -> the element it joins then: a template instance a
// component adopted (its pane), a planned node rendered fresh (its planned
// parent: the container or the slot). Membership follows these links, never
// what an element physically contains while its commit is pending.
const joins = new WeakMap();

/// The logical parent of `el`: its DOM parent, or the element its detached
/// tree joins once the commit holds.
function logicalParent(el) {
  return el.parentNode ?? joins.get(el) ?? null;
}

function newScope() {
  return { roots: new Map() };
}

/// Children of a planned node `{ comp, el, kids }`: the ones a plan of this
/// commit set, otherwise read from the DOM, which shows `comp`'s children
/// one to one (null when it does not line up or `comp` is no container).
function kidsOf(vn) {
  if (vn.kids) return vn.kids;
  const container = containerOf(vn.comp.tag);
  const children = container ? readContainerChildren(vn.comp) : null;
  if (!children) return null;
  const parent = container.parentOf(vn.el);
  const doms = parent ? Array.from(parent.children) : [];
  if (doms.length !== children.length) return null;
  return children.map((comp, i) => ({ comp, el: doms[i], kids: null }));
}

function withoutField(comp, key) {
  return key === undefined ? comp : { ...comp, fields: comp.fields.filter(([k]) => k !== key) };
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
    // register. Map<string, fragment> (last write wins); its state overlay is
    // written when the content arrives, in message order.
    this._pendingContent = new Map();
    // Adopted trees not attached yet (see adoptTree).
    this._adopted = new Set();
    // Trees a component dropped (releaseTree): their subscriptions may still
    // run until the commit holds, but nothing in them is placed.
    this._released = new WeakSet();
    // Roots of trees whose slots this manager already unregistered: no slot
    // is registered inside them again (adoptTree registers only into placed
    // trees), so a release below one has nothing left to look for.
    this._followedOut = new WeakSet();
    // While a member's content is staged: the trees components release
    // and adopt meanwhile (a Tabs swapping its template instances),
    // followed with the removed and fresh nodes at the end of that member,
    // released before adopted: a new instance may declare the id of a slot
    // an old one held. `{ released: [], adopted: [] }` or null.
    this._staging = null;
    // slot id -> elements that declare it while another element holds it
    // (two template instances of one Tabs). When the holder goes, one of
    // them still in the logical tree takes the slot. Checked when read, so
    // a stale element (destroyed, rolled back) is simply skipped. A tree that
    // leaves takes its waiting elements out with it.
    this._shadowed = new Map();
    // Journal key of `_shadowed`: saved only by a commit that changes it.
    this._shadowedKey = {};
    // The panel's layout (registerWithin): outside every slot, it is part of
    // the logical tree as it stands, built or being built.
    this._layout = new Set();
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
    this._journalRegistry();
    this._slots.set(slotId, entry);
    onRollback(() => this._runCleanups(entry));
    this._applyDefaultState(entry);
    this._applyVisibility(entry);

    // Replay any content buffered before this slot existed (dynamic overlay
    // containers auto-registered after their SlotContent already arrived).
    if (this._pendingContent.has(slotId)) {
      const fragment = this._pendingContent.get(slotId);
      this._pendingContent.delete(slotId);
      this._commit(() => this._stageSlotContent(entry, fragment));
    }
  }

  unregisterSlot(slotId) {
    this._journalRegistry();
    // A removed overlay container must not leave a stale pending replay behind.
    this._pendingContent.delete(slotId);
    const entry = this._slots.get(slotId);
    if (!entry) return;
    this._slots.delete(slotId);
    this._promoteShadowed(slotId);
    if (inCommit()) {
      // Its container leaves with the subtree a commit replaces; the content
      // goes with that subtree's destroy.
      defer(() => this._runCleanups(entry));
      return;
    }
    // Tear down rendered content too, otherwise the fragment's live store
    // subscriptions outlive the slot and leak.
    this._clearContainerContent(entry);
    this._runCleanups(entry);
  }

  // ---------------------------------------------------------------------------
  // Wire message handlers
  // ---------------------------------------------------------------------------

  /// `basis` is the intent the message is based on; the store uses it to tell
  /// an answer to a pending user edit from a value computed before that edit.
  handleSlotContent({ slot_id, fragment, state_overlay, basis }) {
    this._assertAlive();
    const existing = this._slots.get(slot_id);
    if (existing && !inCommit() && this._observedRoot && !existing.element.isConnected) {
      // A component replaced the slot's element by itself (a renderer
      // without an updater rebuilt its subtree) and the observer has not run
      // yet. Writing into the detached element would lose the content once
      // the observer drops it, so move the slot to the element now carrying
      // this id, or buffer until one appears.
      this.unregisterSlot(slot_id);
      const current = this._findConnectedSlot(slot_id);
      if (current) this.registerSlot(slot_id, current);
    }
    // The overlay is written first, once, in the same commit: what it
    // changes may make or drop the slot itself (a tab its value activates
    // instantiates the template drawing it), so the slot is looked up after.
    this._commit(() => {
      this._applyOverlay(state_overlay, basis);
      // The registry follows every tree this manager builds or removes as it
      // happens, so the entry is the container the messages so far left.
      const entry = this._slots.get(slot_id);
      if (entry) {
        this._stageSlotContent(entry, fragment);
        return;
      }
      // Container not registered yet - buffer the latest content and replay
      // it when the slot is registered (a container another component
      // creates later registers through the MutationObserver). Last write
      // wins.
      this._journalRegistry();
      this._pendingContent.set(slot_id, fragment);
    });
  }

  _applyOverlay(state_overlay, basis) {
    if (state_overlay != null && Array.isArray(state_overlay) && state_overlay.length > 0) {
      this._store.applyOverlay(state_overlay, basis);
    }
  }

  /// Runs `fn` as a commit of its own when none is running: a single message
  /// is planned, checked and applied exactly like a member of a Batch, so
  /// there is one way to change a slot. A failure leaves the slot as it was.
  _commit(fn) {
    if (inCommit()) {
      fn();
      return;
    }
    const tx = runCommit(fn);
    if (tx.error) {
      tx.rollback();
      throw tx.error;
    }
    const failure = tx.flush();
    if (failure) throw failure;
  }

  /// A fragment is reconciled against what the slot shows, but nothing live
  /// changes before the commit holds: unchanged subtrees keep their nodes
  /// (focus, scroll, an editor's documents), new or changed ones are rendered detached, and the DOM
  /// moves are one effect at the member's place. Several members on one slot
  /// build on each other's result (`_stagedRoot`); the registry follows every
  /// built or removed container at once, so a later member finds the slot
  /// the earlier ones created. A rollback destroys what was built.
  _stageSlotContent(entry, fragment) {
    if (fragment != null) validateFragmentTree(fragment, 'SlotManager.handleSlotContent');
    // Reserved first: what the new nodes start runs after they are placed.
    const op = this._reserveOp();
    const root = this._stagedRoot(entry);
    const plan = { ops: [], removed: [], fresh: [] };
    let next = null;
    const outer = this._staging;
    const staging = { released: [], adopted: [] };
    this._staging = staging;
    try {
      if (fragment != null) {
        next = root ? this._planNode(root, fragment, plan) : this._fresh(fragment, plan);
        if (root && next.el !== root.el) plan.removed.push(root);
      } else if (root) {
        plan.removed.push(root);
      }
    } finally {
      this._staging = outer;
    }
    if (next && next.el.parentNode == null) joins.set(next.el, entry.element);
    this._roots().set(entry, next);
    // Removed nodes and released trees in one pass: the slots are asked
    // once, however many trees go. Later members see the result.
    this._followTree([...plan.removed, ...staging.released], [...plan.fresh, ...staging.adopted]);
    const replaced = !root || !next || next.el !== root.el;
    op.run = () => {
      for (const step of plan.ops) step();
      if (replaced) {
        this._clearContainerContent(entry);
        if (next) entry.element.appendChild(this._renderer.shown(next.el));
      }
      entry.currentFragment = fragment;
    };
  }

  /// The slot's content as this commit has left it so far: `{ comp, el,
  /// kids }`, or null for none. A static default the slot shows is content
  /// too: the slots inside it are replaced with it.
  _stagedRoot(entry) {
    const roots = this._roots();
    if (roots.has(entry)) return roots.get(entry);
    const comp = entry.currentFragment ?? this._staticDefault(entry);
    const first = entry.element.firstChild;
    if (comp == null || !(first instanceof globalThis.Element)
      || entry.element.childNodes.length !== 1) {
      return null;
    }
    return { comp, el: first, kids: null };
  }

  _roots() {
    return commitScope(this, newScope)?.roots ?? new Map();
  }

  _staticDefault(entry) {
    const ds = entry.decl?.default_state;
    return ds && ds.kind === 'static' && ds.fragment != null ? ds.fragment : null;
  }

  /// A queued effect whose work is set once the member has been planned.
  _reserveOp() {
    const op = { run: null };
    defer(() => {
      if (!this._destroyed && op.run) op.run();
    });
    return op;
  }

  /// Renders `comp` detached for a commit.
  _fresh(comp, plan) {
    const el = this._renderer.render(comp);
    onRollback(() => this._renderer.destroy(el));
    plan.fresh.push(el);
    return { comp, el, kids: null };
  }

  /// Returns the node that will show `comp` in place of `vn`. An unchanged
  /// node keeps its element. A node of the same tag whose updater takes it
  /// to `comp` keeps its element too and is updated at commit; for a
  /// container (`containerUpdater`) whose children line up, the children are
  /// planned the same way, matched by key. Anything else is rendered
  /// detached. The registered updaters decide alone, so whatever a renderer
  /// updates in place, a Batch keeps. The DOM work goes to `plan.ops`.
  _planNode(vn, comp, plan) {
    // A component that degraded shows a placeholder, not `vn.comp`: the same
    // content sent again renders it anew instead of keeping the placeholder.
    if (componentDeepEqual(vn.comp, comp) && !this._degradedIn(vn)) return vn;
    if (vn.comp.tag !== comp.tag) return this._fresh(comp, plan);
    const { el, comp: prev } = vn;
    const container = containerOf(comp.tag);
    if (!container) {
      if (!this._accepts(vn, comp, undefined)) return this._fresh(comp, plan);
      this._renderer.plan(prev, comp, el);
      // A value only the committed state holds and the renderer cannot show
      // degrades the element in place (ComponentRenderer.update): the plan
      // holds, so only a declined update breaks it.
      plan.ops.push(() => {
        if (this._renewedAfterDegrade(el, comp)) return;
        if (!this._renderer.update(prev, comp, el)) {
          throw new Error(`SlotManager: '${comp.id}' declined the update it was planned for`);
        }
      });
      return { comp, el, kids: null };
    }
    const oldKids = kidsOf(vn);
    const newChildren = oldKids ? readContainerChildren(comp) : null;
    if (!newChildren) return this._fresh(comp, plan);
    const sameShell = shellEqualsExceptChildKey(prev, comp, container.childKey);
    if (!sameShell && !this._accepts(vn, comp, container.childKey)) return this._fresh(comp, plan);
    const oldByKey = new Map();
    siblingKeys(oldKids.map((k) => k.comp)).forEach((key, i) => oldByKey.set(key, oldKids[i]));
    const kids = siblingKeys(newChildren).map((key, i) => {
      const match = oldByKey.get(key);
      if (!match) return this._fresh(newChildren[i], plan);
      oldByKey.delete(key);
      const kid = this._planNode(match, newChildren[i], plan);
      if (kid.el !== match.el) plan.removed.push(match);
      return kid;
    });
    for (const gone of oldByKey.values()) plan.removed.push(gone);
    for (const kid of kids) {
      if (kid.el.parentNode == null) joins.set(kid.el, el);
    }
    const entries = readContainerEntries(comp);
    plan.ops.push(() => {
      const parent = container.parentOf(el);
      // A planned child that degraded since is shown by its placeholder.
      const place = () => {
        const keep = new Set(kids.map((k) => k.el));
        for (const old of oldKids) {
          if (keep.has(old.el)) continue;
          // `destroy` frees what shows for it now too (a placeholder, or
          // what a step of this flush rendered anew), and that is removed.
          this._renderer.destroy(old.el);
          this._renderer.shown(old.el).remove();
        }
        placeChildren(parent, kids.map((k) => this._renderer.shown(k.el)));
        return true;
      };
      if (sameShell) {
        place();
        placeEntries(container, parent, entries);
      } else if (!this._renderer.update(prev, comp, el, { reconcileChildren: place })) {
        throw new Error(`SlotManager: container '${comp.id}' declined the update it was planned for`);
      }
    });
    return { comp, el, kids };
  }

  /// A step planned for `el` that finds it degraded by an earlier step of
  /// the same flush renders its placeholder anew from `comp`, as a member
  /// planned after that step would (against the placeholder). Returns true
  /// when it did.
  _renewedAfterDegrade(el, comp) {
    if (this._renderer.shown(el) === el) return false;
    this._autoRegisterTree(this._renderer.renew(el, comp));
    return true;
  }

  /// Whether a component in the logical tree of the planned node `vn` shows
  /// a placeholder: its planned kids where it has them (placed only when
  /// the commit holds), its own parts, and below them the element's tree.
  _degradedIn(vn) {
    const shown = this._renderer.shown(vn.el);
    if (!vn.kids) return this.degradedTree(shown);
    const area = containerOf(vn.comp.tag)?.parentOf(vn.el) ?? null;
    return vn.kids.some((kid) => this._degradedIn(kid))
      || this.degradedTree(shown, area ? new Set(area.children) : null);
  }

  /// Whether a component of the tree at `root` shows a placeholder: the tree
  /// as it stands logically, with the trees adopted into it that are not
  /// attached yet (a template instance made in this commit), and without
  /// the content of a slot in it or the elements in `skip`.
  degradedTree(root, skip = null) {
    let adoptedBy = null;
    const adoptedInto = (el) => {
      if (adoptedBy === null) {
        adoptedBy = new Map();
        for (const tree of this._adopted) {
          if (tree.parentNode != null || this._released.has(tree)) continue;
          const into = joins.get(tree);
          if (!adoptedBy.has(into)) adoptedBy.set(into, []);
          adoptedBy.get(into).push(tree);
        }
      }
      return adoptedBy.get(el) ?? [];
    };
    const stack = [root];
    while (stack.length > 0) {
      const el = this._renderer.shown(stack.pop());
      if (el.hasAttribute('data-tf-degraded')) return true;
      for (const child of el.children) {
        if (!skip?.has(child) && !child.hasAttribute('data-slot-id')) stack.push(child);
      }
      for (const tree of adoptedInto(el)) stack.push(tree);
    }
    return false;
  }

  /// Whether the updater of `comp`'s tag takes `vn` to `comp` in place (for
  /// a container, its shell: `childKey` left out). The update runs once on a
  /// detached copy rendered from `vn.comp`, so the plan keeps an element
  /// exactly where the update at commit will. A value the renderer refuses
  /// counts as declined; the fresh render that follows then fails the commit.
  _accepts(vn, comp, childKey) {
    if (!this._renderer.updatable(vn.comp, comp, vn.el)) return false;
    const prev = withoutField(vn.comp, childKey);
    let shadow;
    try {
      shadow = this._renderer.render(prev);
    } catch {
      return false;
    }
    try {
      return this._renderer.update(prev, withoutField(comp, childKey), shadow, {
        reconcileChildren: () => true,
      });
    } catch {
      return false;
    } finally {
      this._renderer.destroy(shadow);
    }
  }

  /// Keeps the registry on the trees this manager changed, at once (the
  /// MutationObserver reports them only later): slots inside `removed` go,
  /// containers inside `fresh` are registered, in that order. A removed node
  /// is an element or a planned node `{ el, kids }`: inside a commit a kept
  /// container's planned children are placed only when the commit holds, so
  /// what it holds is its logical tree, not what its element contains yet.
  _followTree(removed, fresh) {
    // One pass for every removed tree: the slots are walked once whatever
    // the number of siblings removed together.
    const vns = removed.map((node) => (node instanceof globalThis.Element ? { el: node, kids: null } : node));
    if (vns.length > 0) {
      // Waiting elements of the leaving trees go first: the slots unregistered
      // next promote a waiting element, and one of those trees is no place for
      // the slot's content.
      this._dropShadowed(this._member(vns));
      for (const entry of this._slotsIn(vns)) this.unregisterSlot(entry.slotId);
      for (const vn of vns) {
        if (this._followedOut.has(vn.el)) continue;
        this._followedOut.add(vn.el);
        onRollback(() => this._followedOut.delete(vn.el));
      }
    }
    for (const node of fresh) this._autoRegisterTree(node);
  }

  /// A tree a component built by itself (a Tabs template) to attach under
  /// `into`: its slots are registered now, also inside a commit, where a
  /// rollback drops them, when `into` is placed. A component the commit has
  /// already removed (its subscription still runs until the commit holds)
  /// registers nothing; one the commit is still placing registers when its
  /// tree is placed.
  adoptTree(el, into) {
    this._assertAlive();
    joins.set(el, into);
    this._adopted.add(el);
    onRollback(() => this._adopted.delete(el));
    if (!this._placed(into)) return;
    if (this._staging) this._staging.adopted.push(el);
    else this._followTree([], [el]);
  }

  /// Whether `el` is in the logical tree as this commit has left it: inside
  /// the content of the nearest slot above it, as planned, or in the
  /// panel's layout outside every slot. A tree a component dropped is not.
  _placed(el) {
    const seen = new Set();
    for (let cur = el; cur != null && !seen.has(cur); cur = logicalParent(cur)) {
      seen.add(cur);
      const entry = this._entryOf(cur);
      if (entry) {
        if (cur === el) return true;
        const root = this._stagedRoot(entry);
        return root != null && this._member([root])(el);
      }
      if (this._layout.has(cur)) return true;
    }
    return false;
  }

  _entryOf(el) {
    const id = el.getAttribute?.('data-slot-id');
    const entry = id ? this._slots.get(id) : undefined;
    return entry && entry.element === el ? entry : null;
  }

  /// Membership in the logical trees of the planned nodes `vns` ({ comp,
  /// el, kids }): a node with planned kids holds its own parts and its kids'
  /// trees, never a child it removed; one without holds its element's tree.
  /// The answer for an element is decided once per call of the returned
  /// function and shared by every element below it, so asking for all
  /// slots costs one walk of the paths to them, for all the trees at once.
  _member(vns) {
    const memo = new Map(vns.map((vn) => [vn.el, vn]));
    const kidMaps = new Map();
    const kidOf = (node, el) => {
      let map = kidMaps.get(node);
      if (!map) {
        map = new Map(node.kids.map((kid) => [kid.el, kid]));
        kidMaps.set(node, map);
      }
      return map.get(el);
    };
    const areaOf = (node) => containerOf(node.comp.tag)?.parentOf(node.el) ?? null;
    return (el) => {
      const path = [];
      const onPath = new Set();
      let cur = el;
      let at;
      for (;;) {
        if (memo.has(cur)) {
          at = memo.get(cur);
          break;
        }
        path.push(cur);
        onPath.add(cur);
        const up = this._released.has(cur) ? null : logicalParent(cur);
        if (up == null || onPath.has(up)) {
          at = null;
          for (const e of path) memo.set(e, null);
          return false;
        }
        cur = up;
      }
      for (let i = path.length - 1; i >= 0; i--) {
        const e = path[i];
        if (at != null && at.kids != null) {
          const kid = kidOf(at, e);
          if (kid) at = kid;
          else if (logicalParent(e) === areaOf(at)) at = null;
        }
        memo.set(e, at);
      }
      return at != null;
    };
  }

  /// A tree a component dropped by itself: its slots go now, and nothing
  /// adopted into it later in the commit is placed.
  releaseTree(el) {
    // A panel torn down has no slots left to release.
    if (this._destroyed) return;
    this._released.add(el);
    onRollback(() => this._released.delete(el));
    this._adopted.delete(el);
    // The template instances of a removed Tabs are released one by one
    // after the removal already took every slot below it: asking all slots
    // again for each would grow with their product.
    if (this._insideFollowedOut(el)) return;
    if (this._staging) this._staging.released.push(el);
    else this._followTree([el], []);
  }

  _insideFollowedOut(el) {
    const seen = new Set();
    for (let cur = el; cur != null && !seen.has(cur); cur = logicalParent(cur)) {
      if (this._followedOut.has(cur)) return true;
      seen.add(cur);
    }
    return false;
  }

  /// The registered slots the planned nodes `vns` hold, across slot
  /// boundaries: a slot's content joins its slot, so the slots in it are
  /// below them too.
  _slotsIn(vns) {
    const member = this._member(vns);
    return [...this._slots.values()].filter((entry) => member(entry.element));
  }

  // Inside a commit the registry and the buffered content are saved once,
  // before the commit's first change to either.
  _journalRegistry() {
    journal(this, () => {
      const slots = new Map(this._slots);
      const pending = new Map(this._pendingContent);
      return () => {
        this._slots = slots;
        this._pendingContent = pending;
      };
    });
  }

  _journalShadowed() {
    journal(this._shadowedKey, () => {
      const shadowed = new Map([...this._shadowed].map(([id, els]) => [id, new Set(els)]));
      return () => { this._shadowed = shadowed; };
    });
  }

  /// Drops the waiting elements `gone` holds (a tree that left).
  _dropShadowed(gone) {
    for (const [id, waiting] of this._shadowed) {
      const left = [...waiting].filter(gone);
      if (left.length === 0) continue;
      this._journalShadowed();
      for (const el of left) waiting.delete(el);
      if (waiting.size === 0) this._shadowed.delete(id);
    }
  }

  handleSlotClear({ slot_id }) {
    this._assertAlive();
    // Clear resets the slot to its default content: content buffered for it
    // is dropped too, whether the slot exists yet or not.
    if (this._pendingContent.has(slot_id)) {
      this._journalRegistry();
      this._pendingContent.delete(slot_id);
    }
    const entry = this._slots.get(slot_id);
    if (!entry) return;
    this._commit(() => {
      const op = this._reserveOp();
      const root = this._stagedRoot(entry);
      const defaults = this._defaultNodes(entry);
      for (const el of defaults) {
        joins.set(el, entry.element);
        onRollback(() => this._renderer.destroy(el));
      }
      const fragment = this._staticDefault(entry);
      this._roots().set(entry, fragment && defaults.length === 1
        ? { comp: fragment, el: defaults[0], kids: null }
        : null);
      this._followTree(root ? [root] : [], defaults);
      op.run = () => {
        this._clearContainerContent(entry);
        entry.currentFragment = null;
        for (const el of defaults) entry.element.appendChild(el);
      };
    });
  }

  handleSlotShow({ slot_id }) {
    this._setHidden(slot_id, false, 'handleSlotShow');
  }

  handleSlotHide({ slot_id }) {
    this._setHidden(slot_id, true, 'handleSlotHide');
  }

  // The slot is the one the messages before this one left (also inside a
  // commit, where the change itself waits for the commit).
  _setHidden(slotId, hidden, what) {
    this._assertAlive();
    const entry = this._slots.get(slotId);
    if (!entry) {
      console.warn(`[slot-manager] ${what}: unknown slot '${slotId}'`);
      return;
    }
    defer(() => {
      if (hidden) entry.element.setAttribute('hidden', '');
      else entry.element.removeAttribute('hidden');
    });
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

  /// Registers the `data-slot-id` containers already under `root` (also a
  /// detached tree being built, before anything observes it). `root` holds
  /// the panel's layout: a tree a component there adopts later is placed.
  /// Trees the layout adopted while it was rendered - before this manager
  /// knew the layout, or before it existed - register here, at the shell's
  /// place in its commit.
  registerWithin(root) {
    this._layout.add(root);
    this._autoRegisterTree(root);
  }

  /// The element declaring `slotId` under `root` or in a tree adopted into
  /// it that is not attached yet; null when none does.
  findWithin(root, slotId) {
    for (const tree of this._treesUnder(root)) {
      if (tree.getAttribute?.('data-slot-id') === slotId) return tree;
      for (const el of tree.querySelectorAll?.('[data-slot-id]') ?? []) {
        if (el.getAttribute('data-slot-id') === slotId) return el;
      }
    }
    return null;
  }

  observe(root) {
    this._assertAlive();
    if (this._observer) return;
    if (!(root instanceof globalThis.Node)) {
      throw new TypeError('SlotManager.observe: root must be a Node');
    }
    this.registerWithin(root);
    this.watch(root);
  }

  /// Follows `root`, where the layout and the slots a commit registered now
  /// live, without registering what is under it again: when the shell's
  /// first effect moves the panel there, later members of its Batch have
  /// already removed containers that are still on the page until their own
  /// effects run, and registering one would replay content buffered for it.
  watch(root) {
    this._assertAlive();
    if (this._observer) return;
    if (!(root instanceof globalThis.Node)) {
      throw new TypeError('SlotManager.watch: root must be a Node');
    }
    this._layout.add(root);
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
      // A node added and removed again before the observer ran (an atomic
      // Batch whose later member replaced an earlier member's content) holds
      // no slot any more: registering it would leave a slot nothing shows.
      for (const mutation of mutations) {
        for (const node of mutation.addedNodes) {
          if (node.nodeType !== ELEMENT_NODE || !root.contains(node)) continue;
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
    this._layout.clear();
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
    for (const el of this._defaultNodes(entry)) {
      entry.element.appendChild(el);
      // A static default may hold slots of its own (a dialog's body).
      this._autoRegisterTree(el);
    }
  }

  _defaultNodes(entry) {
    if (!entry.decl || !entry.decl.default_state) return [];
    const ds = entry.decl.default_state;

    if (ds.kind === 'loading') {
      const spinner = document.createElement('div');
      spinner.classList.add('tf-slot-loading');
      spinner.setAttribute('role', 'status');
      spinner.setAttribute('aria-label', 'Loading');
      return [spinner];
    }
    if (ds.kind === 'static' && ds.fragment != null) {
      return [this._renderer.render(ds.fragment)];
    }
    // 'empty' - leave container empty (no action needed)
    return [];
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

  // A tree adopted into this one before a slot it declares was free (the
  // component that held the slot leaves later in the same commit) takes the
  // slot now; the trees adopted into it go first, as they were rendered.
  _autoRegisterTree(node) {
    for (const tree of this._treesUnder(node)) this._registerOwnSlots(tree);
  }

  /// `node` and the trees adopted into it, at any depth, that are not
  /// attached yet: each once, the deepest first and `node` last. The depth
  /// of every element on the way is computed once for all of them.
  _treesUnder(node) {
    const depth = new Map([[node, 0]]);
    const depthOf = (el) => {
      const path = [];
      const onPath = new Set();
      let cur = el;
      let d;
      for (;;) {
        if (depth.has(cur)) {
          d = depth.get(cur);
          break;
        }
        path.push(cur);
        onPath.add(cur);
        const up = this._released.has(cur) ? null : logicalParent(cur);
        if (up == null || onPath.has(up)) {
          d = -1;
          break;
        }
        cur = up;
      }
      for (let i = path.length - 1; i >= 0; i--) {
        if (d >= 0) d += 1;
        depth.set(path[i], d);
      }
      return depth.get(el);
    };
    const under = [];
    for (const el of [...this._adopted]) {
      if (el.isConnected) {
        this._adopted.delete(el);
        continue;
      }
      if (el !== node && depthOf(el) > 0) under.push(el);
    }
    under.sort((a, b) => depth.get(b) - depth.get(a));
    return [...under, node];
  }

  _registerOwnSlots(node) {
    const own = node.getAttribute && node.getAttribute('data-slot-id') ? [node] : [];
    const inner = node.querySelectorAll ? [...node.querySelectorAll('[data-slot-id]')] : [];
    for (const el of [...own, ...inner]) {
      const id = el.getAttribute('data-slot-id');
      if (!id) continue;
      const holder = this._slots.get(id);
      if (!holder) {
        this.registerSlot(id, el);
      } else if (holder.element !== el) {
        this._journalShadowed();
        if (!this._shadowed.has(id)) this._shadowed.set(id, new Set());
        this._shadowed.get(id).add(el);
      }
    }
  }

  /// The holder of `slotId` went: the first element still declaring it in
  /// the logical tree takes the slot.
  _promoteShadowed(slotId) {
    if (!this._shadowed.has(slotId)) return;
    this._journalShadowed();
    const waiting = this._shadowed.get(slotId);
    for (const el of [...waiting]) {
      waiting.delete(el);
      if (el.getAttribute('data-slot-id') !== slotId || !this._placed(el)) continue;
      if (waiting.size === 0) this._shadowed.delete(slotId);
      this.registerSlot(slotId, el);
      return;
    }
    this._shadowed.delete(slotId);
  }

  _autoUnregisterTree(node) {
    // Still in the observed tree after the batch: moved, not removed.
    if (node.isConnected && this._observedRoot && this._observedRoot.contains(node)) return;
    const id = node.getAttribute && node.getAttribute('data-slot-id');
    if (id) this._unregisterIfInside(id, node);
    this._dropShadowed((el) => el === node || node.contains(el));
    if (node.querySelectorAll) {
      for (const el of node.querySelectorAll('[data-slot-id]')) {
        const elId = el.getAttribute('data-slot-id');
        if (elId) this._unregisterIfInside(elId, node);
      }
    }
  }

  // A removal reported late must not drop a slot that handleSlotContent has
  // already moved to the replacement element: only the removed subtree's own
  // registrations go.
  _unregisterIfInside(slotId, removed) {
    const entry = this._slots.get(slotId);
    if (entry && (entry.element === removed || removed.contains(entry.element))) {
      this.unregisterSlot(slotId);
    }
  }

  _findConnectedSlot(slotId) {
    const root = this._observedRoot;
    if (!root || !root.querySelectorAll) return null;
    for (const el of root.querySelectorAll('[data-slot-id]')) {
      if (el.getAttribute('data-slot-id') === slotId && el.isConnected) return el;
    }
    return null;
  }
}
