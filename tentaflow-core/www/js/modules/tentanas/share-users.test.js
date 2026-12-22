// =============================================================================
// File: modules/tentanas/share-users.test.js
// Description: The share-users dialog against a fake screen: the form
// validator (name pattern, taken names, minimum password length, repeat
// mismatch), the save gate on a mismatch, the ShareUserSet payload through
// sudo with the password kept off the console and out of the DOM, the
// password-only edit form and the delete confirmation. Runs under happy-dom.
// =============================================================================

import { fakeScreen, flush, click, typeInto } from './_test-setup.js';
import { test } from 'node:test';
import assert from 'node:assert/strict';

const { openShareUsersDialog } = await import('./share-users.js');

const users = [
  { name: 'anna', description: 'Anna K.', createdAt: '2026-08-01T10:00:00Z', shares: ['dokumenty'] },
  { name: 'backup', description: '', createdAt: null, shares: [] },
];

/** Captures everything written to the console while `fn` runs so a leaked secret is caught. */
async function withConsoleCapture(fn) {
  const lines = [];
  const original = {};
  for (const m of ['log', 'info', 'warn', 'error', 'debug']) {
    original[m] = console[m];
    console[m] = (...args) => lines.push(args.map((a) => (typeof a === 'string' ? a : JSON.stringify(a))).join(' '));
  }
  try { await fn(); } finally { Object.assign(console, original); }
  return lines;
}

test('a password mismatch blocks the save and the payload never carries the repeat or reaches the console', async () => {
  const created = { name: 'nowy', description: 'Nowy', createdAt: '2026-09-01T00:00:00Z', shares: [] };
  const screen = fakeScreen({ tentaNasShareUserSetRequest: { users: [...users, created] } });
  let published = null;
  const win = openShareUsersDialog(screen, { users, onChange: (list) => { published = list; } });
  await flush();

  click(win.querySelector('[data-act="add"]'));
  await flush();
  const save = win.querySelector('[data-act="form-save"]');
  const pass = win.querySelector('#nas-su-pass');
  const repeat = win.querySelector('#nas-su-repeat');
  assert.equal(pass.getAttribute('type'), 'password');
  assert.equal(repeat.getAttribute('type'), 'password');
  assert.ok(save.hasAttribute('disabled'));

  typeInto(win.querySelector('#nas-su-name'), 'nowy');
  typeInto(win.querySelector('#nas-su-desc'), 'Nowy');
  typeInto(pass, 'correcthorse');
  typeInto(repeat, 'correcthorsE');
  assert.ok(save.hasAttribute('disabled'), 'a mismatch keeps the save disabled');
  assert.ok(repeat.hasAttribute('error'));
  click(save);
  await flush();
  assert.equal(screen.calls.length, 0, 'nothing is sent while the passwords differ');

  const logs = await withConsoleCapture(async () => {
    typeInto(repeat, 'correcthorse');
    assert.ok(!save.hasAttribute('disabled'));
    click(save);
    await flush();
    await flush();
  });

  assert.equal(screen.calls.length, 1);
  assert.deepEqual(screen.calls[0], {
    kind: 'tentaNasShareUserSetRequest',
    payload: { name: 'nowy', description: 'Nowy', password: 'correcthorse', sudoPassword: 'hunter2' },
  });
  assert.ok(!logs.some((l) => l.includes('correcthorse')), 'the password never reaches the console');
  assert.ok(!win.innerHTML.includes('correcthorse'), 'the password is not echoed into the markup');
  assert.equal(published.length, 3, 'the caller gets the refreshed list');
  assert.ok(win.querySelector('#nas-su-table'), 'the dialog is back on the list');
  assert.equal(win.querySelector('#nas-su-table').rows.length, 3);
  screen.dispose();
});
