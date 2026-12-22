// =============================================================================
// File: lib/addon-workspace.test.js
// Description: Workspace layout of an addon shell (wrapped in the real
// tf-screen, unwrapped on release), focus mode over a real sidebar shell with
// in-memory storage (collapses, never stores, always restores), and the
// layout lookup from the app list.
// =============================================================================

import '../sdk-runtime/_dom-test-harness.js';
import { test } from 'node:test';
import assert from 'node:assert/strict';

const { createSidebarShell, SIDEBAR_COLLAPSED_KEY, SIDEBAR_COLLAPSED_CLASS } = await import('./sidebar-shell.js');
const {
  createAddonWorkspace,
  WORKSPACE_SCREEN_CLASS,
  WORKSPACE_SHELL_CLASS,
} = await import('./addon-workspace.js');

function memoryStorage(initial = {}) {
  const data = new Map(Object.entries(initial));
  const writes = [];
  return {
    writes,
    getItem: (k) => (data.has(k) ? data.get(k) : null),
    setItem: (k, v) => { writes.push([k, v]); data.set(k, String(v)); },
  };
}

// The dashboard as addon-app.js leaves it: a shell as the only child of #main.
function setup(stored = '0') {
  document.body.innerHTML = `
    <div class="app">
      <aside id="app-sidebar"></aside>
      <main class="main" id="main"><div class="addon-app-shell" data-addon="notes" data-panel="main"></div></main>
    </div>`;
  const storage = memoryStorage({ [SIDEBAR_COLLAPSED_KEY]: stored });
  const sidebar = createSidebarShell(storage);
  const app = document.querySelector('.app');
  sidebar.attach(app, null);
  const ws = createAddonWorkspace({ sidebar, waitMs: 50 });
  return {
    ws,
    sidebar,
    storage,
    app,
    main: document.getElementById('main'),
    shell: document.querySelector('.addon-app-shell'),
  };
}

const tick = () => new Promise((resolve) => setTimeout(resolve, 0));

test('workspace wraps the shell in a tf-screen body and release puts it back', () => {
  const { ws, main, shell } = setup();
  const release = ws.applyWorkspaceLayout(shell, 'workspace');

  const screen = main.firstElementChild;
  assert.equal(screen.tagName.toLowerCase(), 'tf-screen');
  assert.equal(screen.classList.contains(WORKSPACE_SCREEN_CLASS), true);
  assert.equal(main.children.length, 1);
  assert.equal(shell.parentElement, screen.querySelector('.tf-screen-body'));
  assert.equal(shell.classList.contains(WORKSPACE_SHELL_CLASS), true);
  assert.equal(shell.dataset.layout, 'workspace');
  // addon-app.js finds its shell with this exact query.
  assert.equal(main.querySelector('.addon-app-shell'), shell);

  release();
  assert.equal(main.firstElementChild, shell);
  assert.equal(main.querySelector('tf-screen'), null);
  assert.equal(shell.classList.contains(WORKSPACE_SHELL_CLASS), false);
  assert.equal(shell.dataset.layout, undefined);
  release(); // idempotent
  assert.equal(main.firstElementChild, shell);
});

test('focus mode collapses the sidebar without storing and release restores an expanded choice', () => {
  const { ws, sidebar, storage, app, shell } = setup('0');
  assert.equal(ws.setFocusMode(true), false, 'no applied shell: focus is refused');
  assert.equal(app.classList.contains(SIDEBAR_COLLAPSED_CLASS), false);

  const release = ws.applyWorkspaceLayout(shell, 'workspace');
  assert.equal(ws.setFocusMode(true), true);
  assert.equal(ws.isFocusMode(), true);
  assert.equal(app.classList.contains(SIDEBAR_COLLAPSED_CLASS), true);
  assert.equal(sidebar.isPreferenceCollapsed(), false);

  release();
  assert.equal(ws.isFocusMode(), false);
  assert.equal(app.classList.contains(SIDEBAR_COLLAPSED_CLASS), false);
  assert.equal(sidebar.hasOverride(), false);
  assert.equal(storage.writes.length, 0);
});

test('another screen replacing #main releases the layout and the focus by itself', async () => {
  const { ws, sidebar, app, main, shell } = setup('0');
  ws.applyWorkspaceLayout(shell, 'workspace');
  ws.setFocusMode(true);
  assert.equal(app.classList.contains(SIDEBAR_COLLAPSED_CLASS), true);

  main.innerHTML = '<div class="flows-screen"></div>';
  await tick();
  assert.equal(ws.isFocusMode(), false);
  assert.equal(sidebar.hasOverride(), false);
  assert.equal(app.classList.contains(SIDEBAR_COLLAPSED_CLASS), false);
  assert.equal(ws.setFocusMode(true), false, 'nothing applied any more');
});

test('applying a new shell releases the previous one, focus does not carry over', () => {
  const { ws, app, main, shell } = setup('0');
  ws.applyWorkspaceLayout(shell, 'workspace');
  ws.setFocusMode(true);

  main.innerHTML = '<div class="addon-app-shell" data-addon="showcase"></div>';
  const next = main.querySelector('.addon-app-shell');
  ws.applyWorkspaceLayout(next, 'workspace');
  assert.equal(ws.isFocusMode(), false);
  assert.equal(app.classList.contains(SIDEBAR_COLLAPSED_CLASS), false);
  assert.equal(main.querySelector('.addon-app-shell'), next);
});

test('a user click on the toggle ends focus and tells the panel', () => {
  const { ws, sidebar, storage, app, shell } = setup('0');
  const changes = [];
  ws.applyWorkspaceLayout(shell, 'workspace', { onFocusModeChange: (on) => changes.push(on) });
  ws.setFocusMode(true);

  sidebar.toggle();
  assert.equal(ws.isFocusMode(), false);
  assert.deepEqual(changes, [false]);
  assert.equal(app.classList.contains(SIDEBAR_COLLAPSED_CLASS), false);
  assert.deepEqual(storage.writes, [[SIDEBAR_COLLAPSED_KEY, '0']]);

  // The panel's own focus changes are not echoed back to it.
  ws.setFocusMode(true);
  ws.setFocusMode(false);
  assert.deepEqual(changes, [false]);
});

test('the app list decides the layout; the route hint only when the list does not know the addon', async () => {
  const { ws } = setup();
  let resolveList;
  ws.trackAppList(new Promise((resolve) => { resolveList = resolve; }));
  const pending = ws.resolveAppLayout({ addonId: 'notes', layout: 'default' });
  resolveList([
    { addonId: 'notes', kind: 'wasm', target: 'main', layout: 'workspace' },
    { addonId: 'contacts', kind: 'wasm', target: 'main' },
    { addonId: 'tentanas', kind: 'native', target: 'tentanas', layout: 'workspace' },
  ]);
  assert.equal(await pending, 'workspace', 'waits for the list on reload');
  assert.equal(ws.appLayoutFor('contacts'), 'default');
  assert.equal(ws.appLayoutFor('tentanas'), undefined, 'native apps have no addon shell');
  assert.equal(await ws.resolveAppLayout({ addonId: 'contacts', layout: 'workspace' }), 'default');
  assert.equal(await ws.resolveAppLayout({ addonId: 'other', layout: 'workspace' }), 'workspace');
  assert.equal(await ws.resolveAppLayout({ addonId: 'other', layout: 'bogus' }), 'default');
});

test('a failed or stalled app list falls back to the route hint', async () => {
  const { ws } = setup();
  ws.trackAppList(Promise.reject(new Error('offline')));
  assert.equal(await ws.resolveAppLayout({ addonId: 'notes', layout: 'workspace' }), 'workspace');

  ws.trackAppList(new Promise(() => {}));
  const started = Date.now();
  assert.equal(await ws.resolveAppLayout({ addonId: 'notes' }), 'default');
  assert.ok(Date.now() - started < 1000, 'bounded wait');
});
