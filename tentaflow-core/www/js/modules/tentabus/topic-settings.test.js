// =============================================================================
// File: modules/tentabus/topic-settings.test.js
// Description: The write guarantee of a topic's "Zapis i kopie" card (R3): the
// value with its meaning at the topic's copies, hidden when the server does
// not report one; the "Zmień" window offers both guarantees, warns about
// lost confirmed messages only while "Dostępność" is chosen, says what the
// change does and sends only the field that changed.
// =============================================================================

import { window } from './_test-setup.js';
import { test } from 'node:test';
import assert from 'node:assert/strict';

if (typeof globalThis.Document === 'undefined' && window.Document) globalThis.Document = window.Document;

const S = await import('./topic-settings.js');

const norm = (s) => String(s).replace(/[  ]/g, ' ').replace(/\s+/g, ' ').trim();
const tick = (ms = 20) => new Promise((r) => setTimeout(r, ms));
const closeAll = () => document.querySelectorAll('tf-window').forEach((w) => w.remove());
const choose = (el, value) => {
  el.value = value;
  el.dispatchEvent(new window.Event('change', { bubbles: true }));
};

const INSTANCE = 'tentabus-a1b2c3d4';

const topic = (over = {}) => ({
  name: 'hl7-adt',
  partitions: 3,
  replicationFactor: 3,
  acks: 'quorum',
  ackGuarantee: 'majority',
  durabilityClass: 'critical',
  compression: 'lz4',
  retentionMs: 7 * 86_400_000,
  retentionBytesPerPartition: 1024 ** 3,
  maxDeliveryAttempts: 5,
  retryBackoffMs: 1000,
  contentType: 'application/hl7-v2',
  description: '',
  ...over,
});

const view = (over = {}) => ({
  topic: topic(over),
  partitions: [],
  subjects: [],
  access: { canRead: true, canAdmin: true },
  adminLabels: [],
  notice: null,
});

test('the guarantee is read only from a value the server knows', () => {
  assert.equal(S.guaranteeOf({ ackGuarantee: 'majority' }), 'majority');
  assert.equal(S.guaranteeOf({ ackGuarantee: 'available' }), 'available');
  assert.equal(S.guaranteeOf({ ackGuarantee: '' }), null);
  assert.equal(S.guaranteeOf({}), null);
});

test('the write card says what the guarantee means at the topic\'s copies', () => {
  const host = document.createElement('div');
  host.innerHTML = S.settingsHtml(view());
  const text = norm(host.querySelector('[data-card="write"]').textContent);
  assert.match(text, /Gwarancja zapisu/);
  assert.match(text, /potwierdzony dopiero na większości kopii/);
  assert.match(text, /gdy wiadomość jest na 2 z 3 węzłów/);

  host.innerHTML = S.settingsHtml(view({ ackGuarantee: 'available' }));
  assert.match(norm(host.querySelector('[data-card="write"]').textContent), /potwierdzona wiadomość może zniknąć/);

  // An older server reports no guarantee: the card does not invent one.
  host.innerHTML = S.settingsHtml(view({ ackGuarantee: '' }));
  assert.doesNotMatch(norm(host.querySelector('[data-card="write"]').textContent), /Gwarancja zapisu/);
});

test('under the majority guarantee the leading node alone does not confirm a write, and the card does not say it does', () => {
  // Regression (TB-08): a topic with 2 copies read "a write does not wait for the copies on other nodes"
  // above "confirmed only when the message is on 2 of 2 nodes".
  const host = document.createElement('div');
  host.innerHTML = S.settingsHtml(view({ replicationFactor: 2, acks: 'leader', ackGuarantee: 'majority' }));
  const text = norm(host.querySelector('[data-card="write"]').textContent);
  assert.doesNotMatch(text, /nie czeka na kopie/);
  assert.match(text, /i tak każe czekać, aż wiadomość będzie co najmniej na 2 z 2 węzłów/);
  host.innerHTML = S.settingsHtml(view({ replicationFactor: 2, acks: 'leader', ackGuarantee: 'available' }));
  assert.match(norm(host.querySelector('[data-card="write"]').textContent), /Zapis nie czeka na kopie na innych węzłach/);

  const current = { partitions: 3, acks: 'quorum', compression: 'lz4', ackGuarantee: 'majority' };
  const toLeader = S.writeImpact({ current, next: { ...current, acks: 'leader' }, rf: 3 });
  assert.deepEqual(toLeader, ['Gwarancja zapisu „większość kopii” zostaje, więc każdy zapis dalej poczeka, aż wiadomość będzie co najmniej na 2 z 3 węzłów.']);
  const both = S.writeImpact({ current, next: { ...current, acks: 'leader', ackGuarantee: 'available' }, rf: 3 });
  assert.match(both[0], /przestanie czekać na kopie/);
});

test('the impact of a guarantee change names the copies a write waits for, or the risk', () => {
  const current = { partitions: 3, acks: 'quorum', compression: 'lz4', ackGuarantee: 'majority' };
  assert.deepEqual(S.writeImpact({ current, next: { ...current }, rf: 3 }), []);
  const toAvailable = S.writeImpact({ current, next: { ...current, ackGuarantee: 'available' }, rf: 3 });
  assert.equal(toAvailable.length, 1);
  assert.match(toAvailable[0], /podczas podziału sieci może zniknąć/);
  const back = S.writeImpact({ current: { ...current, ackGuarantee: 'available' }, next: current, rf: 2 });
  assert.equal(back.length, 1);
  assert.match(back[0], /na 2 z 2 węzłów/);
  assert.match(back[0], /odrzucony z prośbą o ponowienie/);
});

test('the write window warns only while "Dostępność" is chosen and sends only the guarantee', async () => {
  closeAll();
  const sent = [];
  S.openSettingsWindow('write', {
    instanceId: INSTANCE,
    view: view(),
    update: async (request) => { sent.push(request); return {}; },
    describeError: (e) => String(e),
    onSaved: () => {},
  });
  await tick();
  const win = document.querySelector('tf-window');
  const select = win.querySelector('#tb-set-guarantee');
  const warning = win.querySelector('[data-role="guarantee-warning"]');
  assert.ok(select, 'the window offers the guarantee');
  assert.equal(warning.hidden, true, 'no warning for the default');

  choose(select, 'available');
  await tick();
  assert.equal(warning.hidden, false, 'the warning shows for "Dostępność"');
  assert.match(norm(warning.textContent), /Nie wybieraj tego dla danych pacjentów/);
  assert.match(norm(win.querySelector('[data-role="impact"]').textContent), /może zniknąć/);

  win.querySelector('[data-act="save"]').click();
  await tick();
  assert.deepEqual(sent, [{ instanceId: INSTANCE, name: 'hl7-adt', options: { ackGuarantee: 'available' } }]);

  closeAll();
  S.openSettingsWindow('write', {
    instanceId: INSTANCE,
    view: view(),
    update: async () => ({}),
    describeError: (e) => String(e),
    onSaved: () => {},
  });
  await tick();
  const again = document.querySelector('tf-window');
  const g = again.querySelector('#tb-set-guarantee');
  choose(g, 'available');
  await tick();
  choose(g, 'majority');
  await tick();
  assert.equal(again.querySelector('[data-role="guarantee-warning"]').hidden, true, 'back to the default hides the warning');
  closeAll();
});

test('a server that reports no guarantee gets no guarantee field and no such option sent', async () => {
  closeAll();
  const sent = [];
  S.openSettingsWindow('write', {
    instanceId: INSTANCE,
    view: view({ ackGuarantee: '' }),
    update: async (request) => { sent.push(request); return {}; },
    describeError: (e) => String(e),
    onSaved: () => {},
  });
  await tick();
  const win = document.querySelector('tf-window');
  assert.equal(win.querySelector('#tb-set-guarantee'), null);
  choose(win.querySelector('#tb-set-acks'), 'all');
  await tick();
  win.querySelector('[data-act="save"]').click();
  await tick();
  assert.deepEqual(sent, [{ instanceId: INSTANCE, name: 'hl7-adt', options: { acks: 'all' } }]);
  closeAll();
});

test('the notice after saving says a write waits for the copies when the guarantee makes it', async () => {
  // Regression (TB-08): after saving, a topic with 2 copies under "większość kopii" read
  // "zapis jest potwierdzony, gdy zapisze węzeł prowadzący".
  const notices = [];
  const open = (over) => {
    closeAll();
    S.openSettingsWindow('write', {
      instanceId: INSTANCE,
      view: view({ replicationFactor: 2, acks: 'leader', ...over }),
      update: async () => ({}),
      describeError: (e) => String(e),
      onSaved: (n) => notices.push(n.text),
    });
  };
  open({ ackGuarantee: 'majority' });
  await tick();
  choose(document.querySelector('tf-window #tb-set-acks'), 'all');
  await tick();
  document.querySelector('tf-window [data-act="save"]').click();
  await tick();
  assert.match(notices[0], /zapis jest potwierdzony, gdy wiadomość będzie co najmniej na 2 z 2 węzłów/);

  open({ ackGuarantee: 'majority' });
  await tick();
  choose(document.querySelector('tf-window #tb-set-guarantee'), 'available');
  await tick();
  document.querySelector('tf-window [data-act="save"]').click();
  await tick();
  assert.match(notices[1], /zapis jest potwierdzony, gdy zapisze węzeł prowadzący/);
  closeAll();
});

