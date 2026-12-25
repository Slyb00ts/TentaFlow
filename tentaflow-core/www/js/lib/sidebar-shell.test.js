// =============================================================================
// File: lib/sidebar-shell.test.js
// Description: Whether the menu shows only its pictures: the user's choice
// survives a reload through storage, an app's focus mode does not touch it, and
// the menu is told what to draw after every change.
// =============================================================================

import { test } from 'node:test';
import assert from 'node:assert/strict';

const { createSidebarShell, SIDEBAR_COLLAPSED_KEY } = await import('./sidebar-shell.js');

function memoryStorage(initial = {}) {
  const data = new Map(Object.entries(initial));
  const writes = [];
  return {
    writes,
    getItem: (k) => (data.has(k) ? data.get(k) : null),
    setItem: (k, v) => { writes.push([k, v]); data.set(k, String(v)); },
  };
}

/** The shell of a menu, with everything the menu was told to draw. */
function drawn(storage) {
  const shell = createSidebarShell(storage);
  const draws = [];
  shell.attach((collapsed) => draws.push(collapsed));
  return { shell, draws };
}

test('a menu is drawn as the user left it', () => {
  const { shell, draws } = drawn(memoryStorage({ [SIDEBAR_COLLAPSED_KEY]: '1' }));
  assert.deepEqual(draws, [true]);
  shell.setCollapsed(false);
  assert.deepEqual(draws, [true, false]);
});

test('storage that throws leaves the menu working in memory', () => {
  const { shell, draws } = drawn({
    getItem() { throw new Error('denied'); },
    setItem() { throw new Error('denied'); },
  });
  shell.toggle();
  assert.deepEqual([draws, shell.isCollapsed()], [[false, true], true]);
});

test('an override forces the visual state, never writes storage, and null restores the choice', () => {
  const storage = memoryStorage({ [SIDEBAR_COLLAPSED_KEY]: '0' });
  const { shell, draws } = drawn(storage);
  const seen = [];
  shell.subscribe((state) => seen.push(state));

  shell.setOverride(true);
  assert.deepEqual([shell.isCollapsed(), shell.isPreferenceCollapsed(), shell.hasOverride()], [true, false, true]);
  shell.setOverride(null);
  assert.deepEqual([shell.isCollapsed(), shell.hasOverride()], [false, false]);

  assert.deepEqual(draws, [false, true, false]);
  assert.equal(storage.writes.length, 0, 'an override must not touch storage');
  assert.deepEqual(seen.map((s) => [s.collapsed, s.override]), [[true, true], [false, null]]);
});

test('a click under an override ends it and stores the opposite of what the user saw', () => {
  const storage = memoryStorage({ [SIDEBAR_COLLAPSED_KEY]: '0' });
  const { shell, draws } = drawn(storage);
  shell.setOverride(true);

  shell.toggle();
  assert.deepEqual([shell.hasOverride(), shell.isCollapsed(), draws.at(-1)], [false, false, false]);
  assert.deepEqual(storage.writes, [[SIDEBAR_COLLAPSED_KEY, '0']]);

  // The override is gone: a later null changes nothing.
  shell.setOverride(null);
  assert.equal(shell.isCollapsed(), false);
});
