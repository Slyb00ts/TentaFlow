// =============================================================================
// Plik: sdk-runtime/component-renderer.js
// Opis: Engine renderowania komponentów addon UI (Faza 6 Krok 3.3a-1).
// Przyjmuje zdekodowany `Component` (§1.6) i tworzy realny DOM element
// (web component `tf-*` albo plain HTML element zależnie od tag-a). Pin-
// uje binding'i ze `StateStore`, attachuje handlery zdarzeń przez event
// dispatcher, aplikuje a11y/visibility/test_id. Per-tag renderery
// rejestrują się przez `ComponentRenderer.register(tag, fn)` -
// `layout-atomic-renderers.js`, `layout-containers-renderers.js`, itd.
//
// Boundary contract: dispatcher tłumaczy `#[cbor(map)]` integer keys ze
// spec'u (`tentaflow-sdk-spec/src/protocol/ui/component.rs`) do nazwanych
// pól JS:
//   Component { tag, id, fields, handlers, bind, a11y, visibility, test_id }
//   FieldMap   = Array<[u8 key, Value]>
//   HandlerMap = Array<[EventKind, Handler]>
//   Accessibility { role, label, label_for, described_by, live, expanded,
//                   disabled, required, invalid, pressed, selected }
//   Visibility    { visible, display_above_breakpoint, display_below_breakpoint,
//                   hidden_for_assistive }
// =============================================================================

import {
  subscribeBindRef,
  resolveBindRef,
  subscribeBindSpec,
  readBindSpec,
  formatValue,
  createStoreScope,
  tagBoundEdit,
} from './bind-resolver.js';
import {
  SEARCHBOX_TAG, renderSearchBox,
  SCROLLCONTAINER_TAG, renderScrollContainer,
} from './form-search-scroll-renderer.js';
import { SPLIT_TAG, renderSplit, updateSplit } from './layout-containers-renderers.js';
import { defer, inTransaction } from './apply-transaction.js';
import { I18n } from '../i18n.js';
import { DisplayError } from './ui-limits.js';
import { guarded, withGuard } from './display-guard.js';
import { setAttr, setClass, setText } from '../lib/dom-patch.js';

// =============================================================================
// Public registry - per-tag rendererzy
// =============================================================================

const TAG_HANDLERS = new Map();

/// Rejestruje funkcję renderującą dla danego tag-u komponentu. Wywoływana
/// raz per chunk-rendererowy (np. `layout-atomic-renderers.js` rejestruje
/// 0x0108/0x0109/0x010F). Duplicate-registration rzuca błąd - chronimy
/// przed kolizjami między grupami komponentów.
export function registerComponentRenderer(tag, renderFn) {
  if (!Number.isInteger(tag) || tag < 0 || tag > 0xFFFF) {
    throw new TypeError('registerComponentRenderer: tag must be u16');
  }
  if (typeof renderFn !== 'function') {
    throw new TypeError('registerComponentRenderer: renderFn must be function');
  }
  if (TAG_HANDLERS.has(tag)) {
    throw new Error(
      `registerComponentRenderer: tag 0x${tag.toString(16).padStart(4, '0')} already registered`
    );
  }
  TAG_HANDLERS.set(tag, renderFn);
}

/// Pobiera zarejestrowany renderer dla tag-u, lub `undefined` jeśli brak.
/// Używany przez testy; produkcyjny kod woła `ComponentRenderer.render`.
export function lookupComponentRenderer(tag) {
  return TAG_HANDLERS.get(tag);
}

/// Resetuje rejestrację - DOM tests muszą zaczynać od czystego stanu.
/// Eksponowane jako pomoc do testów; produkcja nigdy nie woła.
export function _clearComponentRendererRegistry() {
  TAG_HANDLERS.clear();
  TAG_UPDATERS.clear();
}

// =============================================================================
// Update registry - in-place patching of an already rendered element
// =============================================================================

const TAG_UPDATERS = new Map();

/// Registers `update(prev, next, el, ctx) -> boolean` for a tag. The reconciler
/// calls it when a component kept its place (same tag, matched by id or
/// position) but changed. Returning true means `el` now shows `next`; false
/// asks the caller to replace the element. A tag without an updater is always
/// replaced. `ctx` is the render context plus `rehost(component)` and
/// `reconcileChildren(parentEl, prevChildren, nextChildren)`.
/// `updateFn.plan(prev, next, el)`, when set, is the part of an update a
/// commit runs at the member's position, before the update itself waits for
/// the commit to hold: building what `next` shows from the store (a Tabs
/// template instance), with rollback-safe changes only.
export function registerComponentUpdater(tag, updateFn) {
  if (!Number.isInteger(tag) || tag < 0 || tag > 0xFFFF) {
    throw new TypeError('registerComponentUpdater: tag must be u16');
  }
  if (typeof updateFn !== 'function') {
    throw new TypeError('registerComponentUpdater: updateFn must be function');
  }
  if (TAG_UPDATERS.has(tag)) {
    throw new Error(
      `registerComponentUpdater: tag 0x${tag.toString(16).padStart(4, '0')} already registered`
    );
  }
  TAG_UPDATERS.set(tag, updateFn);
}

export function lookupComponentUpdater(tag) {
  return TAG_UPDATERS.get(tag);
}

/// Updater for renderers that build their whole element from the component
/// and honour `ctx.host`: the renderer runs again on the same element, so a
/// web component keeps its internal DOM (the caret of a focused tf-input).
export function rehostUpdate(_prev, next, _el, ctx) {
  return ctx.rehost(next);
}

/// Updater for a leaf whose element is built from its fields alone: equal
/// fields mean the element already shows `next`, since `update` itself swaps
/// the handlers (other params) - a note switch then keeps the element. Any
/// other change declines, and the element is rendered anew.
export function sameFieldsUpdate(prev, next) {
  return fieldMapEqualExcept(prev.fields, next.fields, undefined);
}

/// JSON text of a decoded wire value for an equality check: an i64/u64 past
/// 2^53 decodes to BigInt, which plain `JSON.stringify` refuses.
export function jsonKey(value) {
  return JSON.stringify(value, (_k, v) => (typeof v === 'bigint' ? `${v}n` : v));
}

/// A group of cleanups a renderer can drop and rebuild on update without
/// touching the cleanups the element registered once at render time.
export function createCleanupScope() {
  const fns = [];
  return {
    add(fn) {
      fns.push(fn);
      return fn;
    },
    dispose() {
      while (fns.length > 0) {
        const fn = fns.pop();
        try { fn(); } catch (e) {
          // eslint-disable-next-line no-console
          console.error('[component-renderer] cleanup threw:', e);
        }
      }
    },
  };
}

/// True when a `BindRef` is bound to a path the client may write without a
/// round trip (`__ui`, `__draft`), so a renderer can keep view state locally.
export function localBindPath(bindRef) {
  if (!bindRef || bindRef.kind !== 'bound' || !Array.isArray(bindRef.path)) return null;
  return isLocalPath(bindRef.path) ? bindRef.path : null;
}

const LOCAL_VIEW_ROOTS = new Set(['__ui', '__draft']);

export function isLocalPath(path) {
  return Array.isArray(path) && path.length >= 2 && path[0] != null
    && path[0].kind === 'key' && LOCAL_VIEW_ROOTS.has(path[0].value);
}

/// The Handler a renderer runs for a client-owned write: `SetState` at `path`.
export function localSetState(path, value) {
  return { kind: 'local', action: { kind: 'set_state', path, value } };
}

// =============================================================================
// Responsive stylesheet - one shared, content-deduplicated <style> for the
// `@container` rules generated from ResponsiveRule declarations. Rules are
// keyed by a stable hash of their content, so the same declaration on many
// containers (or across re-renders) is injected exactly once. Scoped to the
// `addon` query container that every `.addon-app-shell` establishes.
// =============================================================================

let _responsiveStyleEl = null;
const _responsiveInjectedHashes = new Set();

/// Injects the generated `@container` CSS for `hash` once. Subsequent calls with
/// the same hash are no-ops (dedup on content). Called by the layout container
/// renderers via `ctx` after they set `data-responsive="<hash>"` on the element.
export function injectResponsiveCss(hash, cssText) {
  // A rule belongs to the page: inside a commit it is added once the commit
  // holds, never for a render that is rolled back.
  defer(() => {
    if (_responsiveInjectedHashes.has(hash)) return;
    _responsiveInjectedHashes.add(hash);
    if (!_responsiveStyleEl) {
      _responsiveStyleEl = document.createElement('style');
      _responsiveStyleEl.setAttribute('data-sdk-responsive', '');
      (document.head || document.documentElement).appendChild(_responsiveStyleEl);
    }
    _responsiveStyleEl.appendChild(document.createTextNode(cssText));
  });
}

/// Test helper - drops the shared responsive stylesheet and the dedup set so a
/// fresh test run starts clean. Production never calls this.
export function _clearResponsiveStyles() {
  if (_responsiveStyleEl && _responsiveStyleEl.parentNode) {
    _responsiveStyleEl.parentNode.removeChild(_responsiveStyleEl);
  }
  _responsiveStyleEl = null;
  _responsiveInjectedHashes.clear();
}

// =============================================================================
// ComponentRenderer
// =============================================================================

export class ComponentRenderer {
  /// @param {object} opts
  /// @param {StateStore} opts.store
  /// @param {EventDispatcher} opts.eventDispatcher - `.emit({...})` sends a
  ///   backend handler's action.
  /// @param {string=} opts.locale - passed to `formatValue`; defaults to
  ///   `navigator.language`.
  /// @param {function=} opts.runLocal - `(handler, eventDetail) => Promise`,
  ///   runs a `local` or `both` handler (and inline `local_action` fields).
  /// @param {object=} opts.collections - `get(collectionId)` -> collection
  ///   (`subscribe`, `query`, `item`, `version`).
  /// @param {object=} opts.i18n - `{ locale, texts }` from PanelShell.i18n.
  /// @param {Array|Map=} opts.templates - PanelShell.templates
  ///   (`[{ id, root }]`) or a Map id -> root Component.
  /// @param {object=} opts.docs - the panel's PanelDocs (lib/collab/doc-panel.js):
  ///   documents a `RichEditor.doc_id` opens from the browser.
  /// @param {function=} opts.onActionSent - `(actionId, cb) => unsubscribe`;
  ///   cb gets `{ intent, panelEpoch }` of each call of that action sent.
  /// @param {function=} opts.onActionOutcome - `(intent, cb) => unsubscribe`;
  ///   cb gets the outcome of that one call.
  constructor({
    store, eventDispatcher, locale, runLocal, collections, i18n, templates, resyncPanel, degrade, slotTrees,
    docs, onActionSent, onActionOutcome,
  } = {}) {
    if (!store || typeof store.subscribe !== 'function') {
      throw new TypeError('ComponentRenderer: store must be a StateStore');
    }
    if (eventDispatcher == null) {
      throw new TypeError('ComponentRenderer: eventDispatcher is required');
    }
    if (typeof eventDispatcher.emit !== 'function') {
      throw new TypeError('ComponentRenderer: eventDispatcher.emit must be function');
    }
    if (runLocal != null && typeof runLocal !== 'function') {
      throw new TypeError('ComponentRenderer: runLocal must be function');
    }
    this.store = store;
    this.eventDispatcher = eventDispatcher;
    this.locale = locale;
    this.runLocal = runLocal ?? null;
    this.collections = collections ?? null;
    // Rebuilds the panel from the addon (PanelClose + PanelOpen): the one way
    // a component gets resources only the addon opens, such as a collab handle.
    this.resyncPanel = typeof resyncPanel === 'function' ? resyncPanel : null;
    // A live panel: a component rendered after its commit (a list row, a
    // template shown later) that cannot be displayed becomes a placeholder
    // instead of failing the panel (`render`).
    this.degrade = degrade === true;
    // `{ adopt(el), release(el) }`: the panel's slot registry, told about a
    // tree a component builds or drops by itself (a Tabs template) so that a
    // later member of the same Batch finds its slots.
    this.slotTrees = slotTrees ?? null;
    this.docs = docs ?? null;
    const none = () => () => {};
    this.onActionSent = typeof onActionSent === 'function' ? onActionSent : none;
    this.onActionOutcome = typeof onActionOutcome === 'function' ? onActionOutcome : none;
    this.i18n = i18n ?? null;
    this.templates = toTemplateMap(templates);
    // Renderers read through this scope: it carries the i18n table and the
    // collections (BindRef collection references) and lets template
    // instances answer `__item` paths without touching the store.
    this.renderStore = createStoreScope(store, { i18n: this.i18n, collections: this.collections }).store;
    // Element -> { own, common, handlers, store, attrs, classes }. `own` are
    // the tag renderer's cleanups (replaced by a rehost), `common` the shell
    // ones (a11y, visibility, handlers, BindSpec) that live as long as the
    // element. `attrs`/`classes` are what the renderer wrote on the element,
    // so a rehost can drop the ones the new component no longer sets.
    this._records = new WeakMap();
    // Degraded element -> the placeholder shown in its place (`shown`).
    this._replaced = new WeakMap();
  }

  /// The element on the page for `el`: its placeholder once it degraded.
  /// Whoever holds a rendered element (a slot's plan, a template instance)
  /// places and hides what this returns, so a component that degraded
  /// before it was attached, or while it was hidden, stays where it stood.
  shown(el) {
    let current = el;
    while (this._replaced.has(current)) current = this._replaced.get(current);
    return current;
  }

  /// Shows `comp` where `el` stood once `el` degraded earlier in the same
  /// flush: what shows there now is rendered anew from `comp`, exactly as
  /// a commit planned against the placeholder would. Returns the element.
  renew(el, comp) {
    const current = this.shown(el);
    const fresh = this.render(comp);
    this.slotTrees?.release(current);
    this.destroy(current);
    this._replaced.set(current, fresh);
    if (current.parentNode) current.replaceWith(fresh);
    return fresh;
  }

  /// Renders a `Component` to DOM and returns its root `Element`.
  /// `destroy(element)` frees every store subscription and DOM listener of
  /// the element and its subtree. `opts.store` renders against another store
  /// scope (a template instance).
  ///
  /// The error boundary of a live panel (`degrade`): outside a commit the
  /// data already arrived and was committed, so a component that cannot be
  /// displayed shows a placeholder in its place and the rest stays. Inside a
  /// commit a malformed tree still fails (and rolls back) the commit, but a
  /// value the catalog allows and only this renderer cannot show
  /// (DisplayError) degrades there too: Core accepted it, so a resync would
  /// bring it back.
  render(component, opts = {}) {
    try {
      return this._render(component, opts);
    } catch (err) {
      if (!this._degrades(err)) throw err;
      return this._placeholder(component, err);
    }
  }

  _degrades(err) {
    return this.degrade && (!inTransaction() || err instanceof DisplayError);
  }

  /// The boundary of `component` after its render: a DisplayError of a
  /// callback it registered (subscriber, effect) replaces its element with
  /// the placeholder once the commit holds, or at once outside one.
  _guard(component) {
    const renderer = this;
    return {
      component,
      element: null,
      degrade(err) {
        const el = this.element;
        if (!renderer.degrade || el == null) return false;
        const shown = this.component;
        defer(() => renderer._degradeElement(el, shown, err));
        return true;
      },
    };
  }

  _degradeElement(el, component, err) {
    if (!this._records.has(el)) return;
    const placeholder = this._placeholder(component, err);
    // A hidden instance (an inactive tab's template) stays hidden.
    if (el.hasAttribute('hidden')) placeholder.setAttribute('hidden', '');
    this._replaced.set(el, placeholder);
    this.slotTrees?.release(el);
    this.destroy(el);
    if (el.parentNode) el.replaceWith(placeholder);
  }

  _placeholder(component, err) {
    const tag = typeof component?.tag === 'number' ? `0x${component.tag.toString(16).padStart(4, '0')}` : '?';
    const id = typeof component?.id === 'string' ? component.id : '';
    // Ids and lengths only: the message may quote the addon's data.
    warnOnce(`degraded:${tag}:${id}`, `[component-renderer] component ${tag} '${id}' cannot be displayed `
      + `(${err?.name ?? 'Error'}, message length ${String(err?.message ?? '').length})`);
    const el = document.createElement('tf-empty-state');
    el.setAttribute('icon', 'alert');
    el.setAttribute('badge', '');
    el.setAttribute('message', I18n.t('addon.component_failed'));
    el.setAttribute('data-tf-degraded', '');
    return el;
  }

  _render(component, opts) {
    assertComponent(component, 'ComponentRenderer.render');
    const tagHandler = TAG_HANDLERS.get(component.tag);
    if (!tagHandler) {
      throw new Error(
        `ComponentRenderer: no renderer registered for tag 0x${component.tag
          .toString(16)
          .padStart(4, '0')}`
      );
    }
    const store = opts.store ?? this.renderStore;
    const own = [];
    const common = [];
    // Children rendered through `renderChild` keep their cleanups on their own
    // elements, so when the parent throws after rendering a child, the loop
    // below would not reach them - they are tracked here and destroyed too.
    const childElements = [];
    const ctx = this._makeCtx(store, own, null, childElements);
    const tracked = TAG_UPDATERS.has(component.tag);
    const guard = this._guard(component);
    let element;
    let writes = null;
    RENDERING.push(ctx);
    try {
      element = withGuard(guard, () => tagHandler(component, ctx));
      guard.element = element;
      if (!(element instanceof globalThis.Element)) {
        throw new TypeError(
          `ComponentRenderer: renderer for tag 0x${component.tag.toString(16)} did not return an Element`
        );
      }
      if (tracked) {
        writes = {
          attrs: rendererAttributes(element),
          classes: new Set(element.classList),
          styles: styleProperties(element),
        };
      }
      const commonCtx = { ...ctx, registerCleanup: (fn) => common.push(fn), cleanups: common };
      const visibleScope = createCleanupScope();
      common.push(() => visibleScope.dispose());
      commonCtx.visibleScope = visibleScope;
      const handlers = withGuard(guard, () => {
        applyCommonAttributes(element, component, commonCtx);
        // Bindings first: a `two_way` listener tags the event's bound edit,
        // which the component's own handler for the same event then carries.
        applyBindings(element, component, commonCtx);
        return applyEventHandlers(element, component, commonCtx);
      });
      this._records.set(element, {
        guard,
        own,
        common,
        handlers,
        store,
        visibleScope: commonCtx.visibleScope,
        attrs: writes ? writes.attrs : null,
        classes: writes ? writes.classes : null,
        styles: writes ? writes.styles : null,
      });
    } catch (err) {
      for (const fn of [...own, ...common]) {
        try { fn(); } catch {}
      }
      for (const childEl of childElements) this.destroy(childEl);
      throw err;
    } finally {
      RENDERING.pop();
    }
    return element;
  }

  /// Whether `update` may patch `el` (showing `prev`) toward `next` before
  /// its updater runs: same tag with an updater, same id, a11y, bind and
  /// test_id, visibility differing at most in the path `visible` binds, and
  /// the same set of handled events. A Batch's commit plan asks this before
  /// it keeps an element.
  updatable(prev, next, el) {
    if (prev.tag !== next.tag) return false;
    const record = this._records.get(el);
    if (!TAG_UPDATERS.has(next.tag) || !record) return false;
    if (prev.id !== next.id) return false;
    if (!deepEqual(prev.a11y ?? null, next.a11y ?? null)) return false;
    const visibleChanged = !deepEqual(prev.visibility ?? null, next.visibility ?? null);
    if (visibleChanged && !onlyVisibleDiffers(prev.visibility, next.visibility)) return false;
    if (!deepEqual(prev.bind ?? null, next.bind ?? null)) return false;
    if ((prev.test_id ?? null) !== (next.test_id ?? null)) return false;
    return sameHandlerKinds(record.handlers, next.handlers);
  }

  /// Patches `el` (showing `prev`) toward `next` in place. Returns true when
  /// `el` now represents `next`, false when the caller must replace it: no
  /// updater for the tag, a changed id/a11y/bind/test_id, a changed visibility
  /// other than the path `visible` binds (that one is rebound), a changed set
  /// of handled events, or an updater that declined. `hooks` supplies
  /// `reconcileChildren` for containers.
  update(prev, next, el, hooks = {}) {
    if (!this.updatable(prev, next, el)) return false;
    const updater = TAG_UPDATERS.get(next.tag);
    const record = this._records.get(el);
    const visibleChanged = !deepEqual(prev.visibility ?? null, next.visibility ?? null);
    validateFragmentTree(next, 'ComponentRenderer.update');

    const childElements = [];
    const ctx = this._makeCtx(record.store, record.own, el, childElements);
    ctx.rehost = (component) => this._rehost(el, component, record);
    ctx.reconcileChildren = hooks.reconcileChildren ?? null;
    record.guard.component = next;
    // A value the updater cannot show: while a commit is planned (a trial
    // on a copy) the update declines and the member renders `next` anew,
    // which shows the placeholder. Once the commit holds, the plan is fixed:
    // the element itself degrades in place, and its plan stays valid.
    try {
      if (!withGuard(record.guard, () => updater(prev, next, el, ctx))) return false;
    } catch (err) {
      if (!(err instanceof DisplayError)) throw err;
      if (inTransaction() || !this.degrade) return false;
      this._degradeElement(el, next, err);
      return true;
    }
    // A visibility bound to another path (a per-note flag) is rebound on the
    // same element; the element itself stays.
    if (visibleChanged) {
      record.visibleScope.dispose();
      bindVisible(el, next.visibility, record.store, record.visibleScope);
    }
    // Handlers are read through holders, so a new handler (other params, a
    // local action instead of a backend one) takes effect without rebinding.
    for (const [kind, handler] of next.handlers || []) {
      record.handlers.get(kind).handler = handler;
    }
    return true;
  }

  /// Runs the planning part of the update of `el` toward `next` (see
  /// `registerComponentUpdater`); a commit calls it where its member stands.
  plan(prev, next, el) {
    const plan = TAG_UPDATERS.get(next.tag)?.plan;
    const record = this._records.get(el);
    if (typeof plan === 'function' && record) withGuard(record.guard, () => plan(prev, next, el));
  }

  /// Re-runs the tag renderer of `component` on `el` (renderers honour
  /// `ctx.host`). The renderer's previous cleanups go first; attributes and
  /// classes it wrote before but not now are removed; the shell parts
  /// (a11y, visibility, handlers, BindSpec) stay as they are.
  _rehost(el, component, record) {
    const tagHandler = TAG_HANDLERS.get(component.tag);
    for (const fn of record.own.splice(0)) {
      try { fn(); } catch (e) {
        // eslint-disable-next-line no-console
        console.error('[component-renderer] cleanup threw:', e);
      }
    }
    if (record.classes) {
      for (const c of record.classes) el.classList.remove(c);
    }
    if (record.styles) {
      for (const p of record.styles) el.style.removeProperty(p);
    }
    const classesBefore = new Set(el.classList);
    const stylesBefore = styleProperties(el);
    const writes = { attrs: new Set(), classes: null };
    const ctx = this._makeCtx(record.store, record.own, el, []);
    RENDERING.push(ctx);
    let result;
    try {
      result = withGuard(record.guard, () => trackWrites(el, writes, () => tagHandler(component, ctx)));
    } finally {
      RENDERING.pop();
    }
    if (result !== el) {
      throw new Error(
        `ComponentRenderer: renderer for tag 0x${component.tag.toString(16)} ignored ctx.host`
      );
    }
    for (const name of record.attrs || []) {
      if (!writes.attrs.has(name)) el.removeAttribute(name);
    }
    record.attrs = writes.attrs;
    record.classes = new Set([...el.classList].filter((c) => !classesBefore.has(c)));
    record.styles = new Set([...styleProperties(el)].filter((p) => !stylesBefore.has(p)));
    return true;
  }

  _makeCtx(store, cleanups, host, childElements) {
    const ctx = {
      engine: this,
      store,
      eventDispatcher: this.eventDispatcher,
      locale: this.locale,
      i18n: this.i18n,
      collections: this.collections,
      templates: this.templates,
      host,
      cleanups,
      registerCleanup: (fn) => cleanups.push(fn),
      // Work that reaches outside the element (a device, the network, a
      // timer, an observer, focus, the clipboard): inside a commit it runs
      // once the commit holds, never for a rendered tree that is rolled
      // back or destroyed first; outside a commit it runs now. A function it
      // returns is the element's cleanup.
      effect: (fn) => {
        let cancelled = false;
        cleanups.push(() => { cancelled = true; });
        const run = guarded(fn);
        defer(() => {
          if (cancelled) return;
          const cleanup = run();
          if (typeof cleanup === 'function') cleanups.push(cleanup);
        });
      },
      renderChild: (child) => {
        // A child's cleanups stay on the child element (per-element
        // ownership), so `destroy(root)` walks the DOM subtree and a reconcile
        // can swap one child without touching its siblings.
        const childEl = this.render(child, { store });
        childElements.push(childEl);
        return childEl;
      },
      renderTemplate: (templateId, item) => this.renderTemplate(templateId, item, store),
      adoptSlots: (el, into) => this.slotTrees?.adopt(el, into),
      releaseSlots: (el) => this.slotTrees?.release(el),
      // Whether a component in the tree at `el` (trees adopted into it
      // included) shows a placeholder. Without a slot registry there are no
      // adopted trees, and the element's own tree is the whole of it.
      degradedWithin: (el) => {
        if (this.slotTrees?.degraded) return this.slotTrees.degraded(el);
        const shown = this.shown(el);
        return shown.hasAttribute('data-tf-degraded') || shown.querySelector('[data-tf-degraded]') != null;
      },
      runLocal: (handler, detail, opts) => this.runLocalHandler(handler, detail, opts),
      readField: (fields, key) => readField(fields, key),
      formatValue: (value, fmt) => formatValue(value, fmt, this.locale),
      resyncPanel: this.resyncPanel,
      docs: this.docs,
      onActionSent: this.onActionSent,
      onActionOutcome: this.onActionOutcome,
    };
    return ctx;
  }

  /// Instantiates template `templateId` for `item`. Paths starting with
  /// `__item` read from the item; `setItem(next)` updates only the subtree's
  /// `__item` bindings. Returns `{ element, setItem, item, destroy }`.
  renderTemplate(templateId, item, baseStore = this.renderStore) {
    const root = this.templates.get(templateId);
    const scope = createStoreScope(baseStore, { item });
    let element;
    if (root) {
      element = this.render(root, { store: scope.store });
    } else {
      const err = new Error(`ComponentRenderer: unknown template '${templateId}'`);
      if (!this._degrades(err)) throw err;
      element = this._placeholder({ id: templateId }, err);
    }
    const renderer = this;
    return {
      get element() { return renderer.shown(element); },
      get item() { return scope.item; },
      setItem: (next) => scope.setItem(next),
      destroy: () => this.destroy(element),
    };
  }

  /// Runs a `local` / `both` handler through the session's executor. `opts`
  /// (`{ target, boundEdits }`) reach the backend part of a `both` handler:
  /// the firing element's slot and the bound edits of the event. Errors are
  /// logged: an event listener has no caller to report them to.
  runLocalHandler(handler, detail, opts = {}) {
    if (!this.runLocal) {
      warnOnce('runLocal', '[component-renderer] no local action executor; local handler dropped');
      return;
    }
    let result;
    try {
      result = this.runLocal(handler, detail ?? null, opts);
    } catch (e) {
      // eslint-disable-next-line no-console
      console.error('[component-renderer] local action failed:', e);
      return;
    }
    if (result && typeof result.catch === 'function') {
      result.catch((e) => {
        // eslint-disable-next-line no-console
        console.error('[component-renderer] local action failed:', e);
      });
    }
  }

  /// Frees the store subscriptions and DOM listeners of `element` AND its
  /// whole DOM subtree (cleanups are per element, so the walk recurses).
  /// Safe for detached nodes and idempotent. An element that degraded or
  /// was rendered anew is freed with what shows in its place: whoever holds
  /// the element it rendered first frees what is there now.
  destroy(element) {
    const shown = this.shown(element);
    if (shown !== element) this.destroy(shown);
    if (element instanceof globalThis.Element) {
      for (const child of Array.from(element.children)) {
        this.destroy(child);
      }
    }
    const record = this._records.get(element);
    if (!record) return;
    this._records.delete(element);
    for (const fn of [...record.own, ...record.common]) {
      try {
        fn();
      } catch (e) {
        // eslint-disable-next-line no-console
        console.error('[component-renderer] cleanup threw:', e);
      }
    }
  }
}

// The ctx of every tag renderer running now, innermost last.
const RENDERING = [];

/// `ctx.effect` of the component being rendered, for a helper that builds
/// part of it without its ctx (an image of an avatar, an icon asset). Outside
/// a render (a subscriber re-applying a value) it is `defer`: queued inside a
/// commit, at once otherwise.
export function renderEffect(fn) {
  const ctx = RENDERING.at(-1);
  if (ctx) ctx.effect(fn);
  else defer(guarded(fn));
}

function toTemplateMap(templates) {
  if (templates == null) return new Map();
  if (templates instanceof Map) return templates;
  if (!Array.isArray(templates)) {
    throw new TypeError('ComponentRenderer: templates must be Array<{ id, root }> or Map');
  }
  const map = new Map();
  for (const t of templates) {
    if (!t || typeof t.id !== 'string' || !t.root) {
      throw new TypeError('ComponentRenderer: template must be { id, root }');
    }
    map.set(t.id, t.root);
  }
  return map;
}

const _warned = new Set();
function warnOnce(key, message) {
  if (_warned.has(key)) return;
  _warned.add(key);
  // eslint-disable-next-line no-console
  console.warn(message);
}

function sameHandlerKinds(holders, nextHandlers) {
  const kinds = (nextHandlers || []).map(([kind]) => kind);
  if (kinds.length !== holders.size) return false;
  return kinds.every((k) => holders.has(k));
}

const ATTR_WRITERS = ['setAttribute', 'removeAttribute', 'toggleAttribute', 'setAttributeNS'];

/// Runs `fn` (a renderer pass over `host`) recording the attribute names it
/// writes on `host`. Only explicit attribute calls are recorded, so a write
/// through a reflecting property (`el.hidden = ...`) is never removed later.
function trackWrites(host, writes, fn) {
  const restore = instrument(host, writes.attrs);
  try { return fn(); } finally { restore(); }
}

/// Attribute names a fresh renderer pass left on its element. The element is
/// not connected yet and custom element constructors may not add attributes,
/// so every attribute present now was written by the renderer.
function rendererAttributes(el) {
  const out = new Set();
  for (const name of el.getAttributeNames()) {
    if (name !== 'class' && name !== 'style') out.add(name);
  }
  return out;
}

function styleProperties(el) {
  const out = new Set();
  const style = el.style;
  if (!style) return out;
  for (let i = 0; i < style.length; i++) out.add(style.item(i));
  return out;
}

function instrument(el, attrs) {
  const saved = [];
  let writing = false;
  for (const name of ATTR_WRITERS) {
    const had = Object.prototype.hasOwnProperty.call(el, name);
    saved.push([name, had, el[name]]);
    const proto = Object.getPrototypeOf(el);
    const original = el[name];
    el[name] = function (...args) {
      // Attributes set by attributeChangedCallback belong to the custom
      // element, not to the renderer that triggered the callback.
      if (writing) return (had ? original : proto[name]).apply(this, args);
      const attr = name === 'setAttributeNS' ? args[1] : args[0];
      if (typeof attr === 'string') {
        const lower = attr.toLowerCase();
        if (lower !== 'class' && lower !== 'style') attrs.add(lower);
        // A renderer must claim unchanged attributes as well, but repeating
        // the DOM write would wake observers and custom element callbacks.
        if (name === 'setAttribute' && typeof args[1] === 'string' && this.getAttribute(attr) === args[1]) return;
      }
      writing = true;
      try { return (had ? original : proto[name]).apply(this, args); }
      finally { writing = false; }
    };
  }
  return () => {
    for (const [name, had, value] of saved) {
      if (had) el[name] = value;
      else delete el[name];
    }
  };
}

// =============================================================================
// Reconcile support - containers
// =============================================================================
//
// A container is a component whose child components are shown one to one,
// in order, by the element children of one element of it. It registers
// `containerUpdater(childKey, ...)`; SlotManager plans every change through
// the registered updaters, so whether an element is kept is decided in one
// place for a single message and for a Batch.

/// Updater for a container whose children live under `childKey`: the shell
/// is rendered again on the same element without its children, then the
/// children are reconciled by `ctx.reconcileChildren`, so focused descendants
/// keep their nodes. Options describe where the children are:
///   parent(el)          the element holding the child elements (default el)
///   children(parent)    the logical children, including any moved to an
///                       overflow panel and excluding row controls
///   beforePlace(parent) restores the direct children before a reorder
///   component(entry)    the child component of a list entry (default the
///                       entry itself; Grid wraps each child in a GridChild)
///   place(child, entry) applies what the entry says about its child's place
///   rehost: false       the shell is not rendered again: a changed shell
///                       declines (the element is rendered anew)
/// The options are kept on the updater (`update.container`), so the commit
/// plan of a Batch reads the children exactly as the update does.
export function containerUpdater(childKey, opts = {}) {
  const container = {
    childKey,
    parentOf: opts.parent ?? ((el) => el),
    childrenOf: opts.children ?? ((parent) => Array.from(parent.children)),
    beforePlace: opts.beforePlace,
    componentOf: opts.component ?? ((entry) => entry),
    place: opts.place ?? null,
  };
  const update = (prev, next, el, ctx) => {
    if (typeof ctx.reconcileChildren !== 'function') return false;
    const prevEntries = readField(prev.fields, childKey) ?? [];
    const nextEntries = readField(next.fields, childKey) ?? [];
    if (!Array.isArray(prevEntries) || !Array.isArray(nextEntries)) return false;
    // Visibility and handler changes are already bound by update(). A new
    // path for either must not reset layout, subscriptions or inline styles.
    if (!fieldMapEqualExcept(prev.fields, next.fields, childKey)) {
      if (opts.rehost === false) return false;
      ctx.rehost({ ...next, fields: next.fields.filter(([k]) => k !== childKey) });
    }
    const parent = container.parentOf(el);
    if (!parent) return false;
    const ok = ctx.reconcileChildren(
      parent,
      prevEntries.map(container.componentOf),
      nextEntries.map(container.componentOf),
    );
    if (!ok) return false;
    placeEntries(container, parent, nextEntries);
    return true;
  };
  update.container = container;
  return update;
}

/// Applies `container.place` to the children of `parent`, which show
/// `entries` one to one.
export function placeEntries(container, parent, entries) {
  if (!container.place) return;
  entries.forEach((entry, i) => container.place(parent.children[i], entry));
}

/// The container description of `tag` (`containerUpdater`), or `undefined`
/// when the tag has none.
export function containerOf(tag) {
  return TAG_UPDATERS.get(tag)?.container;
}

/// The child list entries of a container component (`[]` when absent, null
/// when it is not a list or `component` is no container).
export function readContainerEntries(component) {
  const container = containerOf(component.tag);
  if (!container) return null;
  const raw = readField(component.fields, container.childKey);
  if (raw === undefined || raw === null) return [];
  return Array.isArray(raw) ? raw : null;
}

/// The child components of a container component, in order.
export function readContainerChildren(component) {
  const entries = readContainerEntries(component);
  return entries && entries.map(containerOf(component.tag).componentOf);
}

/// Strukturalne porównanie dwóch komponentów Z POMINIĘCIEM jednego field
/// key (zwykle children) - reszta opisuje "shell" kontenera (klasy, padding,
/// handlery, bind, a11y, visibility). Jeśli shell się różni, renderer
/// ustawiłby inne klasy/atrybuty na wrapperze, a tego nie da się odświeżyć
/// bez ponownego renderu - wtedy reconcile robi pełny replace tego węzła.
export function shellEqualsExceptChildKey(oldComp, newComp, exceptKey) {
  if (oldComp.tag !== newComp.tag) return false;
  if (oldComp.id !== newComp.id) return false;
  if (!deepEqual(oldComp.handlers ?? null, newComp.handlers ?? null)) return false;
  if (!deepEqual(oldComp.bind ?? null, newComp.bind ?? null)) return false;
  if (!deepEqual(oldComp.a11y ?? null, newComp.a11y ?? null)) return false;
  if (!deepEqual(oldComp.visibility ?? null, newComp.visibility ?? null)) return false;
  if ((oldComp.test_id ?? null) !== (newComp.test_id ?? null)) return false;
  return fieldMapEqualExcept(oldComp.fields, newComp.fields, exceptKey);
}

/// Pełne strukturalne porównanie dwóch komponentów (łącznie z dziećmi).
/// Używane przez reconcile dla leafów: identyczny komponent → DOM node i jego
/// żywe subskrypcje zostają nietknięte (zero re-renderu, zero utraty focusu).
export function componentDeepEqual(a, b) {
  return deepEqual(a, b);
}

export function fieldMapEqualExcept(aFields, bFields, exceptKey) {
  const a = fieldsToMap(aFields, exceptKey);
  const b = fieldsToMap(bFields, exceptKey);
  if (a.size !== b.size) return false;
  for (const [k, v] of a) {
    if (!b.has(k)) return false;
    if (!deepEqual(v, b.get(k))) return false;
  }
  return true;
}

function fieldsToMap(fields, exceptKey) {
  const m = new Map();
  if (!Array.isArray(fields)) return m;
  for (const entry of fields) {
    if (!Array.isArray(entry) || entry.length !== 2) continue;
    if (entry[0] === exceptKey) continue;
    m.set(entry[0], entry[1]);
  }
  return m;
}

/// Strukturalna równość wartości wire'owych: prymitywy (w tym BigInt),
/// tablice i zwykłe obiekty. Wystarcza dla zdekodowanych Component/Value -
/// nie ma tu cyklicznych grafów ani funkcji.
function deepEqual(a, b) {
  if (a === b) return true;
  if (a == null || b == null) return a === b;
  const ta = typeof a;
  if (ta !== typeof b) return false;
  if (ta !== 'object') return false;
  const aArr = Array.isArray(a);
  const bArr = Array.isArray(b);
  if (aArr !== bArr) return false;
  if (aArr) {
    if (a.length !== b.length) return false;
    for (let i = 0; i < a.length; i++) {
      if (!deepEqual(a[i], b[i])) return false;
    }
    return true;
  }
  const ak = Object.keys(a);
  const bk = Object.keys(b);
  if (ak.length !== bk.length) return false;
  for (const k of ak) {
    if (!Object.prototype.hasOwnProperty.call(b, k)) return false;
    if (!deepEqual(a[k], b[k])) return false;
  }
  return true;
}

// =============================================================================
// Walidacja Component
// =============================================================================

function assertComponent(c, ctx) {
  if (!c || typeof c !== 'object') {
    throw new TypeError(`${ctx}: Component must be object`);
  }
  if (!Number.isInteger(c.tag) || c.tag < 0 || c.tag > 0xFFFF) {
    throw new TypeError(`${ctx}: Component.tag must be u16`);
  }
  if (typeof c.id !== 'string') {
    throw new TypeError(`${ctx}: Component.id must be string`);
  }
  if (!Array.isArray(c.fields)) {
    throw new TypeError(`${ctx}: Component.fields must be Array<[u8, Value]>`);
  }
  if (c.handlers != null && !Array.isArray(c.handlers)) {
    throw new TypeError(
      `${ctx}: Component.handlers must be Array<[EventKind, Handler]> or null`
    );
  }
  if (c.bind != null && (typeof c.bind !== 'object' || Array.isArray(c.bind))) {
    // Spec §1.6 `Component.bind: Option<BindSpec>` - JEDEN BindSpec, nie
    // lista. Dispatcher decode'uje `null` lub konkretny BindSpec object.
    throw new TypeError(
      `${ctx}: Component.bind must be BindSpec object or null`
    );
  }
  if (c.test_id != null) {
    if (typeof c.test_id !== 'string') {
      throw new TypeError(`${ctx}: Component.test_id must be string`);
    }
    if (c.test_id.length === 0 || c.test_id.length > 64) {
      throw new TypeError(`${ctx}: Component.test_id length must be 1..=64`);
    }
    // Spec §1.6 zezwala tylko na [a-z0-9_-]+.
    if (!/^[a-z0-9_-]+$/.test(c.test_id)) {
      throw new TypeError(
        `${ctx}: Component.test_id must match [a-z0-9_-]+ (got '${c.test_id}')`
      );
    }
  }
  // FieldMap: duplicate key detection + entry-shape check. Mirror Rust
  // `ensure_no_duplicate_keys`.
  const seenKeys = new Set();
  for (const entry of c.fields) {
    if (!Array.isArray(entry) || entry.length !== 2) {
      throw new TypeError(`${ctx}: FieldMap entry must be [u8, Value]`);
    }
    const [k] = entry;
    if (!Number.isInteger(k) || k < 0 || k > 0xFF) {
      throw new TypeError(`${ctx}: FieldMap key must be u8, got ${k}`);
    }
    if (seenKeys.has(k)) {
      throw new TypeError(`${ctx}: FieldMap duplicate key ${k}`);
    }
    seenKeys.add(k);
  }
}

/// Waliduje fragment Component tym samym rygorem co `render()`
/// (`assertComponent`: kształt FieldMap `[u8, Value]`, brak zdublowanych
/// kluczy, kształt `bind`/`handlers`/`test_id`) i schodzi rekurencyjnie po
/// dzieciach przezroczystych kontenerów. Reconcile NIE przechodzi przez
/// `render()` (reużywa wrappera), więc bez tego malformed/zdublowany fragment
/// zostałby cicho przyjęty przez `fieldsToMap`/`readContainerChildren` zamiast
/// odrzucony - `_applySlotContent` woła to na wejściu, zanim cokolwiek
/// zacznie patchować DOM.
export function validateFragmentTree(component, ctx) {
  assertComponent(component, ctx);
  if (!containerOf(component.tag)) return;
  const children = readContainerChildren(component);
  if (children === null) {
    throw new TypeError(`${ctx}: container children must be a list`);
  }
  for (const child of children) {
    validateFragmentTree(child, ctx);
  }
}

/// Wyszukuje wartość pola po `u8 key` w `FieldMap`. Zwraca `undefined`
/// jeśli brak. Per-tag renderery wołają to bezpośrednio z `ctx.readField`.
/// FieldMap is always an Array of `[u8, Value]` pairs - no object fallback.
function readField(fields, key) {
  if (!Array.isArray(fields)) return undefined;
  for (const entry of fields) {
    if (!Array.isArray(entry) || entry.length !== 2) {
      throw new TypeError('FieldMap entry must be [u8, Value]');
    }
    if (entry[0] === key) return entry[1];
  }
  return undefined;
}

// =============================================================================
// Wspólne atrybuty: id, test_id, a11y, visibility
// =============================================================================

function applyCommonAttributes(element, component, ctx) {
  if (component.id) {
    element.setAttribute('data-component-id', component.id);
    applyFontScale(element, component.id, ctx);
  }
  if (component.test_id) element.setAttribute('data-testid', component.test_id);
  applyAccessibility(element, component.a11y, ctx);
  applyVisibility(element, component.visibility, ctx);
}

// Generic reactive font-size scaling: a component whose id is `fontscale-<key>`
// binds its inline `font-size` (in px) to that numeric state value, so an addon
// can offer user-controlled text sizing (e.g. viewer A−/A+) without a bespoke
// component. Keyed on `id` (not `test_id`) because the UI CBOR decoder does not
// carry test_id through to the JS render tree. Not translator-specific.
function applyFontScale(element, id, ctx) {
  if (typeof id !== 'string' || !id.startsWith('fontscale-')) return;
  const key = id.slice('fontscale-'.length);
  if (!key || !ctx.store) return;
  const path = [{ kind: 'key', value: key }];
  const apply = () => {
    const raw = ctx.store.read(path);
    const n = typeof raw === 'bigint' ? Number(raw) : raw;
    if (typeof n === 'number' && Number.isFinite(n) && n > 0) {
      element.style.fontSize = `${n}px`;
    }
  };
  apply();
  ctx.registerCleanup(ctx.store.subscribe(path, apply));
}

function applyAccessibility(element, a11y, ctx) {
  if (!a11y) return;
  if (typeof a11y.role === 'string') element.setAttribute('role', a11y.role);
  if (a11y.label_for) element.setAttribute('aria-labelledby', a11y.label_for);
  if (a11y.described_by) element.setAttribute('aria-describedby', a11y.described_by);
  if (typeof a11y.live === 'string') element.setAttribute('aria-live', a11y.live);
  // BindRef-based ARIA properties - reagują na zmiany store.
  bindAriaAttr(element, 'aria-label', a11y.label, ctx, valueToString);
  bindAriaAttr(element, 'aria-expanded', a11y.expanded, ctx, valueToBoolStr);
  bindAriaAttr(element, 'aria-disabled', a11y.disabled, ctx, valueToBoolStr);
  bindAriaAttr(element, 'aria-required', a11y.required, ctx, valueToBoolStr);
  bindAriaAttr(element, 'aria-invalid', a11y.invalid, ctx, valueToBoolStr);
  bindAriaAttr(element, 'aria-pressed', a11y.pressed, ctx, valueToBoolStr);
  bindAriaAttr(element, 'aria-selected', a11y.selected, ctx, valueToBoolStr);
}

function bindAriaAttr(element, attrName, bindRef, ctx, convert) {
  if (bindRef == null) return;
  const apply = () => {
    const raw = resolveBindRef(bindRef, ctx.store);
    const str = convert(raw);
    if (element.getAttribute(attrName) !== str) {
      if (str == null) element.removeAttribute(attrName);
      else element.setAttribute(attrName, str);
    }
  };
  apply();
  const off = subscribeBindRef(bindRef, ctx.store, apply);
  ctx.registerCleanup(off);
}

function applyVisibility(element, visibility, ctx) {
  if (!visibility) return;
  // Spec §1.6 Visibility fields:
  //   visible: Option<BindRef>            - reaktywna boolowa flaga
  //   display_above_breakpoint            - minimalny breakpoint
  //   display_below_breakpoint            - maksymalny breakpoint
  //   hidden_for_assistive: bool          - aria-hidden niezależnie od visual
  if (typeof visibility.display_above_breakpoint === 'string') {
    element.setAttribute(
      'data-visibility-above',
      visibility.display_above_breakpoint
    );
  }
  if (typeof visibility.display_below_breakpoint === 'string') {
    element.setAttribute(
      'data-visibility-below',
      visibility.display_below_breakpoint
    );
  }
  const hiddenForAssistive = visibility.hidden_for_assistive === true;
  if (hiddenForAssistive) {
    element.setAttribute('aria-hidden', 'true');
    // Marker dla `BindSpec.show` - żeby przy visible=true nie kasować
    // aria-hidden który musi pozostać przez hidden_for_assistive.
    element.dataset.hiddenForAssistive = 'true';
  }
  bindVisible(element, visibility, ctx.store, ctx.visibleScope);
}

function setVisibility(element, visible) {
  setAttr(element, 'hidden', !visible);
  setAttr(element, 'aria-hidden', !visible || element.dataset.hiddenForAssistive === 'true' ? 'true' : null);
}

/// Binds `visibility.visible` to the element's `hidden`; the subscription
/// goes into `scope`, so an in-place update can rebind it to another path.
function bindVisible(element, visibility, store, scope) {
  if (visibility.visible == null) return;
  const apply = () => {
    const v = resolveBindRef(visibility.visible, store);
    setVisibility(element, v !== false);
  };
  apply();
  scope.add(subscribeBindRef(visibility.visible, store, apply));
}

/// True when two visibilities differ only in which value `visible` binds:
/// breakpoints and `hidden_for_assistive` shape attributes set once.
function onlyVisibleDiffers(a, b) {
  if (a == null || b == null || a.visible == null || b.visible == null) return false;
  return (a.display_above_breakpoint ?? null) === (b.display_above_breakpoint ?? null)
    && (a.display_below_breakpoint ?? null) === (b.display_below_breakpoint ?? null)
    && (a.hidden_for_assistive === true) === (b.hidden_for_assistive === true);
}

function valueToString(v) {
  if (v == null) return null;
  if (typeof v === 'string') return v;
  if (typeof v === 'bigint') return v.toString();
  return String(v);
}

function valueToBoolStr(v) {
  if (v == null) return null;
  return v ? 'true' : 'false';
}

// =============================================================================
// Event handlers
// =============================================================================

/// Installs one listener per handled event and returns Map<EventKind,
/// { handler }>: the listener reads the handler from its holder, so an update
/// can swap the handler without rebinding. `local` and `both` handlers go to
/// the local executor (it owns the optimistic part and the send of `both`);
/// `backend` handlers go to the event dispatcher.
function applyEventHandlers(element, component, ctx) {
  const holders = new Map();
  if (!component.handlers) return holders;
  for (const entry of component.handlers) {
    if (!Array.isArray(entry) || entry.length !== 2) {
      throw new TypeError(
        'Component.handlers entry must be [EventKind, Handler]'
      );
    }
    const [eventKind, handler] = entry;
    if (typeof eventKind !== 'string' || !EVENT_KIND_WIRE.has(eventKind)) {
      throw new TypeError(
        `EventKind '${eventKind}' is not in the spec whitelist (§1.6)`
      );
    }
    if (holders.has(eventKind)) {
      throw new TypeError(`Component.handlers: duplicate EventKind '${eventKind}'`);
    }
    const holder = { handler };
    holders.set(eventKind, holder);
    // Native DOM events use their real name; component-specific ones (e.g.
    // row_click, files_selected) are CustomEvents of the same name that the
    // tag renderer emits.
    const domEventName = NATIVE_EVENT_MAP.get(eventKind) || eventKind;
    const listener = (domEvent) => {
      const current = holder.handler;
      if (current && (current.kind === 'local' || current.kind === 'both')) {
        const detail = domEvent && domEvent.detail && typeof domEvent.detail === 'object'
          ? domEvent.detail
          : null;
        ctx.engine.runLocalHandler(current, detail, {
          target: domEvent ? domEvent.target : null,
          boundEdits: (domEvent && domEvent.__tfBoundEdits) || [],
          // `__item` of a template row resolves against the row's scope.
          scope: ctx.store,
        });
        return;
      }
      ctx.eventDispatcher.emit({
        addon_id: ctx.store.addon_id,
        panel_id: ctx.store.panel_id,
        panel_epoch: ctx.store.panel_epoch,
        source_id: component.id,
        event_kind: eventKind,
        handler: current,
        dom_event: domEvent,
      });
    };
    element.addEventListener(domEventName, listener);
    ctx.registerCleanup(() => element.removeEventListener(domEventName, listener));
  }
  return holders;
}

/// Pełna lista wartości `EventKind` z spec'u §1.6 (`a11y.rs`). Wszystkie są
/// wire'owymi tstr-ami w snake_case. Renderer odrzuca nieznane wartości -
/// spec jest zamkniętą enum'ą.
const EVENT_KIND_WIRE = new Set([
  'click', 'double_click', 'long_press', 'context_menu',
  'change', 'input', 'submit', 'reset', 'commit',
  'focus', 'blur', 'key_down', 'key_up', 'key_press', 'save_shortcut',
  'open', 'close', 'select', 'deselect', 'dismiss', 'confirm', 'cancel',
  'drag_start', 'drag_end', 'drop',
  'scroll', 'scroll_end', 'resize', 'intersect',
  'pointer_down', 'pointer_up', 'pointer_move', 'pointer_cancel', 'wheel',
  'play', 'pause', 'ended', 'loaded', 'stream_error', 'fullscreen',
  'stream_chunk',
  'row_click', 'row_double_click', 'selection_change', 'cell_click',
  'cell_hover', 'item_click', 'item_aux_click', 'marker_click', 'node_click', 'edge_click',
  'zoom_end', 'pan_end', 'point_hover', 'range_select',
  'files_selected', 'upload_progress', 'upload_complete', 'upload_error',
  'step_change', 'step_click', 'expand', 'collapse',
  'frame',
  'remove', 'image_click', 'day_click', 'slot_click',
  'event_click', 'event_drop', 'cell_toggle', 'cell_change',
  'bulk_apply', 'add_rule', 'remove_rule', 'approve_rule', 'mark_read',
  'field_change', 'scroll_top', 'filter_change', 'retry',
]);

/// Mapowanie wire EventKind → natywna nazwa DOM event. Klucze NIEobecne
/// tu są custom events emitowanymi przez renderer komponentu (np.
/// `row_click` przez data/tables renderer w chunku 3.3d).
const NATIVE_EVENT_MAP = new Map([
  ['click', 'click'],
  ['double_click', 'dblclick'],
  ['context_menu', 'contextmenu'],
  ['change', 'change'],
  ['input', 'input'],
  ['submit', 'submit'],
  ['reset', 'reset'],
  ['focus', 'focus'],
  ['blur', 'blur'],
  ['key_down', 'keydown'],
  ['key_up', 'keyup'],
  ['key_press', 'keypress'],
  ['scroll', 'scroll'],
  ['scroll_end', 'scrollend'],
  ['resize', 'resize'],
  ['drag_start', 'dragstart'],
  ['drag_end', 'dragend'],
  ['drop', 'drop'],
  ['pointer_down', 'pointerdown'],
  ['pointer_up', 'pointerup'],
  ['pointer_move', 'pointermove'],
  ['pointer_cancel', 'pointercancel'],
  ['wheel', 'wheel'],
  ['play', 'play'],
  ['pause', 'pause'],
  ['ended', 'ended'],
  ['loaded', 'loadeddata'],
]);

// Host-owned content can use all of the dashboard primitives. Neither a
// future control event nor a native input must reach an addon handler on
// the enclosing SDK tree. Public events originate outside this boundary.
export function isolateComponentEvents(content) {
  const stop = event => event.stopPropagation();
  for (const kind of EVENT_KIND_WIRE) {
    content.addEventListener(NATIVE_EVENT_MAP.get(kind) || kind, stop);
  }
}

// =============================================================================
// BindSpec - Text / Attr / ClassToggle / Show / List / TwoWay
// =============================================================================

function applyBindings(element, component, ctx) {
  if (!component.bind) return;
  applyBindSpec(element, component.bind, ctx);
}

// Allowlist atrybutów dopuszczonych dla BindSpec.attr - addon NIE może
// pisać do `on*` (DOM event listeners), `style`, `srcdoc`/`src` (iframe
// injection), `formaction`/`action` (form-action redirect), navigation
// URL attrs bez walidacji scheme. Lista zezwala na bezpieczne ARIA,
// data-*, plus konkretne attrs często bind'owane (title, placeholder,
// alt, value-like).
const SAFE_ATTR_NAMES = new Set([
  'title',
  'placeholder',
  'alt',
  'value',
  'min',
  'max',
  'step',
  'maxlength',
  'minlength',
  'pattern',
  'rows',
  'cols',
  'lang',
  'dir',
  'tabindex',
  'autocomplete',
  'inputmode',
  'enterkeyhint',
  'spellcheck',
  'readonly',
  'required',
  'disabled',
  'checked',
  'selected',
  'open',
  'multiple',
  'size',
]);

// Allowlist scheme dla atrybutów URL-like (href, src, formaction, ...).
// Wszystko spoza listy → reject.
const SAFE_URL_SCHEMES = new Set(['http:', 'https:', 'mailto:', 'tel:']);
// `srcdoc` to NIE URL - przyjmuje raw HTML i jest wektorem XSS. Trzymamy go
// w osobnej, twardo zakazanej liście (nie w URL_LIKE_ATTRS).
const FORBIDDEN_ATTRS = new Set([
  'srcdoc',
  // `formaction` może nadpisać akcję formularza przez addon - blokujemy.
  // `action` na formie jest również niebezpieczna z arbitralnym schemą,
  // więc też blokujemy.
  'formaction',
  'action',
]);
const URL_LIKE_ATTRS = new Set([
  'href',
  'src',
  'cite',
  'background',
  'data',
  'codebase',
  'icon',
  'manifest',
  'poster',
  'usemap',
  'longdesc',
]);

function assertSafeAttrName(name) {
  if (typeof name !== 'string' || name.length === 0) {
    throw new TypeError('BindSpec.attr.name must be non-empty string');
  }
  const lower = name.toLowerCase();
  if (lower.startsWith('on')) {
    throw new Error(`BindSpec.attr: 'on*' event-handler attrs forbidden (${name})`);
  }
  if (lower === 'style') {
    throw new Error('BindSpec.attr: style attribute forbidden');
  }
  if (FORBIDDEN_ATTRS.has(lower)) {
    throw new Error(`BindSpec.attr: '${name}' attribute is forbidden`);
  }
  if (lower.startsWith('aria-') || lower.startsWith('data-')) return lower;
  if (SAFE_ATTR_NAMES.has(lower)) return lower;
  if (URL_LIKE_ATTRS.has(lower)) {
    // URL-like attrs są dozwolone TYLKO z walidacją scheme'a w wartości.
    return lower;
  }
  throw new Error(`BindSpec.attr: attribute '${name}' is not on the safe list`);
}

// Wykrywa explicite-podany scheme w stringu URL'a (przed jakąkolwiek
// normalizacją). Liczne wektory bypass'u używają wiodących whitespace'ów
// albo control characterów (ASCII < 0x20). Trimmujemy wszystkie kontrolne
// bajty i tabulatory/newliny - HTML spec też je usuwa w URL-like attrs.
function stripUrlLeadingControl(str) {
  return str.replace(/^[\x00-\x20]+/, '').replace(/[\t\r\n]/g, '');
}

function safeUrlValueOrNull(str) {
  if (str == null) return null;
  const stripped = stripUrlLeadingControl(String(str));
  if (stripped.length === 0) return null;
  let u;
  try {
    u = new URL(stripped, 'http://_/');
  } catch {
    throw new DisplayError(`BindSpec.attr URL value rejected: ${str.length} chars`);
  }
  // Sprawdzamy parsed protocol - zawsze, niezależnie od scheme prefix'u
  // w raw input. Jeśli URL() użył base "http:" przez brak scheme'u, OK.
  // Jeśli explicite-podany scheme jest spoza allowlisty, throw.
  const rawHasScheme = /^[a-z][a-z0-9+.-]*:/i.test(stripped);
  if (rawHasScheme && !SAFE_URL_SCHEMES.has(u.protocol)) {
    throw new DisplayError(`unsafe URL scheme '${u.protocol}' in a bound attribute`);
  }
  return stripped;
}

function applyBindSpec(element, bindSpec, ctx) {
  switch (bindSpec.kind) {
    case 'text': {
      const apply = () => {
        const v = readBindSpec(bindSpec, ctx.store);
        const text = bindSpec.format ? ctx.formatValue(v, bindSpec.format) : valueToString(v) ?? '';
        setText(element, text);
      };
      apply();
      const off = subscribeBindSpec(bindSpec, ctx.store, apply);
      ctx.registerCleanup(off);
      return;
    }
    case 'attr': {
      // Walidujemy attr name RAZ przed pierwszym apply'em - niebezpieczne
      // nazwy (on*, style, srcdoc, ...) odrzucamy zanim cokolwiek zapiszę.
      const safeName = assertSafeAttrName(bindSpec.name);
      const isUrlAttr = URL_LIKE_ATTRS.has(safeName);
      const apply = () => {
        const v = readBindSpec(bindSpec, ctx.store);
        let str = valueToString(v);
        if (str == null) {
          element.removeAttribute(safeName);
          return;
        }
        if (isUrlAttr) {
          try {
            str = safeUrlValueOrNull(str);
          } catch (e) {
            // The rejected value comes from addon state, so it stays out of the log.
            // eslint-disable-next-line no-console
            console.warn('[component-renderer] unsafe URL removed from attribute', safeName);
            element.removeAttribute(safeName);
            return;
          }
        }
        if (element.getAttribute(safeName) !== str) element.setAttribute(safeName, str);
      };
      apply();
      const off = subscribeBindSpec(bindSpec, ctx.store, apply);
      ctx.registerCleanup(off);
      return;
    }
    case 'class_toggle': {
      const apply = () => {
        const v = readBindSpec(bindSpec, ctx.store);
        const on = bindSpec.negate ? !v : !!v;
        setClass(element, bindSpec.class_name, on);
      };
      apply();
      const off = subscribeBindSpec(bindSpec, ctx.store, apply);
      ctx.registerCleanup(off);
      return;
    }
    case 'show': {
      const apply = () => {
        const v = readBindSpec(bindSpec, ctx.store);
        setVisibility(element, bindSpec.negate ? !v : !!v);
      };
      apply();
      const off = subscribeBindSpec(bindSpec, ctx.store, apply);
      ctx.registerCleanup(off);
      return;
    }
    case 'list':
      applyListBinding(element, bindSpec, ctx);
      return;
    case 'two_way':
      applyTwoWayBinding(element, bindSpec, ctx);
      return;
    default:
      throw new TypeError(`applyBindSpec: unknown BindSpec.kind ${bindSpec.kind}`);
  }
}

// =============================================================================
// BindSpec.list - one template instance per array element, keyed
// =============================================================================

/// Renders one instance of `item_template_id` per element of the array at
/// `path`, appended after the children the tag renderer made. Instances are
/// keyed by `key_field` (falling back to the index when the field is absent
/// or repeats), so a changed element updates its own subtree through
/// `setItem`, an unchanged one is left alone and order changes only move nodes.
function applyListBinding(element, bindSpec, ctx) {
  if (typeof bindSpec.item_template_id !== 'string' || bindSpec.item_template_id.length === 0) {
    throw new TypeError('BindSpec.list.item_template_id must be non-empty string');
  }
  if (bindSpec.key_field != null && typeof bindSpec.key_field !== 'string') {
    throw new TypeError('BindSpec.list.key_field must be string or null');
  }
  if (!ctx.templates.has(bindSpec.item_template_id)) {
    throw new Error(`BindSpec.list: unknown template '${bindSpec.item_template_id}'`);
  }
  // key -> instance from ctx.renderTemplate
  let instances = new Map();
  const apply = () => {
    const raw = readBindSpec(bindSpec, ctx.store);
    const items = Array.isArray(raw) ? raw : [];
    const next = new Map();
    const order = [];
    const seen = new Set();
    items.forEach((item, index) => {
      let key = `#${index}`;
      if (bindSpec.key_field != null && item != null && typeof item === 'object') {
        const k = item[bindSpec.key_field];
        if ((typeof k === 'string' || typeof k === 'number') && !seen.has(`k:${k}`)) key = `k:${k}`;
      }
      seen.add(key);
      let inst = instances.get(key);
      if (inst) {
        instances.delete(key);
        inst.setItem(item);
      } else {
        inst = ctx.renderTemplate(bindSpec.item_template_id, item);
      }
      next.set(key, inst);
      order.push(inst.element);
    });
    for (const inst of instances.values()) {
      inst.destroy();
      inst.element.remove();
    }
    instances = next;
    // Place nodes back to front: a node already followed by the right
    // sibling stays where it is.
    let ref = null;
    for (let i = order.length - 1; i >= 0; i--) {
      const node = order[i];
      if (node.parentNode !== element || node.nextSibling !== ref) {
        element.insertBefore(node, ref);
      }
      ref = node;
    }
  };
  apply();
  ctx.registerCleanup(subscribeBindSpec(bindSpec, ctx.store, apply));
  ctx.registerCleanup(() => {
    for (const inst of instances.values()) inst.destroy();
    instances = new Map();
  });
}

// =============================================================================
// BindSpec.two_way - a form control mirrors a state path both ways
// =============================================================================

const CHECKED_CONTROLS = new Set(['TF-CHECKBOX', 'TF-TOGGLE', 'TF-SWITCH']);

const twoWayValueAdapters = new WeakMap();

/// Lets a renderer whose control holds a different string than the store
/// (Select keeps `tstr:updated` on its options for a store value `updated`)
/// translate store values before two_way writes them to the control. Without
/// it two_way assigns the raw store value, no option matches and the control
/// shows nothing selected.
export function registerTwoWayValueAdapter(element, toControlValue) {
  twoWayValueAdapters.set(element, toControlValue);
}

/// Store -> control: the value at `path` is written to the control unless the
/// control has focus and the store still holds what was last applied (the
/// user is typing). Control -> store: `input`/`change` write the value; on a
/// client-owned path (`__ui`, `__draft`) as a local SetState with no network
/// traffic, elsewhere as a bound edit the next action of that event carries.
function applyTwoWayBinding(element, bindSpec, ctx) {
  const checked = CHECKED_CONTROLS.has(element.tagName);
  // Looked up on every use: a renderer may register (or replace) its adapter
  // after the bind was applied, e.g. when it rebuilds its options.
  const toControl = (v) => {
    const adapter = twoWayValueAdapters.get(element);
    return adapter ? adapter(v) : (v == null ? '' : String(v));
  };
  let lastApplied;
  const apply = () => {
    const v = readBindSpec(bindSpec, ctx.store);
    const focused = element === document.activeElement || element.contains(document.activeElement);
    if (checked) {
      const next = v === true;
      if (focused && next === lastApplied) return;
      lastApplied = next;
      if (element.checked !== next) element.checked = next;
      return;
    }
    const next = toControl(v);
    if (focused && next === lastApplied) return;
    lastApplied = next;
    if (element.value !== next) element.value = next;
  };
  apply();
  ctx.registerCleanup(subscribeBindSpec(bindSpec, ctx.store, apply));

  const local = isLocalPath(bindSpec.path);
  const onEdit = (e) => {
    const detail = e.detail && typeof e.detail === 'object' ? e.detail : null;
    let value;
    if (detail && 'value' in detail) value = detail.value;
    else if (detail && 'checked' in detail) value = detail.checked === true;
    else value = checked ? element.checked === true : element.value;
    if (value === undefined) return;
    lastApplied = checked ? value === true : toControl(value);
    if (local) {
      ctx.engine.runLocalHandler(localSetState(bindSpec.path, value), null);
    } else if (detail && 'value' in detail) {
      tagBoundEdit(e, bindSpec.path);
    }
  };
  element.addEventListener('input', onEdit);
  element.addEventListener('change', onEdit);
  ctx.registerCleanup(() => {
    element.removeEventListener('input', onEdit);
    element.removeEventListener('change', onEdit);
  });
}

registerComponentRenderer(SEARCHBOX_TAG, renderSearchBox);
registerComponentRenderer(SCROLLCONTAINER_TAG, renderScrollContainer);
registerComponentRenderer(SPLIT_TAG, renderSplit);
registerComponentUpdater(SPLIT_TAG, updateSplit);
