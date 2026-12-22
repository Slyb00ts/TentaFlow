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

const html = readFileSync(join(dirname(fileURLToPath(import.meta.url)), '..', '..', 'index.html'), 'utf8');

test('every SDK icon name has a symbol in the page sprite', () => {
  const ids = new Set([...html.matchAll(/<symbol id="i-([a-z0-9-]+)"/g)].map((m) => m[1]));
  const missing = [...ICON_NAMES].filter((name) => !ids.has(name.replace(/_/g, '-')));
  assert.deepEqual(missing, []);
});
