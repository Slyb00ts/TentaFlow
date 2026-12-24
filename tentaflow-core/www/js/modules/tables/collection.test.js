// ===== File: modules/tables/collection.test.js - the window that changes a collection keeps what it does not change =====

import '../tentabus/_test-setup.js';
import { test, afterEach } from 'node:test';
import assert from 'node:assert/strict';

const { changeWindow } = await import('./collection.js');

afterEach(() => { document.body.innerHTML = ''; });

test('the window that changes a collection shows its description, and saving it untouched keeps it', async () => {
  const collection = {
    collectionId: 'c-1',
    schema: 'onkologia',
    name: 'Onkologia',
    description: 'Badania obrazowe <b>i</b> rozpoznania "poradni"',
    personalData: true,
  };
  const saved = [];
  const ctx = { api: { changeCollection: async (id, next) => { saved.push({ id, ...next }); } }, go() {} };
  const w = changeWindow(ctx, collection, () => {});
  assert.equal(w.$('[data-role="description"]').value, collection.description);
  w.el.querySelector('[data-act="save"]').click();
  await new Promise((resolve) => { setTimeout(resolve, 0); });
  assert.deepEqual(saved, [{ id: 'c-1', name: 'Onkologia', description: collection.description, personalData: true }]);
});
