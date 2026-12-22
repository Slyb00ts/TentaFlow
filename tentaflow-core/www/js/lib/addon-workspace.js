// =============================================================================
// File: addon-workspace.js
// Description: Page layout of an addon app shell (`[application] layout` in the
//              manifest, wire `AppEntryWire.layout`) and the addon's focus mode,
//              which collapses the dashboard sidebar without touching the
//              user's stored choice.
// Example:
//   import { applyWorkspaceLayout, resolveAppLayout, setFocusMode } from '/js/lib/addon-workspace.js';
//   const layout = await resolveAppLayout(params);
//   const release = applyWorkspaceLayout(shellEl, layout, { onFocusModeChange });
//   setFocusMode(true);   // e.g. on a write to ["__ui","__focus_mode"]
//   release();            // in the screen's teardown
//
// Contract for modules/addon-app.js:
//   1. `resolveAppLayout({ addonId, layout })` -> Promise<'default'|'workspace'>.
//      The app list app.js fetched is authoritative (a reload gets the layout
//      from it, not from the address bar); while that list is still in flight
//      the call waits for it (at most `APP_LIST_WAIT_MS`). Only an addon the
//      list does not name, or a list that failed, falls back to the route's
//      `layout` hint. Anything unknown becomes 'default'.
//      `appLayoutFor(addonId)` is the synchronous lookup (undefined = unknown).
//   2. `applyWorkspaceLayout(shellEl, layout, options?)` -> release function.
//      Call it right after the `.addon-app-shell` element is placed in #main
//      and BEFORE the panel renders into it (the shell is moved once, into a
//      `tf-screen`, for 'workspace'). The shell stays findable with
//      `#main .addon-app-shell`. 'default' leaves the DOM as it is.
//      Only one shell is applied at a time: applying another shell releases
//      the previous one first. Re-applying the same shell switches its layout.
//      `options.onFocusModeChange(on)` is called when focus mode changes for a
//      reason other than this module's caller - today only a user click on the
//      sidebar toggle, which ends focus (the panel should then clear its
//      `__ui.__focus_mode`). It is never called by `release()`.
//   3. `setFocusMode(on)` collapses (true) or restores (false) the sidebar via
//      `sidebarShell.setOverride`. It acts only while a shell is applied (of
//      any layout) and returns whether it did; it never writes localStorage.
//      `isFocusMode()` reports the current state.
//   4. The release function (also `releaseWorkspaceLayout(shellEl)`) is
//      idempotent: it ends focus mode, restoring the user's own sidebar state,
//      and unwraps the shell when it is still in the document. It also runs by
//      itself when the shell's root leaves #main (another screen replaced the
//      content), so a missed teardown cannot leave the sidebar collapsed.
// =============================================================================

import '/js/components/tf-screen.js';
import { sidebarShell } from '/js/lib/sidebar-shell.js';

export const LAYOUT_DEFAULT = 'default';
export const LAYOUT_WORKSPACE = 'workspace';
const KNOWN_LAYOUTS = new Set([LAYOUT_DEFAULT, LAYOUT_WORKSPACE]);

export const WORKSPACE_SCREEN_CLASS = 'addon-workspace';
export const WORKSPACE_SHELL_CLASS = 'addon-app-shell--workspace';

// Upper bound on waiting for the app list before a panel opens: a stalled
// request must not hold the panel, the route hint then decides.
export const APP_LIST_WAIT_MS = 5000;

export function normalizeLayout(value) {
  return typeof value === 'string' && KNOWN_LAYOUTS.has(value) ? value : LAYOUT_DEFAULT;
}

// Layout of an app entry from `appsListRequest`. The wire field arrives with
// a newer Core; an older one omits it, which means the default layout.
export function entryLayout(entry) {
  return normalizeLayout(entry?.layout ?? LAYOUT_DEFAULT);
}

function mutationObserverClass() {
  return globalThis.MutationObserver ?? globalThis.document?.defaultView?.MutationObserver ?? null;
}

export function createAddonWorkspace({ sidebar = sidebarShell, waitMs = APP_LIST_WAIT_MS } = {}) {
  // addonId -> layout, from the last app list app.js received.
  const appLayouts = new Map();
  let appListPending = null;
  let appListGeneration = 0;

  // The one applied shell: { shell, screen, root, layout, observer, focus,
  // unsubscribeSidebar, onFocusModeChange, released }.
  let active = null;

  function rememberAppList(apps) {
    appLayouts.clear();
    if (!Array.isArray(apps)) return;
    for (const app of apps) {
      // Native apps are Router screens of their own and have no addon shell.
      if (app?.kind === 'native') continue;
      const addonId = String(app?.addonId ?? '');
      if (addonId) appLayouts.set(addonId, entryLayout(app));
    }
  }

  // app.js hands over the in-flight `appsListRequest` so a panel opened on
  // reload can wait for it instead of guessing.
  function trackAppList(promise) {
    const generation = ++appListGeneration;
    const settled = Promise.resolve(promise).then(
      (apps) => {
        if (generation === appListGeneration) rememberAppList(apps);
      },
      () => {
        // The previous list (if any) stays; the caller reports the failure.
      },
    ).finally(() => {
      if (generation === appListGeneration) appListPending = null;
    });
    appListPending = settled;
    return settled;
  }

  function appLayoutFor(addonId) {
    return appLayouts.get(String(addonId ?? ''));
  }

  async function resolveAppLayout(params = {}) {
    const addonId = String(params?.addonId ?? params?.addon_id ?? '');
    let known = appLayoutFor(addonId);
    if (known === undefined && appListPending) {
      let timer = null;
      const timeout = new Promise((resolve) => {
        timer = setTimeout(resolve, waitMs);
      });
      await Promise.race([appListPending, timeout]);
      clearTimeout(timer);
      known = appLayoutFor(addonId);
    }
    return known ?? normalizeLayout(params?.layout);
  }

  function isFocusMode() {
    return !!active?.focus;
  }

  function endFocus(state) {
    state.focus = false;
    state.unsubscribeSidebar?.();
    state.unsubscribeSidebar = null;
  }

  function setFocusMode(on) {
    const state = active;
    if (!state || state.released) return false;
    const next = !!on;
    if (next === state.focus) return true;
    if (next) {
      state.focus = true;
      sidebar.setOverride(true);
      // A user click on the toggle drops the override (sidebar-shell's
      // contract): focus is over and the panel has to hear about it.
      state.unsubscribeSidebar = sidebar.subscribe(() => {
        if (!state.focus || sidebar.hasOverride()) return;
        endFocus(state);
        try {
          state.onFocusModeChange?.(false);
        } catch (err) {
          console.error('[addon-workspace] onFocusModeChange failed:', err);
        }
      });
    } else {
      endFocus(state);
      sidebar.setOverride(null);
    }
    return true;
  }

  function unwrap(state) {
    const { shell, screen } = state;
    shell.classList.remove(WORKSPACE_SHELL_CLASS);
    // A screen already gone from the document (another view replaced it) is
    // left as it is: the shell goes with it.
    if (screen && screen.isConnected) screen.replaceWith(shell);
  }

  function release(state) {
    if (state.released) return;
    state.released = true;
    state.observer?.disconnect();
    if (state.focus) {
      endFocus(state);
      sidebar.setOverride(null);
    }
    unwrap(state);
    delete state.shell.dataset.layout;
    if (active === state) active = null;
  }

  // Runs the release when the root leaves its parent: every other screen
  // replaces #main's children, so a direct-children watch is enough.
  function watchRoot(state) {
    const Observer = mutationObserverClass();
    const parent = state.root.parentNode;
    if (!Observer || !parent) return;
    state.observer = new Observer(() => {
      if (!state.root.isConnected || state.root.parentNode !== parent) release(state);
    });
    state.observer.observe(parent, { childList: true });
  }

  function applyWorkspaceLayout(shellEl, layout, options = {}) {
    if (!shellEl) return () => {};
    const normalized = normalizeLayout(layout);

    if (active && active.shell === shellEl && active.layout === normalized) {
      if (typeof options.onFocusModeChange === 'function') active.onFocusModeChange = options.onFocusModeChange;
      const same = active;
      return () => release(same);
    }

    // Focus survives a layout switch of the same shell; a new shell starts
    // without it.
    const keepFocus = active?.shell === shellEl && active.focus;
    if (active) release(active);

    const state = {
      shell: shellEl,
      screen: null,
      root: shellEl,
      layout: normalized,
      observer: null,
      focus: false,
      unsubscribeSidebar: null,
      onFocusModeChange: typeof options.onFocusModeChange === 'function' ? options.onFocusModeChange : null,
      released: false,
    };

    shellEl.dataset.layout = normalized;
    if (normalized === LAYOUT_WORKSPACE && shellEl.parentNode) {
      // The existing `.main:has(tf-screen)` rule takes #main's padding and
      // scroll away; the shell goes into the screen's body.
      const parent = shellEl.parentNode;
      const next = shellEl.nextSibling;
      const screen = document.createElement('tf-screen');
      screen.className = WORKSPACE_SCREEN_CLASS;
      screen.appendChild(shellEl);
      parent.insertBefore(screen, next);
      if (screen.bodySlot && shellEl.parentNode !== screen.bodySlot) screen.bodySlot.appendChild(shellEl);
      shellEl.classList.add(WORKSPACE_SHELL_CLASS);
      state.screen = screen;
      state.root = screen;
    }

    active = state;
    watchRoot(state);
    if (keepFocus) setFocusMode(true);
    return () => release(state);
  }

  function releaseWorkspaceLayout(shellEl) {
    if (active && (!shellEl || active.shell === shellEl)) release(active);
  }

  return {
    appLayoutFor,
    applyWorkspaceLayout,
    isFocusMode,
    releaseWorkspaceLayout,
    rememberAppList,
    resolveAppLayout,
    setFocusMode,
    trackAppList,
  };
}

const workspace = createAddonWorkspace();

export const appLayoutFor = workspace.appLayoutFor;
export const applyWorkspaceLayout = workspace.applyWorkspaceLayout;
export const isFocusMode = workspace.isFocusMode;
export const releaseWorkspaceLayout = workspace.releaseWorkspaceLayout;
export const rememberAppList = workspace.rememberAppList;
export const resolveAppLayout = workspace.resolveAppLayout;
export const setFocusMode = workspace.setFocusMode;
export const trackAppList = workspace.trackAppList;
