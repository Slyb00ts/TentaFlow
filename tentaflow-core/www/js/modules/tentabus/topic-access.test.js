// =============================================================================
// File: modules/tentabus/topic-access.test.js
// Description: A topic's Dostęp section (U6, T09): one row per subject with
// its name, kind and group size, rights read as the server decides them (a
// "zabroniono" wins, an old every-right entry counts); the AclSet requests of
// "Nadaj", "Zmień" and "Usuń" (one per right, the old entry cleared first);
// "Co się stanie" in the mockups' words; the directory picker that lets only
// the newest answer land and offers only subjects without an entry; the
// keys card for the server administrator (rights to messages and patterns,
// last use, "Wydaj klucz", "Zmień", "Unieważnij") and for a topic
// administrator who is not one (message rights only, no buttons, who issues
// keys); the key windows: the exact scope ids, the secret shown once with the
// address and the key's consumer group.
// =============================================================================

import { window } from './_test-setup.js';
import { test } from 'node:test';
import assert from 'node:assert/strict';

if (typeof globalThis.Document === 'undefined' && window.Document) globalThis.Document = window.Document;

const { lastUsedText, buildKeyCreateRequest, buildKeyRightsRequests, recordsUrl, issueImpact, keyRightsImpact, openKeyIssue, openKeyIssued } = await import('./topic-access.js');
const { busSchemaScopeId, topicScopeId } = await import('../access-keys-scopes.js');

const norm = (s) => String(s).replace(/[  ]/g, ' ').replace(/\s+/g, ' ').trim();
const tick = (ms = 20) => new Promise((r) => setTimeout(r, ms));
const closeAll = () => document.querySelectorAll('tf-window').forEach((w) => w.remove());
const check = (el, on) => {
  if (on) el.setAttribute('checked', '');
  else el.removeAttribute('checked');
  el.dispatchEvent(new CustomEvent('change', { bubbles: true, detail: { checked: on } }));
};

const INSTANCE = 'tentabus-a1b2c3d4';
const ORG = 'org-default';
const TOPIC = 'wyniki-badan';
const NOW = new Date(2026, 8, 29, 12, 0, 0).getTime();
const where = { instanceId: INSTANCE, orgId: ORG, topic: TOPIC };

const schemaId = busSchemaScopeId(INSTANCE, ORG);

// ---------------------------------------------------------------------------
// The subjects' table
// ---------------------------------------------------------------------------

// ---------------------------------------------------------------------------
// Requests
// ---------------------------------------------------------------------------

// ---------------------------------------------------------------------------
// The directory picker
// ---------------------------------------------------------------------------

// ---------------------------------------------------------------------------
// Keys
// ---------------------------------------------------------------------------

test('a key\'s requests carry the exact scope ids: the topic of this instance and organisation, the patterns of this instance', () => {
  assert.deepEqual(buildKeyCreateRequest(where, { name: '  Portal wyników pacjenta ', rights: { readMessages: true, writeMessages: false, readSchemas: true, writeSchemas: false } }), {
    name: 'Portal wyników pacjenta',
    keyType: 'general',
    scopeResources: [
      { resourceType: 'topic', resourceId: `17\u001ftentabus-a1b2c3d411\u001forg-default12\u001fwyniki-badan`, action: 'read' },
      { resourceType: 'bus_schema_registry', resourceId: `17\u001ftentabus-a1b2c3d411\u001forg-default`, action: 'read' },
    ],
  });
  assert.deepEqual(buildKeyRightsRequests(where, 'k-lis', { readMessages: false, writeMessages: true, readSchemas: true, writeSchemas: true }, { readMessages: true, writeMessages: true, readSchemas: true, writeSchemas: false }), [
    { kind: 'apiKeyScopeSetRequest', payload: { keyUid: 'k-lis', resourceType: 'topic', resourceId: topicScopeId(INSTANCE, ORG, TOPIC), action: 'read', accessLevel: 'allow' } },
    { kind: 'apiKeyScopeClearRequest', payload: { keyUid: 'k-lis', resourceType: 'bus_schema_registry', resourceId: schemaId, action: 'write' } },
  ]);
  assert.equal(recordsUrl('https://tf.local:8090', INSTANCE, 'wyniki badań', ORG), 'https://tf.local:8090/v1/bus/instances/tentabus-a1b2c3d4/topics/wyniki%20bada%C5%84/records?org_id=org-default');
  assert.equal(issueImpact({ name: 'Portal', rights: { readMessages: true, readSchemas: true }, topic: TOPIC })[0], 'Portal dostanie klucz z prawami: czyta wiadomości i czyta wzory (topik wyniki-badan). Klucz zobaczysz tylko raz.');
  assert.deepEqual(keyRightsImpact({ name: 'System laboratoryjny (LIS)', current: { writeMessages: true, readSchemas: true, writeSchemas: true }, next: { writeMessages: true, readSchemas: true, writeSchemas: false } }),
    ['System laboratoryjny (LIS) straci prawa: dodaje wzory.', 'Pozostałe prawa bez zmian; klucz się nie zmienia.']);
  assert.equal(lastUsedText(null, NOW), 'jeszcze nie');
  assert.equal(lastUsedText(NOW - 5000, NOW), 'przed chwilą');
});

test('"Wydaj klucz": a name and at least one right, the exact request, then the secret shown once with the address and the key\'s group', async () => {
  closeAll();
  const created = [];
  const issued = [];
  const copied = [];
  const win = openKeyIssue({
    where,
    instanceLabel: 'Produkcja',
    orgName: 'Przychodnia Zdrowie',
    origin: 'https://tf.local:8090',
    create: async (r) => { created.push(r); return { keyId: 'k-new', token: 'sk-0123abcd' }; },
    describeError: String,
    onIssued: (n) => issued.push(n),
  });
  assert.match(win.querySelector('[data-role="impact"]').textContent, /Wpisz nazwę systemu/);
  const name = win.querySelector('[data-role="name"]');
  name.value = 'Portal wyników pacjenta';
  name.dispatchEvent(new Event('input'));
  assert.match(win.querySelector('[data-role="impact"]').textContent, /Zaznacz co najmniej jedno prawo/);
  assert.ok(win.querySelector('[data-act="save"]').hasAttribute('disabled'));
  check(win.querySelector('tf-checkbox[data-key-right="readMessages"]'), true);
  check(win.querySelector('tf-checkbox[data-key-right="readSchemas"]'), true);
  assert.equal(win.querySelector('tf-checkbox[data-key-right="readMessages"]').querySelector('.tf-checkbox-desc').textContent, 'Pobiera wiadomości z topiku wyniki-badan.');
  assert.equal(norm(win.querySelector('[data-role="impact"]').textContent),
    'Co się stanie po zapisaniu: Portal wyników pacjenta dostanie klucz z prawami: czyta wiadomości i czyta wzory (topik wyniki-badan). Klucz zobaczysz tylko raz.');
  win.querySelector('[data-act="save"]').click();
  await tick();
  assert.deepEqual(created, [buildKeyCreateRequest(where, { name: 'Portal wyników pacjenta', rights: { readMessages: true, writeMessages: false, readSchemas: true, writeSchemas: false } })]);
  assert.deepEqual(issued, [{ title: 'Wydano klucz', text: 'Portal wyników pacjenta: czyta wiadomości i czyta wzory.' }]);
  const shown = document.querySelector('tf-window.tb-key-issued');
  assert.ok(shown, 'the secret is shown in its own window');
  assert.equal(shown.querySelector('[data-role="token"]').textContent, 'sk-0123abcd');
  assert.equal(shown.querySelector('[data-role="url"]').textContent, 'https://tf.local:8090/v1/bus/instances/tentabus-a1b2c3d4/topics/wyniki-badan/records?org_id=org-default');
  assert.match(norm(shown.textContent), /Produkcja · Przychodnia Zdrowie/);
  assert.match(norm(shown.textContent), /czyta wiadomości i czyta wzory · topik wyniki-badan/);
  assert.match(norm(shown.textContent), /group=k:k-new \(albo k:k-new\.nazwa/);
  assert.match(norm(shown.textContent), /Skopiuj klucz teraz\. Później nie będzie można go zobaczyć/);
  closeAll();
  const again = openKeyIssued({ where, instanceLabel: 'Produkcja', orgName: 'Przychodnia Zdrowie', origin: 'https://tf.local:8090', name: 'X', rights: { readMessages: true }, keyId: 'k-x', token: 'sk-x', copy: async (t) => { copied.push(t); return true; } });
  again.querySelector('[data-act="copy-key"]').click();
  await tick();
  again.querySelector('[data-act="copy-url"]').click();
  await tick();
  assert.deepEqual(copied, ['sk-x', 'https://tf.local:8090/v1/bus/instances/tentabus-a1b2c3d4/topics/wyniki-badan/records?org_id=org-default']);
  assert.equal(again.querySelector('[data-role="copied"]').textContent, 'Skopiowano adres.');
});

// ---------------------------------------------------------------------------
// Review fixes: gone keys, the one-time window, the Zmień sentence
// ---------------------------------------------------------------------------

