// ============ File: app.menu.test.js - Which screens the menu opens for each role ============

import test from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { runInNewContext } from 'node:vm';

const source = readFileSync(new URL('./app.js', import.meta.url), 'utf8');
const menu = source.slice(source.indexOf('const ADMIN_NAV = ['), source.indexOf('// Refusals that speak about the account itself.'));
const holds = (me, right) => me.orgPermissions.includes(right);
const context = { holds, permission: (me, right) => holds(me, `compliance.${right}`), availableSections: () => [] };
runInNewContext(menu, context);

/** The ids in the menu of an account with this role, the hidden ones left out. */
function screens(role, orgPermissions, isAuditor = false) {
  const me = { orgId: 'org', orgPermissions };
  const isAdmin = role === 'admin';
  const sections = context.menuOf(me, { isAdmin, isPowerUser: isAdmin || role === 'power_user', isAuditor });
  return [...sections].flatMap((section) => section.items.filter((it) => !it.visible || it.visible(me)).map((it) => it.id));
}
// As `auth/ready_roles.rs` gives them to the auditor; an administrator has none of these by name.
const AUDITOR = ['org.read', 'audit.read', 'iam.read', 'system.read', 'models.registry.read'];

test('an auditor reaches what they read, and an administrator everything of it', () => {
  const read = ['mesh', 'prompts', 'services', 'models', 'settings', 'users', 'access-keys', 'audit'];
  const auditor = screens('user', AUDITOR, true);
  assert.deepEqual(read.filter((id) => !auditor.includes(id)), []);
  assert.deepEqual(['chat', 'apps-home', 'addons', 'rules'].filter((id) => auditor.includes(id)), []);
  const administrator = screens('admin', ['org.read']);
  assert.deepEqual(read.filter((id) => !administrator.includes(id)), []);
});

test('prompts are for who writes flows, the register of models for who has its right', () => {
  assert.ok(screens('power_user', ['org.read']).includes('prompts'));
  assert.ok(!screens('user', ['org.read']).includes('prompts'));
  assert.ok(!screens('power_user', ['org.read']).includes('models'));
  assert.ok(screens('user', ['org.read', 'models.registry.read']).includes('models'));
});
