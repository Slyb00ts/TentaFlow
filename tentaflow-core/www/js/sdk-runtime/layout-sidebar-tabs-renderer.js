// =============================================================================
// Plik: sdk-runtime/layout-sidebar-tabs-renderer.js
// Opis: Sidebar (0x010A) and Tabs (0x010B) renderers from Layout nav.
//
// Sidebar: vertical nav container. header_slot/footer_slot are data-slot-id
// regions the SlotManager fills; items are SidebarItem nav rows (id, icon?,
// label, badge?, active_path?, action_id|local_action, children? 1-level).
// Active state follows each item's `active_path` (StatePath → bool). Selecting
// a row runs its `local_action` on the client, if it has one, and dispatches
// the SDK `select` event with { item_id, action_id }.
//
// Tabs: content-tab container. The tab strip is a <tf-tabs>/<tf-tab> web
// component; below it a single `content_slot` data-slot-id region holds the
// active tab's panel content (the SlotManager swaps it), or - for a tab with
// `content_template_id` - an instance of that template rendered locally.
// Active tab follows the `active_id` BindRef; when it is bound to a
// client-owned path (`__ui`), selecting a tab writes it there with a local
// SetState, so switching tabs needs no round trip. Selecting a tab also
// dispatches the SDK `select` event with { item_id }. Distinct from NavTabs
// (0x010C): NavTabs is page-level routing, Tabs swaps in-panel content.
//
// Both update in place on a re-pushed fragment: the slot regions (and the
// content the SlotManager put in them) survive.
//
// Spec ref: `tentaflow-sdk-spec/src/protocol/ui/layout/nav.rs`.
// =============================================================================

import {
  registerComponentRenderer,
  lookupComponentRenderer,
  registerComponentUpdater,
  lookupComponentUpdater,
  createCleanupScope,
  localBindPath,
  localSetState,
  jsonKey,
} from './component-renderer.js';
import {
  resolveBindRef,
  subscribeBindRef,
} from './bind-resolver.js';
import { parseInlineBadge } from './form-radio-groups-renderer.js';
import { checkLimits, DisplayError } from './ui-limits.js';
import { defer, onRollback } from './apply-transaction.js';
import { plannedSubscriber } from './display-guard.js';
import { safeIconName } from '../components/icon-name.js';

// =============================================================================
// Shared validators (mirror Rust unknown_field / typed decoders)
// =============================================================================

const TABS_VARIANTS = new Set(['default', 'pills', 'underlined', 'boxed']);
const DENSITIES = new Set(['compact', 'default', 'comfortable']);

// SDK TabsVariant → tf-tabs variant names.
const TABS_VARIANT_MAP = {
  'default': 'solid',
  'pills': 'soft',
  'underlined': 'underline',
  'boxed': 'solid',
};

function requireEnum(value, set, ctx) {
  if (typeof value !== 'string' || !set.has(value)) {
    throw new TypeError(
      `${ctx}: expected one of ${[...set].join('/')}, got ${JSON.stringify(value)}`
    );
  }
  return value;
}

function requireBool(value, ctx) {
  if (typeof value !== 'boolean') {
    throw new TypeError(`${ctx}: expected boolean, got ${typeof value}`);
  }
  return value;
}

function requireString(value, ctx) {
  if (typeof value !== 'string') {
    throw new TypeError(`${ctx}: expected string, got ${typeof value}`);
  }
  return value;
}

function requireArray(value, ctx) {
  if (!Array.isArray(value)) {
    throw new TypeError(`${ctx}: expected Array, got ${typeof value}`);
  }
  return value;
}

/// Reject any FieldMap key not in `allowedKeys`. Mirror of Rust
/// `unknown_field(...)` - an addon sending an unknown field MUST error rather
/// than have it silently ignored.
function assertOnlyKnownFields(fields, allowedKeys, componentName) {
  for (const [k] of fields) {
    if (!allowedKeys.has(k)) {
      throw new TypeError(
        `${componentName}: unknown field key ${k} (allowed: ${[...allowedKeys].join(',')})`
      );
    }
  }
}

/// IconRef → sprite name string (only `named` icons map to a sprite name;
/// `asset` icons have no sprite name so the row renders text-only).
function iconRefName(iconRaw) {
  if (iconRaw == null) return null;
  if (typeof iconRaw === 'string') return iconRaw;
  if (typeof iconRaw === 'object' && iconRaw.kind === 'named') {
    return typeof iconRaw.name === 'string' ? iconRaw.name : null;
  }
  return null;
}

/// InlineBadge (a FieldMap, like every inline struct) → the BindRef it shows:
/// count, else label; null when there is no badge or it shows nothing.
function badgeSource(badgeRaw, ctx) {
  if (badgeRaw == null) return null;
  const badge = parseInlineBadge(badgeRaw, ctx);
  const bind = badge.count ?? badge.label;
  return bind == null ? null : { bind };
}

/// Resolve a badgeSource() result to its current display string (or null).
function badgeDisplay(src, store) {
  if (src == null) return null;
  const v = resolveBindRef(src.bind, store);
  return v == null ? null : String(v);
}

function iconSvg(name) {
  // Sprite reference identical to tf-tab's icon markup (#i-<name>); the caller
  // passes a sprite id from safeIconName.
  const svg = document.createElementNS('http://www.w3.org/2000/svg', 'svg');
  svg.setAttribute('width', '16');
  svg.setAttribute('height', '16');
  svg.setAttribute('fill', 'none');
  svg.setAttribute('stroke', 'currentColor');
  svg.setAttribute('stroke-width', '2');
  svg.setAttribute('stroke-linecap', 'round');
  svg.setAttribute('stroke-linejoin', 'round');
  svg.setAttribute('aria-hidden', 'true');
  svg.classList.add('tf-sidebar__icon');
  const use = document.createElementNS('http://www.w3.org/2000/svg', 'use');
  use.setAttribute('href', `#i-${name}`);
  svg.appendChild(use);
  return svg;
}

// =============================================================================
// Sidebar (0x010A)
// =============================================================================

export const SIDEBAR_TAG = 0x010A;
const SIDEBAR_FIELD_KEYS = new Set([0, 1, 2, 3]);
// SidebarItem: 0=id, 1=icon, 2=label, 3=badge, 4=active_path, 5=action_id,
//              6=local_action, 7=children.
const SIDEBAR_ITEM_KEYS = new Set([0, 1, 2, 3, 4, 5, 6, 7]);

function parseSidebar(component, ctx) {
  assertOnlyKnownFields(component.fields, SIDEBAR_FIELD_KEYS, 'Sidebar');
  const headerSlotRaw = ctx.readField(component.fields, 0);
  const headerSlot = headerSlotRaw == null
    ? null : requireString(headerSlotRaw, 'Sidebar.header_slot');
  const itemsRaw = ctx.readField(component.fields, 1);
  const items = itemsRaw === undefined ? [] : requireArray(itemsRaw, 'Sidebar.items');
  const footerSlotRaw = ctx.readField(component.fields, 2);
  const footerSlot = footerSlotRaw == null
    ? null : requireString(footerSlotRaw, 'Sidebar.footer_slot');
  checkLimits('Sidebar', { header_slot: headerSlot, footer_slot: footerSlot, items });
  const collapsedBind = ctx.readField(component.fields, 3) ?? null;
  return { headerSlot, items, footerSlot, collapsedBind };
}

// Sidebar / Tabs element -> controller ({ update(component) -> bool }).
const CONTROLLERS = new WeakMap();

function renderSidebar(component, ctx) {
  let cfg = parseSidebar(component, ctx);

  const root = document.createElement('nav');
  root.classList.add('tf-sidebar');

  if (cfg.headerSlot != null) {
    const header = document.createElement('div');
    header.classList.add('tf-sidebar__header');
    header.setAttribute('data-slot-id', cfg.headerSlot);
    root.appendChild(header);
  }

  const list = document.createElement('ul');
  list.classList.add('tf-sidebar__nav');
  root.appendChild(list);

  if (cfg.footerSlot != null) {
    const footer = document.createElement('div');
    footer.classList.add('tf-sidebar__footer');
    footer.setAttribute('data-slot-id', cfg.footerSlot);
    root.appendChild(footer);
  }

  // Items and the collapsed binding are rebuilt on update; the slot regions
  // are not, so their content survives.
  const itemsScope = createCleanupScope();
  const itemCtx = { ...ctx, registerCleanup: (fn) => itemsScope.add(fn) };
  const buildItems = () => {
    itemsScope.dispose();
    const rows = cfg.items.map((item, i) =>
      renderSidebarItem(item, `Sidebar.items[${i}]`, itemCtx, false, root));
    list.replaceChildren(...rows);
  };
  const collapsedScope = createCleanupScope();
  const bindCollapsed = () => {
    collapsedScope.dispose();
    if (cfg.collapsedBind == null) {
      root.classList.remove('tf-sidebar--collapsed');
      return;
    }
    // collapsed BindRef → bool toggles the --collapsed modifier reactively.
    const applyCollapsed = () => {
      const v = resolveBindRef(cfg.collapsedBind, ctx.store);
      root.classList.toggle('tf-sidebar--collapsed', v === true);
    };
    applyCollapsed();
    collapsedScope.add(subscribeBindRef(cfg.collapsedBind, ctx.store, applyCollapsed));
  };
  buildItems();
  bindCollapsed();
  ctx.registerCleanup(() => {
    itemsScope.dispose();
    collapsedScope.dispose();
  });

  CONTROLLERS.set(root, {
    update(next) {
      const nextCfg = parseSidebar(next, ctx);
      if (nextCfg.headerSlot !== cfg.headerSlot || nextCfg.footerSlot !== cfg.footerSlot) {
        return false;
      }
      const prev = cfg;
      cfg = nextCfg;
      if (jsonKey(prev.items) !== jsonKey(cfg.items)) buildItems();
      if (jsonKey(prev.collapsedBind) !== jsonKey(cfg.collapsedBind)) bindCollapsed();
      return true;
    },
  });
  return root;
}

function renderSidebarItem(item, path, ctx, isNested, root) {
  if (!Array.isArray(item)) {
    throw new TypeError(`${path}: SidebarItem must be a FieldMap`);
  }
  assertOnlyKnownFields(item, SIDEBAR_ITEM_KEYS, `${path} (SidebarItem)`);

  const id = requireString(ctx.readField(item, 0), `${path}.id`);
  checkLimits('SidebarItem', { id }, path);

  const labelBind = ctx.readField(item, 2);
  if (labelBind == null) {
    throw new TypeError(`${path}.label must be BindRef`);
  }
  const iconRaw = ctx.readField(item, 1) ?? null;
  const badgeRaw = ctx.readField(item, 3) ?? null;
  const activePath = ctx.readField(item, 4) ?? null;
  if (activePath != null && !Array.isArray(activePath)) {
    throw new TypeError(`${path}.active_path: expected StatePath (Array<PathSegment>)`);
  }
  const actionId = ctx.readField(item, 5) ?? null;
  if (actionId != null) requireString(actionId, `${path}.action_id`);
  const localAction = ctx.readField(item, 6) ?? null;
  // §1.5: action_id and local_action are mutually exclusive.
  if (actionId != null && localAction != null) {
    throw new TypeError(`${path}: action_id and local_action are mutually exclusive`);
  }
  const childrenRaw = ctx.readField(item, 7) ?? null;
  if (childrenRaw != null && !Array.isArray(childrenRaw)) {
    throw new TypeError(`${path}.children: expected Array<SidebarItem>`);
  }
  // The catalog allows one level of nesting; Core does not check it.
  if (isNested && childrenRaw != null && childrenRaw.length > 0) {
    throw new DisplayError(`${path}.children: nested items may not have their own children`);
  }

  const li = document.createElement('li');
  li.classList.add('tf-sidebar__item');

  const link = document.createElement('button');
  link.type = 'button';
  link.classList.add('tf-sidebar__link');
  link.dataset.itemId = id;

  const iconName = safeIconName(iconRefName(iconRaw));
  if (iconName) link.appendChild(iconSvg(iconName));

  const labelEl = document.createElement('span');
  labelEl.classList.add('tf-sidebar__label');
  const applyLabel = () => {
    const v = resolveBindRef(labelBind, ctx.store);
    labelEl.textContent = v == null ? '' : String(v);
  };
  applyLabel();
  ctx.registerCleanup(subscribeBindRef(labelBind, ctx.store, applyLabel));
  link.appendChild(labelEl);

  // InlineBadge count/label is a BindRef - subscribe so a store update to the
  // bound value updates the visible badge (mirrors the reactive label binding).
  const badgeSrc = badgeSource(badgeRaw, `${path}.badge`);
  if (badgeSrc != null) {
    const badgeEl = document.createElement('span');
    badgeEl.classList.add('tf-sidebar__badge');
    const applyBadge = () => {
      const text = badgeDisplay(badgeSrc, ctx.store);
      badgeEl.textContent = text == null ? '' : text;
      badgeEl.hidden = text == null;
    };
    applyBadge();
    link.appendChild(badgeEl);
    ctx.registerCleanup(subscribeBindRef(badgeSrc.bind, ctx.store, applyBadge));
  }

  // active_path → bool drives the active state (and aria-current) reactively.
  if (activePath != null) {
    const applyActive = () => {
      const active = ctx.store.read(activePath) === true;
      link.classList.toggle('is-active', active);
      if (active) link.setAttribute('aria-current', 'page');
      else link.removeAttribute('aria-current');
    };
    applyActive();
    ctx.registerCleanup(ctx.store.subscribe(activePath, applyActive));
  }

  // Selecting a row re-dispatches the SDK `select` event on the renderer root -
  // ComponentRenderer installs the addon's `select` handler on the root element,
  // so a non-bubbling event must originate there. __tfReemit keeps it idempotent.
  const onClick = (e) => {
    if (e.__tfReemit) return;
    e.stopImmediatePropagation();
    if (localAction != null) {
      ctx.runLocal({ kind: 'local', action: localAction }, { item_id: id });
    }
    const ce = new (globalThis.CustomEvent || globalThis.Event)('select', {
      bubbles: false,
      detail: { item_id: id, action_id: actionId },
    });
    ce.__tfReemit = true;
    root.dispatchEvent(ce);
  };
  link.addEventListener('click', onClick);
  ctx.registerCleanup(() => link.removeEventListener('click', onClick));

  li.appendChild(link);

  if (childrenRaw != null && childrenRaw.length > 0) {
    const sub = document.createElement('ul');
    sub.classList.add('tf-sidebar__sub');
    for (let i = 0; i < childrenRaw.length; i++) {
      sub.appendChild(
        renderSidebarItem(childrenRaw[i], `${path}.children[${i}]`, ctx, true, root)
      );
    }
    li.appendChild(sub);
  }

  return li;
}

// =============================================================================
// Tabs (0x010B) - tab strip via <tf-tabs> + content_slot region
// =============================================================================

export const TABS_TAG = 0x010B;
const TABS_FIELD_KEYS = new Set([0, 1, 2, 3, 4]);
// TabItem: 0=id, 1=label, 2=icon, 3=badge, 4=locked, 5=content_template_id.
const TAB_ITEM_KEYS = new Set([0, 1, 2, 3, 4, 5]);

function parseTabs(component, ctx) {
  assertOnlyKnownFields(component.fields, TABS_FIELD_KEYS, 'Tabs');
  const variant = requireEnum(
    ctx.readField(component.fields, 0), TABS_VARIANTS, 'Tabs.variant'
  );
  const itemsRaw = ctx.readField(component.fields, 1);
  const rawItems = itemsRaw === undefined ? [] : requireArray(itemsRaw, 'Tabs.items');
  const activeIdBind = ctx.readField(component.fields, 2);
  if (activeIdBind == null) {
    throw new TypeError('Tabs.active_id must be BindRef');
  }
  const contentSlot = requireString(ctx.readField(component.fields, 3), 'Tabs.content_slot');
  const density = requireEnum(
    ctx.readField(component.fields, 4), DENSITIES, 'Tabs.density'
  );
  checkLimits('Tabs', { content_slot: contentSlot, items: rawItems });
  const items = rawItems.map((item, i) => {
    if (!Array.isArray(item)) {
      throw new TypeError(`Tabs.items[${i}]: TabItem must be a FieldMap`);
    }
    assertOnlyKnownFields(item, TAB_ITEM_KEYS, `Tabs.items[${i}] (TabItem)`);
    const id = requireString(ctx.readField(item, 0), `Tabs.items[${i}].id`);
    checkLimits('TabItem', { id }, `Tabs.items[${i}]`);
    const labelBind = ctx.readField(item, 1);
    if (labelBind == null) {
      throw new TypeError(`Tabs.items[${i}].label must be BindRef`);
    }
    const templateId = ctx.readField(item, 5) ?? null;
    if (templateId != null) {
      requireString(templateId, `Tabs.items[${i}].content_template_id`);
      if (!ctx.templates.has(templateId)) {
        throw new TypeError(`Tabs.items[${i}].content_template_id: unknown template '${templateId}'`);
      }
    }
    return {
      id,
      index: i,
      labelBind,
      locked: requireBool(ctx.readField(item, 4) ?? false, `Tabs.items[${i}].locked`),
      iconName: iconRefName(ctx.readField(item, 2) ?? null),
      badgeSrc: badgeSource(ctx.readField(item, 3) ?? null, `Tabs.items[${i}].badge`),
      templateId,
    };
  });
  return { variant, rawItems, items, activeIdBind, contentSlot, density };
}

function renderTabs(component, ctx) {
  let cfg = parseTabs(component, ctx);

  const root = document.createElement('div');
  root.classList.add('tf-tabs-container');

  const tfTabs = document.createElement('tf-tabs');
  root.appendChild(tfTabs);

  // A tab with `content_template_id` shows a template instance rendered on
  // the client; one instance per tab is kept while the tab exists, so going
  // back to a tab finds its scroll position and inputs as they were.
  const templatePane = document.createElement('div');
  templatePane.classList.add('tf-tabs-content', 'tf-tabs-content--template');
  templatePane.hidden = true;
  root.appendChild(templatePane);

  // Every other tab's panel content lives in a single content slot the
  // SlotManager fills/swaps as the addon pushes SlotContent for it. Its
  // `hidden` attribute is SlotShow/SlotHide's; a template tab sets it aside
  // with a class instead.
  const content = document.createElement('div');
  content.classList.add('tf-tabs-content');
  content.setAttribute('data-slot-id', cfg.contentSlot);
  root.appendChild(content);

  // tab id -> { templateId, instance }
  const instances = new Map();
  // Inside a commit the instances change at the member's place (later
  // members find their slots) and the DOM when the commit holds.
  const dropInstance = (id) => {
    const entry = instances.get(id);
    if (!entry) return;
    instances.delete(id);
    onRollback(() => instances.set(id, entry));
    ctx.releaseSlots(entry.instance.element);
    defer(() => {
      entry.instance.destroy();
      entry.instance.element.remove();
    });
  };

  const showContentFor = (activeId) => {
    const tab = cfg.items.find((t) => t.id === activeId) || null;
    if (!tab || tab.templateId == null) {
      const shown = [...instances.values()];
      defer(() => {
        for (const { instance } of shown) instance.element.hidden = true;
        templatePane.hidden = true;
        content.classList.remove('tf-tabs-content--off');
      });
      return;
    }
    let entry = instances.get(tab.id);
    if (entry && entry.templateId !== tab.templateId) {
      dropInstance(tab.id);
      entry = null;
    }
    if (!entry) {
      const made = {
        templateId: tab.templateId,
        instance: ctx.renderTemplate(tab.templateId, { id: tab.id, index: tab.index }),
      };
      instances.set(tab.id, made);
      onRollback(() => {
        instances.delete(tab.id);
        made.instance.destroy();
      });
      ctx.adoptSlots(made.instance.element, templatePane);
      defer(() => templatePane.appendChild(made.instance.element));
    }
    const shown = [...instances];
    defer(() => {
      for (const [id, other] of shown) other.instance.element.hidden = id !== tab.id;
      templatePane.hidden = false;
      content.classList.add('tf-tabs-content--off');
    });
  };

  const tabsScope = createCleanupScope();
  const tabCtx = { ...ctx, registerCleanup: (fn) => tabsScope.add(fn) };
  // The items the strip shows now, and the tab it marks active ('' for
  // none: tf-tabs would otherwise mark its first tab).
  let builtItems = null;
  let markedActive = null;
  const markActive = (activeId) => {
    markedActive = activeId;
    tfTabs.value = activeId;
  };
  // Only the strip: the template instances follow the configuration where
  // it changes (`plan`), never here.
  const buildStrip = (c) => {
    builtItems = c.rawItems;
    tabsScope.dispose();
    const tabs = c.items.map((item) => renderTab(item, tabCtx));
    // Once connected, tf-tabs owns its children (viewport, scroller, chevrons):
    // only the tf-tab elements are swapped, and a tab connected onto the host
    // is adopted into the scroller in append order.
    for (const old of tfTabs.querySelectorAll('tf-tab')) old.remove();
    for (const tab of tabs) tfTabs.appendChild(tab);
    if (markedActive !== null) tfTabs.value = markedActive;
  };

  const activeScope = createCleanupScope();
  // Client view state (`__ui`) starts out empty: until something is written
  // there the first enabled tab is the active one, so the strip and the
  // content never show "nothing selected".
  const activeIdOf = (c) => {
    const raw = resolveBindRef(c.activeIdBind, ctx.store);
    const activeId = raw == null ? null : String(raw);
    if (localBindPath(c.activeIdBind) && !c.items.some((t) => t.id === activeId)) {
      const first = c.items.find((t) => !t.locked);
      return first ? first.id : null;
    }
    return activeId;
  };
  // A tab that does not resolve to one of the items is shown as none, in
  // the strip as in the content.
  const applyActive = () => {
    const activeId = activeIdOf(cfg);
    const marked = cfg.items.some((t) => t.id === activeId) ? activeId : '';
    defer(() => markActive(marked));
    showContentFor(activeId);
  };
  const subscribeActive = () => {
    activeScope.add(subscribeBindRef(cfg.activeIdBind, ctx.store, plannedSubscriber(applyActive)));
  };
  const bindActive = () => {
    activeScope.dispose();
    applyActive();
    subscribeActive();
  };

  const applyLook = (c) => {
    tfTabs.setAttribute('variant', TABS_VARIANT_MAP[c.variant] || 'solid');
    for (const d of DENSITIES) {
      root.classList.toggle(`tf-tabs-container--density-${d}`, d === c.density);
    }
  };

  applyLook(cfg);
  buildStrip(cfg);
  bindActive();
  ctx.registerCleanup(() => {
    tabsScope.dispose();
    activeScope.dispose();
    for (const { instance } of instances.values()) {
      ctx.releaseSlots(instance.element);
      instance.destroy();
    }
    instances.clear();
  });

  // tf-tabs emits `change` { value } - convert to the SDK `select` { item_id }.
  // ComponentRenderer installs the addon's `select` handler on the renderer root
  // (the returned container), so the non-bubbling event must be dispatched there,
  // not on the nested tf-tabs. __tfReemit keeps the conversion idempotent.
  const onChange = (e) => {
    if (e.__tfReemit) return;
    const selectedId = e.detail && e.detail.value;
    if (!selectedId) return;
    e.stopImmediatePropagation();
    // View state on a client-owned path is written locally: the strip, the
    // content and anything else bound to it switch without a round trip.
    const localPath = localBindPath(cfg.activeIdBind);
    if (localPath) {
      ctx.runLocal(localSetState(localPath, selectedId), { item_id: selectedId });
    } else {
      showContentFor(selectedId);
    }
    const ce = new (globalThis.CustomEvent || globalThis.Event)('select', {
      bubbles: false,
      detail: { item_id: selectedId },
    });
    ce.__tfReemit = true;
    root.dispatchEvent(ce);
  };
  tfTabs.addEventListener('change', onChange);
  ctx.registerCleanup(() => tfTabs.removeEventListener('change', onChange));

  // next component -> the configuration its plan fixed. Every update has
  // its own: two updates of one Batch never share or overwrite a plan.
  const plans = new WeakMap();
  const controller = {
    // Inside a commit, at the member that sends `next`: the configuration,
    // the template instances and the active binding follow `next` from here
    // on, so later members of the Batch move the Tabs and find its
    // template's slots. A rollback puts all three back.
    plan(next) {
      const nextCfg = parseTabs(next, ctx);
      if (nextCfg.contentSlot !== cfg.contentSlot) return;
      const prev = cfg;
      cfg = nextCfg;
      plans.set(next, nextCfg);
      onRollback(() => {
        cfg = prev;
        plans.delete(next);
        activeScope.dispose();
        subscribeActive();
      });
      const live = new Map(cfg.items.map((t) => [t.id, t.templateId]));
      // An instance a component of which degraded (its root or anything in
      // it) is made anew where its tab shows.
      for (const [id, entry] of [...instances]) {
        if (live.get(id) !== entry.templateId || ctx.degradedWithin(entry.instance.element)) dropInstance(id);
      }
      bindActive();
    },
    // Draws what the plan of `next` fixed: the strip and the look. An update
    // nothing planned (a trial on a copy) plans first, where it stands.
    update(next) {
      if (!plans.has(next)) controller.plan(next);
      const own = plans.get(next);
      if (own === undefined) return false;
      plans.delete(next);
      applyLook(own);
      if (jsonKey(builtItems) !== jsonKey(own.rawItems)) buildStrip(own);
      return true;
    },
  };
  CONTROLLERS.set(root, controller);
  return root;
}

function renderTab(item, ctx) {
  const tfTab = document.createElement('tf-tab');
  tfTab.id = item.id;
  if (item.iconName) tfTab.setAttribute('icon', item.iconName);
  if (item.locked) tfTab.setAttribute('disabled', '');
  if (item.templateId != null) tfTab.setAttribute('data-content-template-id', item.templateId);

  const applyLabel = () => {
    const v = resolveBindRef(item.labelBind, ctx.store);
    const text = v == null ? '' : String(v);
    if (tfTab._btn) {
      tfTab._btn._label = text;
      tfTab._update();
    } else {
      tfTab.textContent = text;
    }
  };
  applyLabel();
  ctx.registerCleanup(subscribeBindRef(item.labelBind, ctx.store, applyLabel));

  // InlineBadge count/label is a BindRef - subscribe so a store update to the
  // bound value updates the tab's count attribute reactively.
  if (item.badgeSrc != null) {
    const applyBadge = () => {
      const text = badgeDisplay(item.badgeSrc, ctx.store);
      if (text == null) tfTab.removeAttribute('count');
      else tfTab.setAttribute('count', text);
    };
    applyBadge();
    ctx.registerCleanup(subscribeBindRef(item.badgeSrc.bind, ctx.store, applyBadge));
  }
  return tfTab;
}

function updateController(_prev, next, el) {
  const controller = CONTROLLERS.get(el);
  return controller ? controller.update(next) : false;
}

function updateTabs(prev, next, el) {
  return updateController(prev, next, el);
}
updateTabs.plan = (_prev, next, el) => CONTROLLERS.get(el)?.plan(next);

// =============================================================================
// Registration
// =============================================================================

export function registerLayoutSidebarTabsRenderers() {
  if (!lookupComponentRenderer(SIDEBAR_TAG)) {
    registerComponentRenderer(SIDEBAR_TAG, renderSidebar);
  }
  if (!lookupComponentRenderer(TABS_TAG)) {
    registerComponentRenderer(TABS_TAG, renderTabs);
  }
  if (!lookupComponentUpdater(SIDEBAR_TAG)) registerComponentUpdater(SIDEBAR_TAG, updateController);
  if (!lookupComponentUpdater(TABS_TAG)) registerComponentUpdater(TABS_TAG, updateTabs);
}
