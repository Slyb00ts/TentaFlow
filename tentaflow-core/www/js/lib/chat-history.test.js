// ===== File: lib/chat-history.test.js - conversations stay with the account and organization that wrote them =====

import { test } from 'node:test';
import assert from 'node:assert/strict';

const stored = new Map();
globalThis.localStorage = {
  getItem: (key) => stored.get(key) ?? null,
  setItem: (key, value) => { stored.set(key, String(value)); },
};

const { hasSharedHistory, historyKey, loadHistory, saveHistory } = await import('/js/lib/chat-history.js');

const account = (byte, orgId) => ({ userId: new Uint8Array(16).fill(byte), orgId });
const conversation = (id) => ({ id, updatedAt: 1, messages: [{ id: 1, role: 'user', text: `secret ${id}` }] });

test('another account, another organization and the old shared list never mix', () => {
  const shared = JSON.stringify([conversation('unknown-owner')]);
  stored.set('tentaflow_chat_conversations_v1', shared);

  const mine = historyKey(account(1, 'org-a'));
  saveHistory(mine, [conversation('mine')]);

  assert.deepEqual(loadHistory(mine).map((c) => c.id), ['mine']);
  assert.deepEqual(loadHistory(historyKey(account(2, 'org-a'))), []);
  assert.deepEqual(loadHistory(historyKey(account(1, 'org-b'))), []);
  assert.equal(stored.get('tentaflow_chat_conversations_v1'), shared);
  assert.equal(hasSharedHistory(), true);
  assert.throws(() => historyKey(null));
});

test('a full browser gives up the small copies of older pictures before any conversation', () => {
  const { setItem } = localStorage;
  const withPicture = (id, updatedAt) => ({ id, updatedAt, messages: [{ id: 1, role: 'user', text: id, picture: { id, name: `${id}.png`, preview: 'x'.repeat(1000) } }] });
  localStorage.setItem = (key, value) => {
    if (value.length > 1500) throw new Error('QuotaExceededError');
    setItem(key, value);
  };
  try {
    const conversations = [withPicture('old', 1), withPicture('new', 2)];
    assert.equal(saveHistory('full', conversations), conversations);
    const [old, newest] = JSON.parse(stored.get('full'));
    assert.deepEqual(old.messages[0].picture, { id: 'old', name: 'old.png' });
    assert.equal(newest.messages[0].picture.preview.length, 1000);
  } finally {
    localStorage.setItem = setItem;
  }
});
