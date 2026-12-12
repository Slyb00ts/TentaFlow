// =============================================================================
// File: sidebar-shell.js
// Description: Collapsed/expanded state of the dashboard's left sidebar. The
//              user's choice persists in localStorage; an addon's focus mode
//              can force a visual state on top of it without storing anything.
// Example:
//   import { sidebarShell } from '/js/lib/sidebar-shell.js';
//   sidebarShell.attach(appEl, toggleEl, { labelFor: (c) => c ? 'Expand' : 'Collapse' });
//   sidebarShell.setOverride(true);  // focus: collapse, preference untouched
//   sidebarShell.setOverride(null);  // back to whatever the user chose
//
// Override contract:
//   - setOverride(true|false) forces the visual state; setOverride(null) drops
//     it. Neither writes storage.
//   - isCollapsed() is the VISUAL state (override when set, else preference);
//     isPreferenceCollapsed() is the stored choice; hasOverride() tells which.
//   - The toggle button while an override is active ends the override and
//     stores the opposite of what the user SEES: a click on a sidebar collapsed
//     by focus mode expands it and remembers "expanded". The user's explicit
//     click always wins over an addon's request.
//   - subscribe(fn) reports every change as { collapsed, preference, override }
//     so the focus-mode owner learns when a click ended its override.
// =============================================================================

export const SIDEBAR_COLLAPSED_KEY = 'tentaflow_sidebar_collapsed';
export const SIDEBAR_COLLAPSED_CLASS = 'sidebar-collapsed';

// Storage can be missing or throw (Safari private mode, a disabled storage
// policy); the sidebar then still toggles, only without memory.
function defaultStorage() {
  try {
    return globalThis.localStorage ?? null;
  } catch {
    return null;
  }
}

export function createSidebarShell(storage = defaultStorage()) {
  let preference = readPreference();
  // null = no override; true/false = forced visual state (never persisted).
  let override = null;
  const listeners = new Set();
  let app = null;
  let toggle = null;
  let labelFor = null;

  function readPreference() {
    try {
      return storage?.getItem(SIDEBAR_COLLAPSED_KEY) === '1';
    } catch {
      return false;
    }
  }

  function writePreference(value) {
    try {
      storage?.setItem(SIDEBAR_COLLAPSED_KEY, value ? '1' : '0');
    } catch {
      // Not persisted; the in-memory preference still drives this session.
    }
  }

  function isCollapsed() {
    return override ?? preference;
  }

  function isPreferenceCollapsed() {
    return preference;
  }

  function hasOverride() {
    return override !== null;
  }

  function notify() {
    const state = { collapsed: isCollapsed(), preference, override };
    for (const fn of [...listeners]) {
      try {
        fn(state);
      } catch (err) {
        console.error('[sidebar-shell] listener failed:', err);
      }
    }
  }

  function apply() {
    const collapsed = isCollapsed();
    app?.classList.toggle(SIDEBAR_COLLAPSED_CLASS, collapsed);
    if (toggle) {
      toggle.setAttribute('aria-expanded', collapsed ? 'false' : 'true');
      toggle.setAttribute('icon', collapsed ? 'chevron-right' : 'chevron-left');
      const label = labelFor ? labelFor(collapsed) : '';
      if (label) {
        toggle.setAttribute('aria-label', label);
        toggle.setAttribute('title', label);
      }
    }
  }

  function onToggleClick() {
    toggleCollapsed();
  }

  // An explicit choice of the user: stored, and it ends any override so the
  // sidebar shows exactly what was chosen.
  function setCollapsed(value) {
    preference = !!value;
    override = null;
    writePreference(preference);
    apply();
    notify();
  }

  // Flips what the user sees, not the stored value: under a focus override the
  // click must visibly do something.
  function toggleCollapsed() {
    setCollapsed(!isCollapsed());
  }

  function setOverride(value) {
    const next = value === null || value === undefined ? null : !!value;
    if (next === override) return;
    override = next;
    apply();
    notify();
  }

  function subscribe(fn) {
    listeners.add(fn);
    return () => listeners.delete(fn);
  }

  // Called after every shell paint: the shell markup is rebuilt on a language
  // switch, so the previous elements are gone and the new ones need the state.
  function attach(appEl, toggleEl, options = {}) {
    toggle?.removeEventListener('click', onToggleClick);
    app = appEl ?? null;
    toggle = toggleEl ?? null;
    labelFor = typeof options.labelFor === 'function' ? options.labelFor : null;
    toggle?.addEventListener('click', onToggleClick);
    apply();
  }

  return {
    attach,
    hasOverride,
    isCollapsed,
    isPreferenceCollapsed,
    setCollapsed,
    setOverride,
    subscribe,
    toggle: toggleCollapsed,
  };
}

export const sidebarShell = createSidebarShell();
