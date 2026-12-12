// =============================================================================
// File: lib/sidebar-shell.test.js
// Description: The collapsible sidebar's state: the user's choice survives a
// reload through storage and a repaint keeps it. The toggle is a real
// tf-button, so the accessible name and expanded state are read from the inner
// <button> a screen reader actually reaches.
// =============================================================================

import '../sdk-runtime/_dom-test-harness.js';
import { test } from 'node:test';
import assert from 'node:assert/strict';

await import('/js/components/tf-button.js');
await import('/js/components/tf-tooltip.js');
const { createSidebarShell, SIDEBAR_COLLAPSED_KEY, SIDEBAR_COLLAPSED_CLASS } = await import('./sidebar-shell.js');

function memoryStorage(initial = {}) {
  const data = new Map(Object.entries(initial));
  const writes = [];
  return {
    writes,
    getItem: (k) => (data.has(k) ? data.get(k) : null),
    setItem: (k, v) => { writes.push([k, v]); data.set(k, String(v)); },
  };
}

function freshShell() {
  document.body.innerHTML = `
    <div class="app">
      <aside id="app-sidebar"></aside>
      <tf-button id="toggle" variant="ghost" icon="chevron-left" aria-controls="app-sidebar"></tf-button>
    </div>`;
  return {
    app: document.querySelector('.app'),
    toggle: document.getElementById('toggle'),
  };
}

const labelFor = (collapsed) => (collapsed ? 'Expand sidebar' : 'Collapse sidebar');
const inner = (toggle) => toggle.querySelector('button');

test('a repaint hands the rebuilt shell the state with exactly one click listener', () => {
  const shell = createSidebarShell(memoryStorage({ [SIDEBAR_COLLAPSED_KEY]: '1' }));
  const first = freshShell();
  shell.attach(first.app, first.toggle, { labelFor });

  const second = freshShell();
  shell.attach(second.app, second.toggle, { labelFor });
  assert.equal(second.app.classList.contains(SIDEBAR_COLLAPSED_CLASS), true);

  inner(second.toggle).click();
  assert.equal(shell.isCollapsed(), false, 'one click must toggle exactly once');
});

test('storage that throws leaves the sidebar working in memory', () => {
  const broken = {
    getItem() { throw new Error('denied'); },
    setItem() { throw new Error('denied'); },
  };
  const shell = createSidebarShell(broken);
  const { app, toggle } = freshShell();
  shell.attach(app, toggle, { labelFor });
  assert.equal(shell.isCollapsed(), false);
  inner(toggle).click();
  assert.equal(app.classList.contains(SIDEBAR_COLLAPSED_CLASS), true);
});

test('an override forces the visual state, never writes storage, and null restores a stored expanded choice', () => {
  const storage = memoryStorage({ [SIDEBAR_COLLAPSED_KEY]: '0' });
  const shell = createSidebarShell(storage);
  const { app, toggle } = freshShell();
  shell.attach(app, toggle, { labelFor });
  const seen = [];
  shell.subscribe((state) => seen.push(state));

  shell.setOverride(true);
  assert.equal(shell.isCollapsed(), true);
  assert.equal(shell.isPreferenceCollapsed(), false);
  assert.equal(shell.hasOverride(), true);
  assert.equal(app.classList.contains(SIDEBAR_COLLAPSED_CLASS), true);
  assert.equal(inner(toggle).getAttribute('aria-expanded'), 'false');

  shell.setOverride(null);
  assert.equal(shell.isCollapsed(), false);
  assert.equal(shell.hasOverride(), false);
  assert.equal(app.classList.contains(SIDEBAR_COLLAPSED_CLASS), false);
  assert.equal(inner(toggle).getAttribute('aria-expanded'), 'true');

  assert.equal(storage.writes.length, 0, 'an override must not touch storage');
  assert.deepEqual(seen.map((s) => [s.collapsed, s.override]), [[true, true], [false, null]]);
});

test('a toggle click under an override ends it and stores the opposite of what the user saw', () => {
  const storage = memoryStorage({ [SIDEBAR_COLLAPSED_KEY]: '0' });
  const shell = createSidebarShell(storage);
  const { app, toggle } = freshShell();
  shell.attach(app, toggle, { labelFor });
  shell.setOverride(true);

  inner(toggle).click();
  assert.equal(shell.hasOverride(), false);
  assert.equal(shell.isCollapsed(), false);
  assert.equal(app.classList.contains(SIDEBAR_COLLAPSED_CLASS), false);
  assert.deepEqual(storage.writes, [[SIDEBAR_COLLAPSED_KEY, '0']]);

  // The override is gone: a later null changes nothing.
  shell.setOverride(null);
  assert.equal(shell.isCollapsed(), false);
});
