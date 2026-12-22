// =============================================================================
// File: modules/mesh-node-registry.test.js
// Description: The Mesh screen's node-registry strip. Two invariants the screen
// cannot check for itself: the device kinds it offers are exactly the ones
// `sync_nodes.node_kind` accepts (a kind only SQLite knows about would be
// refused after the click), and every label it renders exists in all five
// locales. Plus the operator hint's mapping, which is the one place where the
// device kind is allowed to say anything about authority.
// =============================================================================

import { test } from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { fileURLToPath } from 'node:url';
import { dirname, resolve as pathResolve } from 'node:path';

import { NODE_KINDS } from './mesh-helpers.js';

const here = dirname(fileURLToPath(import.meta.url));
const CORE_ROOT = pathResolve(here, '..', '..', '..');

/// The kinds the database itself accepts, read out of the `sync_nodes` CHECK
/// constraint. Parsed rather than copied: a copy would drift silently, which is
/// the failure this test exists to catch.
function kindsFromSchema() {
  const sql = readFileSync(pathResolve(CORE_ROOT, 'src', 'db', 'migrations.rs'), 'utf8');
  const match = sql.match(/node_kind TEXT NOT NULL DEFAULT 'unknown'\s*\n\s*CHECK\(node_kind IN \(([^)]*)\)\)/);
  assert.ok(match, 'the sync_nodes.node_kind CHECK constraint must be findable in migrations.rs');
  return match[1].split(',').map((s) => s.trim().replace(/^'|'$/g, ''));
}

test('the screen offers exactly the device kinds the schema accepts', () => {
  assert.deepEqual([...NODE_KINDS].sort(), kindsFromSchema().sort());
});
