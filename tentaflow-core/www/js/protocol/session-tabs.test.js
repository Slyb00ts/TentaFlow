// ===== File: protocol/session-tabs.test.js - a page ends with its own session, never with or as the session of another tab =====

import { window } from '../sdk-runtime/_dom-test-harness.js';
import { after, beforeEach, test } from 'node:test';
import assert from 'node:assert/strict';
import { BinaryWsClient } from './binary-ws-client.js';

Object.defineProperty(globalThis, 'localStorage', { value: window.localStorage, configurable: true });
const KEY = 'tentaflow_jwt';
const part = (value) => Buffer.from(JSON.stringify(value)).toString('base64url');
const token = (sub, more = {}) => `h.${part({ sub, user_id: `id-${sub}`, password_change_only: false, jti: Math.random(), exp: 4e9, ...more })}.s`;
const inBrowser = () => localStorage.getItem(KEY);
const inOtherTab = (value) => (value ? localStorage.setItem(KEY, value) : localStorage.removeItem(KEY));

// Every connection is healthy, and what goes over it is written down with the token it was opened with.
const realConnect = BinaryWsClient.prototype.connect;
let clients;
let sent;
BinaryWsClient.prototype.connect = async function connect() {
  clients.push(this);
  this.openedAs = this.jwtToken;
  this.connected = true;
  this.onOpen();
  return this;
};
BinaryWsClient.prototype.request = async function request(kind) {
  sent.push([kind, this.openedAs]);
  return { envelope: {}, body: {} };
};

// A page is a fresh copy of the shim: a session ends once for each of them.
let pages = 0;
let page = null;
let ends;
async function openPage(as) {
  page?.retire();
  inOtherTab(as);
  const shim = await import(`./api-binary-shim.js?page=${pages += 1}`);
  const { followStoredToken, keepSessionToken, dropSessionToken } = await import('./session-token.js');
  if (as) keepSessionToken(as); else dropSessionToken();
  assert.ok(followStoredToken());
  page = shim.ApiBinary;
  ends = [];
  page.onSessionChange(() => ends.push(page.jwtSubject()));
  page.onLifecycle(({ type, info }) => { if (type === 'session-ended' || type === 'auth-rejected') ends.push([type, info]); });
  await page.one('first');
  return page;
}
beforeEach(() => { clients = []; sent = []; });
after(() => page.retire());

const told = () => window.dispatchEvent(Object.assign(new window.Event('storage'), { key: KEY }));
const ENDED = ['session-ended', { expired: false }];

// First: the pages of the later tests share this window, and an ended one keeps its guard silent.
test('unsaved work asks before the page goes, but not on the page of an ended session', async () => {
  await openPage(token('alice'));
  let asked = 0;
  const guard = () => { asked += 1; };
  window.addEventListener('beforeunload', guard);
  window.dispatchEvent(new window.Event('beforeunload'));
  assert.equal(asked, 1);
  inOtherTab(null);
  told();
  window.dispatchEvent(new window.Event('beforeunload'));
  window.removeEventListener('beforeunload', guard);
  assert.equal(asked, 1);
});

test('a page ends when another tab signs out or signs somebody else in, whatever tells it', async () => {
  const noticed = {
    'the storage event': told,
    'the whole storage cleared': () => window.dispatchEvent(Object.assign(new window.Event('storage'), { key: null })),
    'the way back from the back/forward cache': () => window.dispatchEvent(new window.Event('pageshow')),
    'the tab shown again': () => document.dispatchEvent(new window.Event('visibilitychange')),
    'its own request, before anything else told it': () => page.one('late').catch(() => {}),
  };
  for (const [what, notice] of Object.entries(noticed)) {
    for (const next of [null, token('bob')]) {
      const alice = token('alice');
      await openPage(alice);
      const [client] = clients.splice(0);
      inOtherTab(next);
      notice();
      assert.deepEqual(ends, ['alice', ENDED], `${what}: the screens clear themselves while the page still knows whose they are`);
      assert.equal(client.closed, true, what);
      assert.equal(page.getJwt(), null, what);
      assert.equal(inBrowser(), next, `${what}: the session of the other tab stays`);
      sent = [];
      await assert.rejects(page.one('later'), { code: 'SessionEnded' });
      await assert.rejects(page.subscribe('later', {}), { code: 'SessionEnded' });
      assert.deepEqual([sent, clients], [[], []], `${what}: nothing is asked as anybody else`);
      told();
      assert.equal(ends.length, 2, `${what}: it ends once`);
    }
  }
});

test('a login screen left open starts over when another tab signs in', async () => {
  await openPage(null);
  inOtherTab(token('bob'));
  told();
  assert.deepEqual(ends, ['anonymous', ENDED]);
});

test('the same person signed in again elsewhere keeps the page, which goes on under the newer token', async () => {
  await openPage(token('alice'));
  const newer = token('alice');
  inOtherTab(newer);
  told();
  await page.one('second');
  assert.deepEqual([ends, page.getJwt(), clients.length, clients[0].closed, clients[0].jwtToken], [[], newer, 1, false, newer]);
  inOtherTab(token('alice', { password_change_only: true }));
  told();
  assert.deepEqual(ends, ['alice', ENDED], 'a session that may only change a password is another one');
});

test('a page never deletes a session that is not its own', async () => {
  await openPage(token('alice'));
  const bob = token('bob');
  inOtherTab(bob);
  page.clearSession();
  assert.equal(inBrowser(), bob);

  await openPage(token('alice'));
  inOtherTab(bob);
  clients.at(-1)._dropToken('expired');
  assert.deepEqual([inBrowser(), ends], [bob, ['alice', ENDED]]);

  await openPage(token('alice'));
  const newer = token('alice');
  inOtherTab(newer);
  clients.at(-1)._dropToken('rejected');
  assert.deepEqual([inBrowser(), ends, clients.at(-1).jwtToken], [newer, [], newer]);
});

test('a refused token ends the session while it still names the user, although one screen fails to clear itself', async (context) => {
  await openPage(token('alice'));
  context.mock.method(console, 'error', () => {});
  page.onSessionChange(() => { throw new Error('broken screen'); });
  const kept = [];
  page.onSessionChange(() => kept.push(inBrowser() !== null));
  clients[0]._dropToken('expired');
  assert.deepEqual([ends, kept, inBrowser()], [['alice', ['auth-rejected', { reason: 'expired' }]], [true], null]);
});

test('a client closed while its socket was opening does not come back to life', async () => {
  const sockets = [];
  const Refused = globalThis.WebSocket;
  globalThis.WebSocket = class { constructor() { sockets.push(this); } close() { this.closed = true; } };
  try {
    const client = new BinaryWsClient('ws://localhost/ws/api', { jwtToken: token('alice') });
    const opening = realConnect.call(client);
    while (!sockets.length) await new Promise((resolve) => { setTimeout(resolve, 5); });
    client.close();
    sockets[0].onopen();
    await assert.rejects(opening, /client closed/);
    assert.deepEqual([client.connected, sockets[0].closed, sockets.length], [false, true, 1]);
  } finally {
    globalThis.WebSocket = Refused;
  }
});
