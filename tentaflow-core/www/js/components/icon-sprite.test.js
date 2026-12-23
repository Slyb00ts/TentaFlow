// =============================================================================
// File: components/icon-sprite.test.js - every SDK icon has a page sprite symbol
// Purpose: tf-button, tf-tabs, tf-chip, tf-menu and tf-choice-card draw an
// addon's IconName from the page sprite (`#i-<name>`); a name missing there
// is a blank button, with no error anywhere.
// =============================================================================

import { test } from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { fileURLToPath } from 'node:url';
import { dirname, join } from 'node:path';
import { ICON_NAMES } from '../sdk-runtime/icon-renderer.js';

const www = join(dirname(fileURLToPath(import.meta.url)), '..', '..');
const html = readFileSync(join(www, 'index.html'), 'utf8');
const ids = new Set([...html.matchAll(/<symbol id="i-([a-z0-9-]+)"/g)].map((m) => m[1]));

test('every SDK icon name has a symbol in the page sprite', () => {
  const missing = [...ICON_NAMES].filter((name) => !ids.has(name.replace(/_/g, '-')));
  assert.deepEqual(missing, []);
});

test('every tab of the settings has a symbol in the page sprite', () => {
  const settings = readFileSync(join(www, 'js', 'modules', 'settings.js'), 'utf8');
  const icons = [...settings.matchAll(/<tf-tab [^>]*icon="([a-z0-9-]+)"/g)].map((m) => m[1]);
  assert.ok(icons.length > 0);
  assert.deepEqual(icons.filter((name) => !ids.has(name)), []);
});
