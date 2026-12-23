// ===== File: modules/s3/rights.test.js - the server's answer about rights as buttons, levels and sentences =====

import '../tentabus/_test-setup.js';
import { test } from 'node:test';
import assert from 'node:assert/strict';

const R = await import('./rights.js');
const right = (action, allowed, o = {}) => ({ action, allowed, folders: [], except: [], reason: { code: allowed ? 'acl' : 'no_grant', params: {} }, ...o });
const may = (...allowed) => R.byAction(['read', 'write', 'delete', 'purge', 'protect', 'settings', 'bypass_governance', 'remove_legal_hold'].map((a) => right(a, allowed.includes(a))));
const NOW = new Date(2026, 11, 18).getTime();
const YEAR = 365 * 86_400_000;
const shown = (b) => Object.keys(b).filter((k) => b[k]);

test('the entry that names a place most closely decides about it', () => {
  const r = right('read', false, { folders: ['raporty/', 'dane/*/wynik.csv'], except: ['raporty/tajne/'] });
  assert.equal(R.allowedAt(r, 'raporty/a.csv'), true);
  assert.equal(R.allowedAt(r, 'raporty/tajne/a.csv'), false);
  assert.equal(R.allowedAt(r, 'dane/2026/wynik.csv'), true);
  assert.equal(R.allowedAt(r, 'dane/2026/inne.csv'), false);
  assert.equal(R.allowedAt(r, ''), false);
  assert.equal(R.allowedAt(right('read', true, { except: ['tajne/'] }), 'tajne/x'), false);
  assert.equal(R.allowedAt(undefined, 'x'), false, 'no answer is no right');
});

test('a reader sees only what reading allows; a protected file keeps its delete button, switched off with the reason', () => {
  const file = { key: 'a.jpg', protection: { known: true } };
  assert.deepEqual(shown(R.fileButtons(may('read'), file, { nowMs: NOW })), ['download', 'link']);
  assert.deepEqual(shown(R.fileButtons(may('read', 'write', 'delete'), file, { nowMs: NOW })), ['download', 'link', 'remove', 'tags', 'describe']);
  assert.deepEqual(shown(R.fileButtons(may('read', 'write', 'delete', 'protect'), file, { nowMs: NOW })), ['download', 'link', 'remove', 'protect', 'tags', 'describe']);
  const locked = { key: 'a.jpg', protection: { known: true, untilMs: NOW + YEAR, mode: 'GOVERNANCE' } };
  assert.equal(R.fileButtons(may('read', 'write', 'delete'), locked, { nowMs: NOW }).remove.off, 'Nie można usunąć, dopóki działa ochrona');
  const passed = { key: 'a.jpg', protection: { known: true, untilMs: NOW - 1, mode: 'GOVERNANCE' } };
  assert.equal(R.fileButtons(may('read', 'write', 'delete'), passed, { nowMs: NOW }).remove.off, '');
});

test('a deleted file is brought back only when something is left of it', () => {
  const gone = { key: 'a.jpg', deleted: { lastVersionId: 'v1' } };
  assert.deepEqual(shown(R.fileButtons(may('read', 'write', 'delete', 'purge'), gone)), ['restore', 'purge']);
  assert.deepEqual(shown(R.fileButtons(may('read', 'write', 'delete'), gone)), ['restore'], 'deleting for good is a right of its own');
  assert.deepEqual(shown(R.fileButtons(may('read'), gone)), []);
  assert.deepEqual(shown(R.fileButtons(may('read', 'write', 'delete', 'purge'), { key: 'a.jpg', deleted: { lastVersionId: null } })), ['purge']);
  assert.deepEqual(shown(R.fileButtons(may('read', 'write', 'delete', 'purge', 'protect'), { key: 'a.jpg' }, { old: true })), ['download', 'remove', 'restore', 'protect', 'tags', 'describe']);
  assert.deepEqual(shown(R.fileButtons(may('read', 'write', 'delete'), { key: 'a.jpg' }, { old: true })), ['download', 'restore', 'tags', 'describe']);
});

test('protection that could not be read is not the same as none', () => {
  assert.equal(R.guardOf({ protection: { known: false } }).known, false);
  assert.equal(R.guardOf({ protection: { known: true } }).on, false);
  const held = R.guardOf({ protection: { known: true, legalHold: true, untilMs: NOW + YEAR, mode: 'COMPLIANCE' } }, NOW);
  assert.equal(held.on, true);
  assert.equal(held.mode, 'COMPLIANCE');
  assert.match(R.guardText(held), /blokada prawna, a także zakaz do/);
});

test('rights read as the sentence of the window and the column of the list', () => {
  const viaGroup = [right('read', true, { reason: { code: 'acl', params: { via: 'group', group: 'Zakład Radiologii' } } }), right('write', true, { reason: { code: 'acl', params: { via: 'group', group: 'Zakład Radiologii' } } })];
  assert.equal(R.nowText(viaGroup), 'Teraz: czytanie i zapis, bo należy do grupy Zakład Radiologii.');
  assert.equal(R.nowText([right('read', false)]), 'Teraz: brak dostępu, bo nikt nie dał dostępu.');
  assert.equal(R.placeText({ read: right('read', true), write: right('write', false) }), 'czytanie');
  assert.equal(R.placeText({ read: right('read', false, { folders: ['gold/'] }), write: right('write', false) }), 'czytanie, folder gold');
});

test('who administers the store is not said to have the files too', () => {
  const runs = right('settings', true, { reason: { code: 'org_admin', params: {} } });
  const mine = { reason: { code: 'acl', params: { via: 'own' } } };
  assert.equal(R.nowText([right('read', false), right('write', false), runs]), 'Teraz: zmiana ustawień i dostępu, bez plików, bo administruje magazynem danych.');
  assert.equal(R.nowText([right('read', true, mine), right('write', false), runs]), 'Teraz: czytanie, bo ma taki wpis na liście dostępu. Może też zmieniać ustawienia bucketu i dostęp.');
  assert.equal(R.nowText([right('read', true, mine), right('write', true, mine), runs]), 'Teraz: pełne prawa, bo ma taki wpis na liście dostępu.');
  assert.match(R.nowText([right('read', true, { ...mine, except: ['tajne/'] }), right('write', true, mine), runs]), /^Teraz: czytanie, oprócz folderu tajne; zapis, bo/);
});

test('what is read in one place and written in another is said as two things, each with its whole way and what is left out of it', () => {
  const read = right('read', true, { except: ['tajne/'] });
  const write = right('write', false, { folders: ['badania/2026/'] });
  assert.deepEqual(R.scopeLines({ read, write }), ['czytanie, oprócz folderu tajne', 'zapis, folder badania/2026']);
  assert.equal(R.nowText([right('read', false, { folders: ['badania/2026/'] }), write]), 'Teraz: czytanie i zapis, folder badania/2026.');
  assert.equal(R.placeText({ read: right('read', false), write }), 'tylko zapis, folder badania/2026');
});
