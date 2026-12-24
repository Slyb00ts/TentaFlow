// ===== File: modules/s3/nodes.test.js - turning the store on on a node, on a further one, and off again =====

import { test, after } from 'node:test';
import assert from 'node:assert/strict';
import { button, choose, click, closeScreen, createStore, go, openScreen, page, quiet, refresh, role, said, toasts, top, type } from './_fake-store.js';

const NODES = [{ nodeId: 'n1', name: 'serwer-1' }, { nodeId: 'n2', name: 'serwer-2' }];
const TIB = 1024 ** 4;
const host = (nodeId, name, o = {}) => ({ nodeId, name, freeBytes: 6 * TIB, totalBytes: 8 * TIB, ...o });
// Told as yes or no: a failed assertion would print the whole document with a button.
const has = (act, where) => Boolean(button(act, where));
const off = (act) => button(act).hasAttribute('disabled');
const titled = () => top()?.shadowRoot.querySelector('.tf-window-title-text').textContent;
const typed = async (name, text) => { await type(name, text); await quiet(); };
after(closeScreen);

test('a fresh store asks one thing, where to keep the files, and works after one button', async () => {
  const store = createStore({ nodes: [], candidates: [NODES[0]] });
  await openScreen();
  assert.equal(titled(), 'Włącz magazyn', 'the window is there by itself');
  assert.match(said(), /serwer-1.*\/srv\/tentaflow-s3/, 'with a folder in it');
  assert.match(said(), /Folder powstanie po włączeniu/);
  assert.match(said(), /Wolne 6 TiB z 7 TiB/);
  assert.equal(role('more').hasAttribute('open'), false, 'port, address and certificate wait behind "Więcej ustawień"');
  await click('turn-on');
  assert.equal(Boolean(top()), false);
  assert.match(toasts.at(-1), /Magazyn działa na węźle serwer-1/);
  assert.deepEqual(store.askedOf('s3NodeSettingsSetRequest'), ['n1']);
  assert.match(page(), /Nie ma tu jeszcze bucketów/, 'and the way to the first bucket is open');
  assert.equal(has('new-bucket'), true);
});

test('a folder the node cannot use is refused at the field before anything is turned on', async () => {
  const store = createStore({ nodes: [], candidates: [NODES[0]] });
  store.wrongWith = ({ volumePath, bind }) => (volumePath === '/root/s3' ? { code: 'folder_no_access', params: { folder: '/root', account: 'tentaflow' } }
    : bind.endsWith(':443') ? { code: 'port_forbidden', params: { port: '443' } } : null);
  await openScreen();
  await typed('folder', '/root/s3');
  assert.match(role('folder').getAttribute('error'), /nie może zapisywać w \/root\..*kontu tentaflow/);
  assert.equal(off('turn-on'), true);
  await typed('folder', '/mnt/dane');
  assert.equal(role('folder').hasAttribute('error'), false);
  await typed('port', '443');
  assert.match(role('port').getAttribute('error'), /nie pozwala programowi użyć portu 443/);
  assert.equal(role('more').hasAttribute('open'), true, 'a problem is not left behind a closed section');
  await typed('port', 'abc');
  assert.match(role('port').getAttribute('error'), /od 1 do 65535/);
  assert.equal(off('turn-on'), true);
  await typed('port', '9001');
  await click('turn-on');
  const [sent] = store.asked('s3NodeSettingsSetRequest');
  assert.deepEqual([sent.settings.volumePath, sent.settings.bind], ['/mnt/dane', '0.0.0.0:9001']);
});

test('one click is enough after typing: leaving a field that was looked at already asks nothing again', async () => {
  const store = createStore({ nodes: [], candidates: [NODES[0]] });
  await openScreen();
  await typed('folder', '/mnt/dane');
  const looks = store.asked('s3NodeCheckRequest').length;
  // A browser says "change" when the field loses the focus, which is what the press of the button does to it.
  role('folder').dispatchEvent(new CustomEvent('change', { bubbles: true, detail: { value: '/mnt/dane' } }));
  assert.equal(off('turn-on'), false, 'the button under the finger stays on');
  await click('turn-on');
  assert.equal(store.asked('s3NodeCheckRequest').length, looks);
  assert.equal(store.asked('s3NodeSettingsSetRequest')[0].settings.volumePath, '/mnt/dane');
});

test('what stops being possible between the look and the button is said in the window', async () => {
  const store = createStore({ nodes: [], candidates: [NODES[0]] });
  await openScreen();
  store.wrongWith = () => ({ code: 'port_taken', params: { port: '9000' } });
  await click('turn-on');
  assert.match(said(), /Port 9000 zajmuje już inny program/);
  assert.equal(has('turn-on'), true, 'the window stays');
});

test('a further node is added from the console of the first, and the room of both is counted together', async () => {
  const store = createStore({ nodes: [host('n1', 'serwer-1')], candidates: [{ nodeId: 'n3', name: 'serwer-3' }, NODES[1]] });
  store.bucket('wyniki');
  await openScreen({ tab: 'nodes' });
  assert.match(page(), /Razem 8 TiB, wolne 6 TiB, na 1 węźle/);
  await click('add-node');
  await choose('node', 'n2');
  await quiet();
  await click('turn-on');
  assert.deepEqual(store.askedOf('s3NodeSettingsSetRequest'), ['n2'], 'the change goes to the node that was chosen');
  assert.match(page(), /Razem 15 TiB, wolne 12 TiB, na 2 węzłach/);
  assert.match(page(), /serwer-2 działa/);
});

test('a further node is told that the folder on a network disk already works for another one', async () => {
  const store = createStore({ nodes: [host('n1', 'serwer-1')], candidates: [NODES[1]] });
  store.wrongWith = ({ volumePath }) => (volumePath === '/mnt/siec' ? { code: 'folder_held', params: { folder: '/mnt/siec' } } : null);
  await openScreen({ tab: 'nodes' });
  await click('add-node');
  await typed('folder', '/mnt/siec');
  assert.match(role('folder').getAttribute('error'), /\/mnt\/siec zajmuje już inny działający magazyn/);
  assert.equal(off('turn-on'), true);
});

test('a further node that takes a moment to start is waited for, and is there when the window goes', async () => {
  const store = createStore({ nodes: [host('n1', 'serwer-1')], candidates: [NODES[1]] });
  store.slowStart = 2;
  await openScreen({ tab: 'nodes' });
  await click('add-node');
  await click('turn-on');
  await quiet(40);
  assert.equal(Boolean(top()), false);
  assert.match(toasts.at(-1), /Magazyn działa na węźle serwer-2/, 'no word of keys it waits for');
  assert.match(page(), /serwer-2 działa/, 'without waiting for the next reading of the page');
});

test('a further node that does not start by itself says what it waits for', async () => {
  const store = createStore({ nodes: [host('n1', 'serwer-1')], candidates: [NODES[1]] });
  store.slowStart = Infinity;
  await openScreen({ tab: 'nodes' });
  await click('add-node');
  await click('turn-on');
  await quiet(200);
  assert.equal(Boolean(top()), false);
  assert.match(toasts.at(-1), /czeka na klucze/);
});

test('the word of a lost connection goes when the nodes are read again, the word of a refused start stays', async () => {
  const store = createStore({ nodes: [host('n1', 'serwer-1'), host('n2', 'serwer-2', { enabled: false, running: false })] });
  await openScreen({ tab: 'nodes' });
  const notice = () => document.querySelector('[data-f="notice"]').textContent;
  store.refuseNext('s3HostListRequest', { code: 'node_unreachable', params: {} });
  await refresh();
  assert.notEqual(notice(), '');
  await refresh();
  assert.equal(notice(), '');
  store.wrongWith = () => ({ code: 'port_taken', params: { port: '9000' } });
  await click('node-on');
  await refresh();
  assert.match(notice(), /Port 9000 zajmuje już inny program/);
});

test('turning a node off names the buckets that go with it, and it comes back with one button', async () => {
  const store = createStore({ nodes: [host('n1', 'serwer-1'), host('n2', 'serwer-2')] });
  store.bucket('wyniki');
  store.bucket('obrazy', { node: 'n2' });
  store.bucket('tentaflow-audit-1', { node: 'n2' });
  await openScreen({ tab: 'nodes' });
  const second = document.querySelector('[data-node="n2"]');
  await click('node-off', second);
  assert.equal(titled(), 'Wyłączyć magazyn na węźle serwer-2?');
  assert.equal(role('lost').textContent, 'obrazy', 'the bucket of the other node and the journal are not in the question');
  assert.equal(store.asked('s3HostSwitchRequest').length, 0, 'nothing happens before the answer');
  await click('turn-off');
  assert.deepEqual([store.asked('s3HostSwitchRequest')[0].on, ...store.askedOf('s3HostSwitchRequest')], [false, 'n2']);
  assert.match(page(), /serwer-2 wyłączony/);
  assert.match(page(), /na 1 węźle/, 'its room is not promised any more');
  await go('tab=buckets');
  assert.match(page(), /Magazyn na węźle serwer-2 nie działa\. Pliki w 1 buckecie/);
  await go('tab=nodes');
  await click('node-on', document.querySelector('[data-node="n2"]'));
  assert.match(page(), /serwer-2 działa/);
});

test('a node whose disk is gone says so, and says it again when it still cannot start', async () => {
  const gone = { code: 'folder_without_store', params: { folder: '/srv/tentaflow-s3' } };
  const store = createStore({ nodes: [host('n1', 'serwer-1', { running: false, problem: gone })] });
  store.bucket('wyniki');
  await openScreen({ tab: 'nodes' });
  assert.match(page(), /Magazyn teraz nie działa/);
  assert.match(page(), /serwer-1 nie działa.*nie ma plików tego magazynu.*Sprawdź, czy dysk jest podłączony/);
  store.hosts[0].enabled = false;
  store.wrongWith = () => gone;
  await refresh();
  await click('node-on');
  assert.match(document.querySelector('[data-f="notice"]').textContent, /nie ma plików tego magazynu/);
  assert.equal(toasts.length, 0, 'no word of success');
});

test('a node that does not answer is not called broken, and offers nothing it could not do', async () => {
  createStore({ nodes: [host('n1', 'serwer-1'), host('n2', 'serwer-2', { online: false, running: null })] });
  await openScreen({ tab: 'nodes' });
  const second = document.querySelector('[data-node="n2"]');
  assert.match(said(second), /nie odpowiada/);
  assert.deepEqual(['node-off', 'node-on', 'node-settings'].filter((act) => has(act, second)), []);
});

test('an ordinary account sees no nodes and no button that turns anything on', async () => {
  createStore({ admin: false, directory: false, nodes: [], candidates: [NODES[0]] });
  await openScreen();
  assert.equal(Boolean(top()), false, 'no window opens');
  assert.match(page(), /Magazyn nie jest jeszcze włączony.*Włączy go administrator/);
  assert.equal(has('add-node'), false);
  assert.doesNotMatch(document.querySelector('[data-f="tabs"]').textContent, /Węzły/);
  await openScreen({ tab: 'nodes' });
  assert.match(page(), /tylko administrator magazynu/);
});

test('an administrator of the store alone looks at the nodes and changes none', async () => {
  createStore({ directory: false, nodes: [host('n1', 'serwer-1')], candidates: [NODES[1]] });
  await openScreen({ tab: 'nodes' });
  assert.match(page(), /serwer-1 działa/);
  assert.deepEqual(['add-node', 'node-off', 'node-settings'].filter((act) => has(act)), []);
});

test('who stops being an administrator loses the nodes and the open question with the right, not at the next click', async () => {
  const store = createStore({ nodes: [host('n1', 'serwer-1')] });
  store.bucket('wyniki');
  await openScreen({ tab: 'nodes' });
  await click('node-off');
  assert.equal(Boolean(top()), true);
  // Asked by the page that is open, and by the one that starts over in its place.
  for (let i = 0; i < 2; i += 1) store.refuseNext('s3HostListRequest', { code: 'not_administrator', params: {} });
  await refresh();
  await quiet();
  assert.equal(Boolean(top()), false, 'a question whose buckets are not theirs to see any more does not wait on the screen');
  assert.match(page(), /tylko administrator magazynu/);
  assert.doesNotMatch(page(), /serwer-1|wyniki/);
});

test('that every computer in the network will see the store is said beside the closed settings, and only when it is so', async () => {
  const everybody = /Magazyn będzie widoczny dla każdego komputera w sieci\. Zmienisz to w „Więcej ustawień”\./;
  createStore({ nodes: [], candidates: [NODES[0]] });
  await openScreen();
  assert.equal(role('more').hasAttribute('open'), false);
  assert.equal(role('more').contains(role('seen')), false, 'not behind "Więcej ustawień"');
  assert.match(said(), everybody);
  await choose('reach', '127.0.0.1');
  assert.doesNotMatch(said(), everybody);
  await choose('reach', '0.0.0.0');
  assert.match(said(), everybody);

  createStore({ nodes: [host('n1', 'serwer-1')] });
  await openScreen({ tab: 'nodes' });
  await click('node-settings');
  assert.match(said(), everybody, 'also when the settings are changed later');
});

test('the list of files for the search moves to a database of the organization, with the script its administrator needs', async () => {
  const db = { instanceId: 'tentabus-1', orgId: 'org-1', bridgeId: 'b1' };
  const store = createStore({ nodes: [host('n1', 'serwer-1', { index: { building: 2, problem: null } })] });
  store.indexDbs = [{ db, name: 'Baza kliniczna', address: 'db.example:5432', database: 'dane', schema: 's', script: 'CREATE TABLE s.files ();' }];
  await openScreen({ tab: 'nodes' });
  assert.match(page(), /Spis plików do wyszukiwania jeszcze powstaje \(2 buckety\)/);
  await click('node-settings');
  assert.equal(role('script').hidden, true, 'a file needs no script');
  await choose('index', JSON.stringify(['tentabus-1', 'org-1', 'b1']));
  await quiet();
  assert.equal(role('script').hidden, false);
  assert.match(said(), /CREATE TABLE s\.files/);
  await click('turn-on');
  assert.deepEqual(store.asked('s3NodeSettingsSetRequest')[0].settings.indexDb, db);
  assert.doesNotMatch(page(), /CREATE TABLE/);
});

test('a list of files that cannot be written is a warning at its node', async () => {
  createStore({ nodes: [host('n1', 'serwer-1', { index: { building: 0, problem: { code: 'index_db_failed', params: {} } } })] });
  await openScreen({ tab: 'nodes' });
  assert.match(page(), /Baza PostgreSQL ze spisem plików nie odpowiada/);
});
