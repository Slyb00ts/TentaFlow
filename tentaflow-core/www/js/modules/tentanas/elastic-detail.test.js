// =============================================================================
// Plik: modules/tentanas/elastic-detail.test.js
// Opis: Rzeczywisty detal Elastic z kontrolowanym transportem, pomiarami null i guardami.
// Przykład: node --test --import ./js/_test-register.js js/modules/tentanas/elastic-detail.test.js
// =============================================================================

import { fakeScreen, flush, click } from './_test-setup.js';
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { drawElasticDetail } from './elastic-detail.js';
import { jobCanCancel } from './format.js';

const GiB = 1024 ** 3;
// `name` is the SLOT and `device` the by-uuid path the node mounts - the
// production shapes (`db.rs` `elastic_arrays`). `diskName` is the kernel name
// the node looked up in its inventory, and the only one the screen may show.
const BY_UUID = '/dev/disk/by-uuid/2a7f1c30-9e64-4b8d-a5f2-71c3e806d914';
const disk = { diskId: 'serial-1', name: 'd1', diskName: 'vdb', device: BY_UUID, role: 'data', kind: 'hdd', filesystem: 'xfs', mountpoint: '/mnt/tentanas-branches/media/data/d1', sizeBytes: 32 * GiB, usedBytes: 0, freeBytes: 31 * GiB, mounted: true, devicePresent: true, health: 'unknown' };
function array(overrides = {}) {
  return { name: 'media', kind: 'elastic-array', state: 'active', stateDetail: '', enabled: true, parityRunAvailable: true, filesystem: 'xfs', unionPath: '/mnt/media', createPolicy: 'mfs', dataDisks: [disk], parityDisks: [{ ...disk, diskId: 'serial-2', name: 'parity1', diskName: 'vdc', index: 1, mountpoint: '/mnt/tentanas-branches/media/parity/1' }], cacheDisks: [], usableBytes: 31 * GiB, usedBytes: 0, protection: { status: 'unknown', faultTolerance: null, movedUnsyncedBytes: null, protectedAsOf: '2026-09-07 12:00:00' }, snapraid: { parityErrors: null, configPath: '/etc/tentanas/snapraid-media.conf' }, updatedAt: '2026-09-07 12:01:00', ...overrides };
}

async function mount(value, fixtures = {}, options) {
  const screen = fakeScreen({ tentaNasElasticArrayGetRequest: { array: value }, ...fixtures }, options);
  screen.array = 'media';
  screen.openArray = (name) => { screen.array = name; };
  const body = document.createElement('div');
  document.body.appendChild(body);
  await drawElasticDetail(screen, body);
  await flush();
  return { screen, body };
}

for (const initialState of ['needs_attention', 'pending']) test(`restore ${initialState} wysyła raz, śledzi job i odświeża Get`, async () => {
  let reads = 0;
  const { screen, body } = await mount(array(), {
    tentaNasElasticArrayGetRequest: () => {
      reads++;
      const active = reads > 2;
      return { array: array({ state: active ? 'active' : initialState,
        dataDisks: [{ ...disk, mounted: active, devicePresent: true }],
        parityDisks: [{ ...disk, diskId: 'serial-2', name: 'p1', mounted: active, devicePresent: true,
          mountpoint: '/mnt/tentanas-branches/media/parity/1' }] }) };
    },
    tentaNasElasticArrayRestoreRequest: { job: { jobId: 'restore-1', kind: 'elastic_restore', status: 'running' } },
  });
  const button = body.querySelector('[data-act="restore"]');
  assert.ok(button, `Restore dostępny dla ${initialState}`);
  click(button); click(button);
  await flush(); await flush();
  assert.equal(screen.calls.filter((c) => c.kind === 'tentaNasElasticArrayRestoreRequest').length, 1);
  assert.equal(screen.calls.find((c) => c.kind === 'tentaNasElasticArrayRestoreRequest').payload.name, 'media');
  assert.equal(screen.jobLogs[0].jobId, 'restore-1');
  screen.jobLogs[0].onFinish({ status: 'succeeded' });
  await flush();
  assert.ok(reads >= 3);
  assert.equal(body.querySelector('[data-act="restore"]'), null);
  assert.equal(jobCanCancel({ kind: 'elastic_create' }), false);
  assert.equal(jobCanCancel({ kind: 'elastic_restore' }), false);
  assert.equal(jobCanCancel({ kind: 'elastic_sync' }), false);
  assert.equal(jobCanCancel({ kind: 'elastic_scrub' }), false);
  assert.equal(jobCanCancel({ kind: 'pool_scrub' }), true);
  screen.dispose();
});

test('zmiana noda podczas sudo nie wysyła starej mutacji; spóźniony Get nie odmalowuje powierzchni', async () => {
  const { screen, body } = await mount(array({ state: 'needs_attention' }));
  let release;
  screen.withSudo = async (fn, title, isCurrent) => { await new Promise((r) => { release = r; }); return isCurrent() ? fn(undefined) : null; };
  click(body.querySelector('[data-act="restore"]'));
  screen.currentNode = () => ({ nodeId: 'other' });
  release();
  await flush();
  assert.equal(screen.calls.filter((c) => c.kind.endsWith('RestoreRequest')).length, 0);
  screen.dispose();
  const freshBody = document.createElement('div');
  document.body.append(freshBody);
  let releaseGet;
  const stale = fakeScreen({ tentaNasElasticArrayGetRequest: () => new Promise((r) => { releaseGet = r; }) });
  stale.array = 'media';
  const pending = drawElasticDetail(stale, freshBody);
  assert.equal(stale.calls.filter((c) => c.kind.endsWith('GetRequest')).length, 1);
  freshBody.replaceChildren(document.createTextNode('nowy ekran'));
  releaseGet({ array: array() });
  await pending;
  assert.equal(freshBody.textContent, 'nowy ekran');
  freshBody.remove();
  stale.dispose();
});

test('odpowiedź obcej macierzy i HTML w diagnostyce są bezpiecznie odrzucane/renderowane', async () => {
  const wrong = await mount(array({ name: 'other' }));
  assert.ok(wrong.body.querySelector('tf-alert'));
  assert.equal(wrong.body.querySelector('.kpi'), null);
  wrong.screen.dispose();
  const safe = await mount(array({ stateDetail: '<img src=x onerror=alert(1)>' }));
  assert.equal(safe.body.querySelector('img'), null);
  // Uncoded, so said generically; the markup is the tooltip's TEXT.
  assert.match(safe.body.querySelector('[data-f="state-detail"]').getAttribute('title'), /<img/);
  safe.screen.dispose();
});

for (const action of ['sync', 'scrub']) test(`${action} wysyła dokładnie raz z hasłem, blokuje obie akcje i odczytuje historię po terminalnym jobie`, async () => {
  const kind = `tentaNasElasticArray${action === 'sync' ? 'Sync' : 'Scrub'}Request`;
  const value = array();
  let release;
  const { screen, body } = await mount(value, { [kind]: () => new Promise((resolve) => { release = resolve; }) });
  click(body.querySelector(`[data-act="${action}"]`));
  click(body.querySelector('[data-act="sync"]'));
  click(body.querySelector('[data-act="scrub"]'));
  assert.deepEqual(screen.calls.filter((call) => call.kind === kind).map((call) => call.payload), [{ name: 'media', sudoPassword: 'hunter2' }]);
  for (const act of ['sync', 'scrub']) assert.ok(body.querySelector(`[data-act="${act}"]`).hasAttribute('disabled'));
  release({ job: { jobId: `job-${action}`, kind: `elastic_${action}`, status: 'running' } });
  await flush(); await flush();
  assert.equal(screen.jobLogs[0].jobId, `job-${action}`);
  assert.match(body.textContent, /Przyjęto zadanie SnapRAID/);
  value.snapraid.history = [{ kind: action, jobId: `job-${action}`, startedAt: '2026-09-08T12:00:00Z', finishedAt: '2026-09-08T12:01:00Z', outcome: 'ok', errorsFile: 0, errorsIo: 0, errorsData: 0, totalBlocks: 100, checkedBlocks: action === 'scrub' ? 68 : null, exitCode: 0 }];
  await screen.jobLogs[0].onFinish({ jobId: `job-${action}`, status: 'succeeded' });
  assert.equal(body.querySelector('.nas-snapraid-history tf-chip').getAttribute('label'), 'Sukces');
  assert.match(body.querySelector('.nas-snapraid-history').textContent, /0 \/ 0 \/ 0/);
  assert.equal(body.querySelector('[data-act="sync"]').hasAttribute('disabled'), false);
  assert.equal(body.querySelector('.kpi tf-stat-card:nth-child(2)').getAttribute('value'), 'Nie zmierzono');
  click(body.querySelector('[data-act="history-job"]'));
  assert.equal(screen.jobLogs[1].jobId, `job-${action}`);
  screen.dispose();
});

test('maintenance: anulowane sudo oraz zmiana node, powierzchni i świeżego stanu podczas sudo nie wysyłają mutacji', async (t) => {
  const cancelled = await mount(array(), {}, { sudo: null });
  click(cancelled.body.querySelector('[data-act="sync"]'));
  await flush();
  assert.equal(cancelled.body.querySelector('[data-act="sync"]').hasAttribute('disabled'), false);
  assert.equal(cancelled.screen.calls.length, 1);
  cancelled.screen.dispose();
  for (const mode of ['node', 'surface', 'state', 'admin']) await t.test(mode, async () => {
    const value = array();
    const { screen, body } = await mount(value);
    let release;
    screen.withSudo = async (fn) => { await new Promise((resolve) => { release = resolve; }); return fn('secret-test'); };
    click(body.querySelector('[data-act="scrub"]'));
    if (mode === 'node') screen.currentNode = () => ({ nodeId: 'other' });
    if (mode === 'surface') body.replaceChildren();
    // The fresh-state check is the node's admission rule, not the array's
    // state string: a Sync is still legal on an array that needs attention.
    if (mode === 'state') value.parityRunAvailable = false;
    if (mode === 'admin') screen.isAdmin = false;
    release();
    await flush();
    assert.equal(screen.calls.filter((call) => call.kind.endsWith('ScrubRequest')).length, 0);
    screen.dispose();
  });
});

// =============================================================================
// Repair, grow, dissolve (§5.3 lifecycle)
// =============================================================================

// =============================================================================
// Stable skeleton, keyed patching (owner's rule: a poll patches what changed
// and never rebuilds a subtree; buttons and open sections survive it)
// =============================================================================

// ----- recovery out of needs_attention (helper 0.14.0) ----------------------

