// ============ File: domain-share-dialog-renderer.test.js - Isolate permission drafts and stale directory replies by panel request ============

import './_dom-test-harness.js';
import assert from 'node:assert/strict';
import test from 'node:test';
import { StateStore } from './state-store.js';
import { ComponentRenderer } from './component-renderer.js';
import { registerShareDialogRenderer } from './domain-share-dialog-renderer.js';

function mount(t) {
  registerShareDialogRenderer();
  const events = [];
  const paths = ['dialog', 'suggestions', 'progress'].map(value => [{ kind: 'key', value }]);
  const fields = paths.map((path, index) => [index, path]);
  const store = new StateStore({ addon_id: 'a', panel_id: 'main', panel_epoch: 1n });
  let revision = 0;
  store.applySnapshot({ entries: [], state_revision: revision, truncated: false });
  const put = (index, value) => store.applyPatch({
    base_revision: revision, new_revision: ++revision,
    ops: [{ path: paths[index], op: { kind: 'set', value } }],
  });
  const engine = new ComponentRenderer({
    store, locale: 'en-US',
    eventDispatcher: { emit: event => events.push([event.event_kind, event.dom_event.detail]) },
  });
  const root = engine.render({
    id: 'share', tag: 0x070C, fields,
    handlers: ['input', 'submit', 'close', 'key_down'].map(kind => [kind, { kind: 'backend', action_id: kind, params: {} }]),
  });
  document.body.append(root);
  t.after(() => { engine.destroy(root); root.remove(); });
  return { root, events, paths, store, put };
}

test('a replaced sharing draft keeps keyboard focus and Escape closes only its current request', async t => {
  const { root, put, events } = mount(t);
  const opener = document.createElement('tf-button');
  document.body.append(opener);
  t.after(() => opener.remove());
  opener.querySelector('button').focus();
  const press = key => {
    const e = new KeyboardEvent('keydown', { key, bubbles: true, cancelable: true });
    document.activeElement.dispatchEvent(e);
    return e.defaultPrevented;
  };
  const model = { requestId: 'draft', mode: 'share', folder: true, direct: [], inherited: [] };
  put(0, model);
  await Promise.resolve();
  const first = root.querySelector('tf-person-picker input');
  assert.ok(document.activeElement === first);
  put(0, { ...model, busy: true });
  press('Escape');
  assert.ok(root.hasAttribute('open'));
  put(0, null);
  await Promise.resolve();
  put(0, { ...model, requestId: 'current' });
  await Promise.resolve();
  const current = root.querySelector('tf-person-picker input');
  assert.ok(!first.isConnected && document.activeElement === current);
  current.value = 'Ada';
  press('Escape');
  assert.ok(root.hasAttribute('open') && current.value === '');
  root.querySelector('.tf-share-actions tf-button button').focus();
  assert.ok(press('Tab'));
  assert.ok(document.activeElement === root.querySelector('.tf-modal-close'));
  current.focus();
  assert.ok(press('Escape'));
  assert.ok(!root.hasAttribute('open'));
  await Promise.resolve();
  assert.ok(document.activeElement === opener.querySelector('button'));
  assert.deepEqual(events, [
    ['input', { requestId: 'current', query: '' }],
    ['close', { requestId: 'current' }],
  ]);
});

test('unavailable projects, inherited permissions and stale replies cannot modify an active sharing draft', t => {
  const { root, events, paths, store, put } = mount(t);

  const member = { kind: 'user', id: 'u', name: 'Dana', access: 'read' };
  const secret = { kind: 'project', id: 'p', name: 'Unrelated project', access: 'write' };
  const model = {
    requestId: 'A', mode: 'share', itemId: 'note_1', title: 'Q3',
    direct: [{ kind: 'org', id: '', access: 'read' }], inherited: [member, secret],
    canOrg: false, canProjects: false,
  };
  put(0, model);
  const picker = root.querySelector('tf-person-picker');
  assert.equal(root.querySelector('.tf-share-remove'), null);
  assert.ok(root.textContent.includes(member.name));
  assert.ok(!root.textContent.includes(secret.name));
  assert.equal(root.querySelector('tf-toggle').checked, true);
  picker.query = 'D';
  picker.dispatchEvent(new CustomEvent('search', { detail: { value: 'D' } }));
  put(1, { requestId: 'A', query: 'Da', items: [member] });
  assert.equal(picker.items.length, 0);
  put(1, { requestId: 'A', query: 'D', items: [member, secret] });
  assert.equal(picker.items.length, 1);
  picker.querySelector('[role=option]').click();
  assert.equal(root.querySelectorAll('.tf-share-remove').length, 1);
  const role = root.querySelector('.tf-share-row tf-select');
  role.dispatchEvent(new CustomEvent('change', { bubbles: true, detail: { value: 'write' } }));
  assert.equal(store.read(paths[0]).direct.length, 1);
  assert.equal(member.access, 'read');
  put(0, { ...model, busy: true });
  put(2, { requestId: 'A', done: 1, total: 3 });
  assert.equal(root.querySelector('.tf-share-row tf-select'), role);
  assert.equal(root.querySelector('tf-progress-bar').getAttribute('aria-valuenow'), '33');
  put(0, { ...model, requestId: 'B', itemId: 'https://other.invalid/', direct: [], inherited: [] });
  assert.equal(root.querySelector('.tf-share-copy'), null);
  assert.equal(root.querySelector('tf-toggle'), null);
  assert.equal(root.querySelector('.tf-share-row'), null);
  put(1, { requestId: 'A', query: '', items: [member] });
  picker.dispatchEvent(new CustomEvent('search', { detail: { value: 'stale' } }));
  assert.deepEqual(root.querySelector('tf-person-picker').items, []);
  assert.deepEqual(events, [['input', { requestId: 'A', query: 'D' }]]);
  const active = { ...model, requestId: 'C', revision: '1', canProjects: true, direct: [], inherited: [] };
  put(0, active);
  const projects = root.querySelector('tf-person-picker');
  const options = { requestId: 'C', query: '', items: [secret] };
  put(1, options);
  assert.equal(projects.items[0].name, secret.name);
  put(1, null);
  assert.equal(projects.items.length, 0);
  put(1, options);
  projects.querySelector('[role=option]').click();
  assert.ok(root.querySelector('.tf-share-row').textContent.includes(secret.name));
  put(0, { ...active, revision: '2' });
  assert.equal(root.querySelector('.tf-share-row'), null);
  put(0, null);
  put(1, options);
  assert.equal(root.querySelector('tf-person-picker'), null);
  assert.equal(root.itemLink, null);
  assert.equal(root.textContent, '');
});
