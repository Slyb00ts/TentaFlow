// ============ File: addon-navigation.test.js - Privacy and isolation of a panel item link ============

import test from 'node:test';
import assert from 'node:assert/strict';
import { UiState } from '../sdk-runtime/state-store.js';
import { addonItemLink, setPanelItem } from './addon-navigation.js';

test('a panel link carries no login, search or old route, and a malformed id cannot enter the session', (t) => {
  const prior = globalThis.window;
  t.after(() => { if (prior === undefined) delete globalThis.window; else globalThis.window = prior; });
  globalThis.window = { location: { href: 'https://alice:private@test.invalid/ui/?query=internal#/view?token=internal' } };
  const href = addonItemLink('sample', 'main', 'record_1');
  assert.equal(href, 'https://test.invalid/ui/#/addon-app?addonId=sample&panelId=main&itemId=record_1');
  const ui = new UiState({ storage: null, page: null });
  const path = [{ kind: 'key', value: '__panel_item' }];
  const invalid = 'record_1&panelId=other';
  assert.equal(addonItemLink('sample', 'main', invalid), null);
  setPanelItem(ui, invalid);
  assert.equal(ui.read(path), undefined);
  setPanelItem(ui, new URLSearchParams(new URL(href).hash.split('?')[1]).get('itemId'));
  assert.equal(ui.read(path), 'record_1');
  ui.dispose();
});
