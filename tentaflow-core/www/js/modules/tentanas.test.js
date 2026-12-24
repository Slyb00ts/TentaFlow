// =============================================================================
// File: modules/tentanas.test.js
// Description: The TentaNas shell against a stubbed transport: the fleet view
// (canonical header, tab strip with no active tab, client-side alert and
// resource aggregation including an unreachable node), the node view header,
// the overview (KPI tiles, ARC card, live charts), the disks tab (filters,
// bulk SMART selection), the disk detail (pool error block, replace wizard)
// and the environment tab (elevation rows, helper catalog).
// Runs under happy-dom through the shared TentaNas test bootstrap.
// =============================================================================

import { window, flush, windowTitle } from './tentanas/_test-setup.js';
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { existsSync, readFileSync } from 'node:fs';

const { ApiBinary } = await import('../protocol/api-binary-shim.js');
const { default: Screen } = await import('./tentanas.js');
const { toleranceWithout } = await import('./tentanas/pool-detail.js');

const LOCAL = 'nodeaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa';
const REMOTE = 'nodebbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb';
const MAC = 'nodeccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccc';
// One health reason as the node sends it (`NasHealthReason`): a code and its
// parameters, numbers in decimal strings.
function R(code, params = {}) {
  return { code, params };
}

// `perOrgCounted` follows `isLocal` unless a test sets it: the list handler
// counts the asking organisation's figures on the local row only.
function node(overrides) {
  const n = {
    nodeId: LOCAL, nodeName: 'orion', isLocal: true, online: true, instanceStatus: 'ready', health: 'ok',
    osName: 'Debian 12', zfsVersion: '2.2.4', elevationMode: 'helper', disksTotal: 2, disksWarning: 0,
    poolsTotal: 1, sharesTotal: 1, alertsActive: 0, capacityBytes: 4e12, usedBytes: 1e12, updatedAt: '2026-09-02 10:00:00',
    features: ['OpenZFS 2.2.4', 'SMB'],
    ...overrides,
  };
  if (!('perOrgCounted' in overrides)) n.perOrgCounted = n.isLocal;
  return n;
}

function disk(overrides) {
  return {
    diskId: 'sda', name: 'sda', path: '/dev/sda', kind: 'hdd', model: 'WD Red', serial: 'WD-1', wwn: null, sizeBytes: 2e12,
    transport: 'sata', rotational: true, removable: false, firmware: null, role: 'free', memberOf: null, health: 'ok', healthReason: '', healthReasons: [],
    temperatureC: 34, powerOnHours: 100, reallocatedSectors: 0, pendingSectors: 0, crcErrors: 0, mediaErrors: null, wearPct: null,
    smartAvailable: true, smartPassed: true, smartReadAt: '2026-09-02 09:59:00',
    io: { readBps: 1048576, writeBps: 0, readIops: 10, writeIops: 0, awaitMs: 2.5, utilPct: 3 }, ioHistoryBps: [0, 1, 2], mountpoints: [],
    vdevRole: '', vdevKind: '', fsType: null, arrayRole: '',
    ...overrides,
  };
}

const environment = {
  platform: 'linux', fullSupport: true, osName: 'Debian', osVersion: '12', kernel: '6.1', hostname: 'orion', packageManager: 'apt',
  ramBytes: 8e9, uptimeSecs: 3600, probedAt: '2026-09-02 09:00:00',
  features: [{ id: 'zfs', status: 'ok', version: '2.2.4', requiredVersion: null, binaries: ['zpool', 'zfs'], kernelModule: 'zfs', packages: ['zfs'], detail: 'JSON ✓', optional: false }],
  elevation: {
    mode: 'helper', helperState: 'ok', helperPath: '/usr/local/libexec/tentanas-helper', helperVersion: '1.4.0',
    sudoersPath: '/etc/sudoers.d/tentanas', coreUser: 'tentaflow', coreVersion: '1.4.0', armedUntil: null, ttlSecs: 900,
    provisionedAt: '2026-07-12 08:00:00', provisionedBy: 'anna', auditEntries: 12841, coreCompatible: true,
  },
};

const pool = {
  name: 'tank', guid: '1', kind: 'zfs', state: 'online', health: 'ok', healthReason: '', healthReasons: [],
  sizeBytes: 4e12, allocBytes: 1e12, freeBytes: 3e12, usableBytes: 3.2e12, usedBytes: 1e12, availableBytes: 2.2e12,
  capacityPct: 31, fragmentationPct: 4, compressRatio: 1.31, dedupRatio: 1, ashift: 12, autotrim: false, readOnly: false,
  layout: 'raidz2', dataDisks: 2, faultTolerance: 2,
  vdevs: [{
    id: 'raidz2-0', role: 'data', kind: 'raidz2', state: 'online', faultTolerance: 2,
    disks: [
      { diskId: 'sda', name: 'sda', path: '/dev/sda', state: 'online', readErrors: 0, writeErrors: 0, cksumErrors: 0, sizeBytes: 2e12, note: '' },
      { diskId: 'sdd', name: 'sdd', path: '/dev/sdd', state: 'online', readErrors: 1, writeErrors: 0, cksumErrors: 2, sizeBytes: 2e12, note: '' },
    ],
  }],
  scan: { kind: 'scrub', status: 'finished', progressPct: 100, startedAt: null, finishedAt: '2026-08-30 04:00:00', durationSecs: 600, etaSecs: 0, errors: 0, scannedBytes: 1e12 },
  readErrors: 0, writeErrors: 0, cksumErrors: 0, datasetCount: 2, snapshotCount: 5,
  io: { readBps: 0, writeBps: 0, readIops: 0, writeIops: 0 },
  compression: 'zstd', encryption: false, scrubSchedule: null, lastScrubAt: '2026-08-30 04:00:00', nextScrubAt: null,
};

const arc = {
  sizeBytes: 2e9, maxBytes: 2e9, minBytes: 1e8, ramBytes: 8e9, hitRatio: 94.2,
  mruBytes: 8e8, mfuBytes: 1.2e9, demandHits: 91, prefetchHits: 9,
  slogPools: [], l2arcPools: [], limitSource: 'modprobe',
};

const share = {
  shareId: 's1', name: 'projekty', protocol: 'smb', sourcePath: '/tank/projekty', dataset: 'tank/projekty',
  enabled: true, smb: null, nfs: null, fleetMount: true,
  mounts: [{ nodeId: LOCAL, nodeName: 'orion', state: 'source', detail: '', mountpoint: '/tank/projekty', checkedAt: null }],
  sessions: 14, state: 'active', stateDetail: '', createdAt: '2026-01-01 00:00:00', updatedAt: '2026-01-01 00:00:00',
};

// Records every call with its forwarding options so the tests can assert
// which node a request was addressed to.
const calls = [];
function stubTransport(fixtures) {
  const answer = (kind, payload, options) => {
    calls.push({ kind, payload, options: options || {} });
    if (!(kind in fixtures)) return Promise.reject(new Error(`unexpected request ${kind}`));
    const f = fixtures[kind];
    try {
      return Promise.resolve(typeof f === 'function' ? f(payload, options || {}) : f);
    } catch (e) {
      return Promise.reject(e);
    }
  };
  ApiBinary.one = (kind, payload) => answer(kind, payload, {});
  ApiBinary.action = (kind, payload, options) => answer(kind, payload, options);
}

const fixtures = {
  authMeRequest: { role: 'admin' },
  tentaNasNodesListRequest: {
    localNodeId: LOCAL,
    nodes: [
      node({}),
      // 'unset' is what `elevation::Mode::as_str` puts on the wire for a node
      // with no channel; 'unarmed' was this fixture's own spelling.
      node({ nodeId: REMOTE, nodeName: 'vega', isLocal: false, health: 'warning', disksWarning: 1, elevationMode: 'unset', poolsTotal: 0, features: [] }),
      node({ nodeId: MAC, nodeName: 'mini', isLocal: false, instanceStatus: 'unsupported', osName: 'macOS', disksTotal: 0, poolsTotal: 0, features: [] }),
    ],
  },
  tentaNasEnvironmentRequest: { environment },
  tentaNasElevationPlanRequest: { plan: { helperSource: '/opt/tentaflow/tentanas-helper', helperSourcePresent: true, helperPath: '/usr/local/libexec/tentanas-helper', sudoersPath: '/etc/sudoers.d/tentanas', sudoersLine: 'tentaflow ALL=(root) NOPASSWD: /usr/local/libexec/tentanas-helper', coreUser: 'tentaflow', coreVersion: '1.4.0', commands: [['install', '-m', '0755', '/opt/tentaflow/tentanas-helper', '/usr/local/libexec/tentanas-helper']] } },
  tentaNasDisksListRequest: {
    disks: [disk({}), disk({ diskId: 'nvme0n1', name: 'nvme0n1', path: '/dev/nvme0n1', kind: 'nvme', model: 'Samsung 980', serial: 'S-1', health: 'warning', healthReason: '2 pending sectors', healthReasons: [R('pending_sectors', { count: '2' })], wearPct: 12, rotational: false })],
    telemetry: { sampledAt: '2026-09-02 10:00:00', smartReadAt: '2026-09-02 09:59:00', smartState: 'ok', detail: '' },
    iopsHourAvg: 16,
  },
  tentaNasJobsListRequest: { jobs: [{ jobId: 'j1', kind: 'smart_test', subject: 'sda', status: 'running', progressPct: 40, startedBy: 'admin', startedAt: '2026-09-02 09:58:00', finishedAt: null, error: null, log: ['started'] }] },
  tentaNasAlertsListRequest: { alerts: [] },
  tentaNasPoolsListRequest: { pools: [pool], freeDisks: [disk({})] },
  tentaNasElasticArraysListRequest: { arrays: [] },
  tentaNasElasticCapabilitiesRequest: { capabilities: { mergerfs: true, snapraid: true, filesystems: ['xfs', 'ext4'] }, freeDisks: [disk({})] },
  tentaNasArcStatsRequest: { arc },
  tentaNasSharesListRequest: { shares: [share], services: [{ protocol: 'smb', installed: true, running: true, version: '4.21', configPath: '/etc/samba/tentanas.conf', detail: '' }], users: [], mountRoot: '/mnt/tentanas' },
  tentaNasTargetsListRequest: { targets: [], services: [{ protocol: 'iscsi', installed: true, running: false, version: null, configPath: '/sys/kernel/config/target', detail: '' }, { protocol: 'nvmet', installed: true, running: false, version: null, configPath: '/sys/kernel/config/nvmet', detail: '' }], capabilities: {} },
  tentaNasSchedulesListRequest: { rows: [], smart: { enabled: true, short: { every: 'daily', hour: 1, minute: 0, weekday: 0, day: 1 }, long: { every: 'monthly', hour: 4, minute: 0, weekday: 0, day: 1 }, lastShortAt: null, lastLongAt: null, nextShortAt: null, nextLongAt: null } },
};

async function mountScreen(params = {}) {
  calls.length = 0;
  document.body.innerHTML = Screen.render();
  await Screen.mount(params);
  await flush();
  return document.getElementById('nas-root');
}

const kinds = (kind) => calls.filter((c) => c.kind === kind);

// `assert.equal(el, null)` reads harmlessly and is a trap. On FAILURE node
// builds the diff with `util.inspect` over a happy-dom element, which walks the
// whole document graph: measured at ~96–107s, after which the runner reports the
// FILE as failed with no test name at all and the remaining tests never run. It
// is fast while passing, so the cost only appears when a test breaks - mutation
// testing and real regressions, exactly when the name is what you need. Compare
// a primitive instead.
const absent = (root, sel) => root.querySelector(sel) === null;

test('mount koduje AuthMe jako unit przez rzeczywisty codec i WASM', {
  skip: existsSync(new URL('../protocol/wasm_glue_bg.wasm', import.meta.url)) ? false : 'Brak wygenerowanego WASM; kodowanie nie zostało sprawdzone',
}, async () => {
  const wasm = await import('../protocol/wasm_glue.js');
  await wasm.default({ module_or_path: readFileSync(new URL('../protocol/wasm_glue_bg.wasm', import.meta.url)) });
  // Izolowana instancja nie dziedziczy nieudanego fetch z bootstrapu DOM.
  const codec = await import('../protocol/codec.js?tentanas-auth-mount');
  await codec.codecReady;
  stubTransport(fixtures);
  const transport = ApiBinary.one;
  let decoded = null;
  let encodingError = null;
  ApiBinary.one = (kind, ...args) => {
    if (kind === 'authMeRequest') {
      try {
        const envelope = wasm.decodeEnvelope(codec.encode[kind](71, ...args, 9));
        try {
          decoded = { correlationId: envelope.correlation_id, sequence: envelope.sequence,
            body: wasm.decodeMessageBody(envelope.body) };
        } finally { envelope.free(); }
      } catch (error) { encodingError = error.message; throw error; }
    }
    return transport(kind, ...args);
  };
  try {
    const root = await mountScreen({ node: LOCAL });
    assert.equal(encodingError, null);
    assert.deepEqual(decoded, { correlationId: 71n, sequence: 9n, body: { _variant: 'AuthMeRequest' } });
    assert.equal(Screen.isAdmin, true);
    assert.ok(root.querySelector('#nas-tabs'));
  } finally { Screen.unmount(); ApiBinary.one = transport; }
});

test('withSudo skips the prompt on a provisioned helper and asks for a password when unarmed', async () => {
  stubTransport(fixtures);
  await mountScreen({ node: LOCAL });
  await flush();
  let seen = 'unset';
  await Screen.withSudo(async (password) => { seen = password; return {}; }, 'x');
  assert.equal(seen, undefined, 'helper channel needs no password');
  assert.equal(absent(document, 'tf-window.nas-modal'), true, 'no prompt opened');

  Screen.environment = { ...environment, elevation: { ...environment.elevation, mode: 'unset', helperState: 'absent' } };
  const pending = Screen.withSudo(async (password) => { seen = password; return {}; }, 'x');
  await flush();
  const prompt = document.querySelector('tf-window.nas-modal');
  assert.ok(prompt, 'prompt opened for an unarmed channel');
  // A one-shot prompt runs the operation, it does not arm anything; the TTL
  // is still spelled out twice (n17:220, n17:227).
  const confirm = prompt.querySelector('[data-action="confirm"]');
  assert.equal(confirm.textContent, 'Wykonaj');
  assert.equal(confirm.getAttribute('icon'), 'key');
  assert.match(prompt.querySelector('.toggle-card').textContent, /Zapamiętaj na czas sesji administracyjnej \(15 min\)/);
  assert.match(prompt.querySelector('.wizard-warning.info').textContent, /Po upływie 15 min .* hasło jest czyszczone z pamięci/);
  prompt.querySelector('#nas-sudo-pass').value = 'hunter2';
  prompt.dispatchEvent(new window.CustomEvent('action', { detail: { action: 'confirm' } }));
  await pending;
  assert.equal(seen, 'hunter2');
  prompt.remove();
  Screen.unmount();
});

test('"Uzbrój kanał" stays on the arm-channel prompt and never labels a one-shot sudo prompt', async () => {
  stubTransport(fixtures);
  await mountScreen({ node: LOCAL });
  await flush();
  Screen.environment = { ...environment, elevation: { ...environment.elevation, mode: 'unset', helperState: 'absent' } };

  const pending = Screen.withSudo(async () => ({}), 'Zniszcz pulę tank');
  await flush();
  const generic = document.querySelector('tf-window.nas-modal');
  assert.equal(generic.querySelector('[data-action="confirm"]').textContent, 'Wykonaj');
  generic.dispatchEvent(new window.CustomEvent('action', { detail: { action: 'cancel' } }));
  assert.equal(await pending, null);
  generic.remove();

  const arming = Screen.armNode({ nodeId: REMOTE, nodeName: 'vega', isLocal: false });
  await flush();
  const prompt = document.querySelector('tf-window.nas-modal');
  assert.equal(windowTitle(prompt), 'Uzbrój kanał uprawnień - vega (tryb B)');
  assert.equal(prompt.querySelector('[data-action="confirm"]').textContent, 'Uzbrój kanał');
  prompt.dispatchEvent(new window.CustomEvent('action', { detail: { action: 'cancel' } }));
  await arming;
  assert.equal(kinds('tentaNasElevationArmRequest').length, 0, 'a cancelled prompt arms nothing');
  prompt.remove();
  Screen.unmount();
});

// A disk pulled out of a running pool. The fleet row was read when the page
// opened and still says "all well"; the pool says "degraded". Every place that
// speaks about the disks has to say what the node says NOW, and take it back
// once the disk is well again.
test('the header, the Overview and the disk list say the same about a disk that is gone, and about its return', async (t) => {
  t.after(() => Screen.unmount());
  const gone = disk({
    diskId: 'sn-2', name: 'sdb', path: '', serial: 'CMC-DYSK-2', role: 'pool_member', memberOf: 'tank', missing: true,
    health: 'critical', healthReason: 'the disk is no longer in this node', healthReasons: [R('disk_missing')], smartAvailable: false, temperatureC: null,
  });
  const present = disk({ role: 'pool_member', memberOf: 'tank' });
  const answer = { ...fixtures.tentaNasDisksListRequest, disks: [present, gone] };
  stubTransport({ ...fixtures, tentaNasDisksListRequest: () => answer });
  const root = await mountScreen({ node: LOCAL });
  await flush();
  const chip = () => ['status', 'label'].map((a) => root.querySelector('#nas-head-chips tf-chip').getAttribute(a));
  const tile = () => ['accent', 'value', 'suffix', 'delta'].map((a) => root.querySelector('#nas-ov-kpi [data-kpi="disks"]').getAttribute(a));
  assert.deepEqual(chip(), ['err', 'Awaria: 1 dysk']);
  assert.deepEqual(tile(), ['danger', '1', 'awaria', 'sdb (brak): zniknął z serwera']);
  assert.equal(root.querySelector('#nas-tabs tf-tab#disks').getAttribute('count'), '2');

  // The missing disk is a row that leads to its pool and takes no command.
  Screen.switchTab('disks');
  await flush();
  const table = root.querySelector('#nas-disk-table');
  const row = table.rows.find((r) => r._disk.missing);
  const actions = [...table.rowActions(row, 1).querySelectorAll('[data-act]')].map((b) => b.dataset.act);
  assert.deepEqual(actions, ['details']);
  let opened = null;
  const { openPool } = Screen;
  Screen.openPool = (name) => { opened = name; };
  try { table.dispatchEvent(new window.CustomEvent('row-click', { detail: { row } })); } finally { Screen.openPool = openPool; }
  assert.equal(opened, 'tank');

  // Back in the pool: a tab that reads no disks of its own hears it too.
  answer.disks = [present, disk({ diskId: 'sn-2', name: 'sdb', role: 'pool_member', memberOf: 'tank' })];
  Screen.switchTab('jobs');
  await flush();
  Screen.disksSeenAt = 0;
  await Screen.watchDisks();
  assert.deepEqual(chip(), ['ok', 'Dyski OK']);
  Screen.switchTab('overview');
  await flush();
  assert.deepEqual(tile(), [null, '0', 'ostrzeżeń', 'wszystkie dyski OK']);
});

test('"Problemy" counts and shows the disks the header counts, not those whose state cannot be read', async (t) => {
  t.after(() => Screen.unmount());
  const disks = [disk({ health: 'unknown' }), disk({ diskId: 'sn-2', name: 'sdb', serial: 'S-2', health: 'critical', healthReasons: [R('disk_missing')] })];
  stubTransport({ ...fixtures, tentaNasDisksListRequest: { ...fixtures.tentaNasDisksListRequest, disks } });
  const root = await mountScreen({ node: LOCAL });
  // What the tile of the Overview does.
  Screen.diskFilter = 'problems';
  Screen.switchTab('disks');
  await flush();
  assert.equal(root.querySelector('#nas-head-disks').getAttribute('label'), 'Awaria: 1 dysk');
  assert.equal(root.querySelector('#nas-disk-filters').filters.find((f) => f.id === 'problems').label, 'Problemy 1');
  assert.deepEqual(root.querySelector('#nas-disk-table').rows.map((r) => r._disk.diskId), ['sn-2']);
});

// The node counts what the pool survives now. A degraded RAIDZ1 went on saying
// "tolerance: 1 disk" on its card, on the Overview and beside its disks.
test('a pool that survives no further failure says so wherever its tolerance stands', async (t) => {
  t.after(() => Screen.unmount());
  const [vdev] = pool.vdevs;
  const at = (faultTolerance, states) => ({
    ...pool, faultTolerance, layout: 'raidz1',
    vdevs: [{ ...vdev, id: 'raidz1-0', kind: 'raidz1', faultTolerance, disks: vdev.disks.map((d, i) => ({ ...d, state: states[i] })) }],
  });
  let now = at(1, ['online', 'online']);
  stubTransport({ ...fixtures, tentaNasPoolsListRequest: () => ({ ...fixtures.tentaNasPoolsListRequest, pools: [now] }), tentaNasPoolGetRequest: () => ({ ...fixtures.tentaNasPoolGetRequest, pool: now }) });
  const root = await mountScreen({ node: LOCAL });
  const said = async () => {
    Screen.switchTab('overview');
    await flush();
    const overview = root.querySelector('[data-role="sub"]').textContent;
    Screen.switchTab('pools');
    await flush();
    const card = root.querySelector('[data-f="desc"]').textContent;
    Screen.openPool('tank');
    await flush();
    await flush();
    return [overview, card, root.querySelector('[data-f="hint"]').textContent];
  };
  const none = 'bez odporności: następna awaria dysku oznacza utratę danych';
  assert.deepEqual(await said(), ['2×1.8 TiB · odporność: 1 dysk', '2×1.8 TiB · odporność: 1 dysk', 'odporność: przetrwa awarię 1 dysku jednocześnie']);
  // What is left once a disk is taken out: one that is gone already counted.
  assert.equal(toleranceWithout(now.vdevs[0], now.vdevs[0].disks[0]), 0);
  now = at(0, ['online', 'removed']);
  assert.deepEqual(await said(), [`2×1.8 TiB · ${none}`, `2×1.8 TiB · ${none}`, none]);
  assert.equal(toleranceWithout({ faultTolerance: 1 }, { state: 'removed' }), 1);
});

test('the age of the last reading in the header grows while the page stays open, and a new target is counted', async (t) => {
  t.after(() => { t.mock.timers.reset(); Screen.unmount(); });
  t.mock.timers.enable({ apis: ['Date'], now: Date.parse('2026-09-02T09:01:00Z') });
  let targets = [];
  stubTransport({ ...fixtures, tentaNasTargetsListRequest: () => ({ ...fixtures.tentaNasTargetsListRequest, targets }) });
  const root = await mountScreen({ node: LOCAL });
  const sub = () => root.querySelector('#nas-head-sub').textContent;
  assert.match(sub(), /działa od 1 h 0 min .*1 min temu/, 'the node says its uptime of now beside an older probe');
  t.mock.timers.setTime(Date.parse('2026-09-02T09:21:00Z'));
  await Screen.watchDisks();
  assert.match(sub(), /działa od 1 h 20 min .*21 min temu/);

  const count = () => root.querySelector('#nas-tabs tf-tab#shares').getAttribute('count');
  assert.equal(count(), '1');
  targets = [target({})];
  Screen.switchTab('shares');
  await flush();
  await flush();
  assert.equal(count(), '2');
});

// -----------------------------------------------------------------------------
// The forced setup step (n16)
//
// WHY these exist: an instance installed through the catalog came up with
// `elevation.mode: "unset"` - the spelling the wire uses - while every
// comparison in this screen tested `"unarmed"`. The panel therefore read a
// node that could not run a single privileged command as a working one: it
// painted a dashboard, the header badge said ok, and `withSudo` decided no
// password was needed. The first Elastic click then failed on the server.
// -----------------------------------------------------------------------------

// The job that installs the helper takes a few readings. The page used to look
// at the node after the first one, and said "not configured" from then on.
for (const [how, closes] of [['when its window stays', false], ['when its window is closed meanwhile', true]]) {
  test(`the setup step goes by itself once the helper is installed, ${how}`, async (t) => {
    const { setTimeout: real } = globalThis;
    globalThis.setTimeout = (run, ms, ...args) => real(run, ms > 1000 ? 10 : ms, ...args);
    t.after(() => { globalThis.setTimeout = real; Screen.unmount(); document.querySelectorAll('tf-window').forEach((w) => w.remove()); });
    let polls = 0;
    const job = (status) => ({ jobId: 'p1', kind: 'elevation_provision', subject: 'helper', status, progressPct: 0, startedBy: 'admin', startedAt: '2026-09-02 10:00:00', finishedAt: null, error: null, log: [] });
    const unset = { ...environment, elevation: { ...environment.elevation, mode: 'unset', helperState: 'absent' } };
    stubTransport({
      ...fixtures,
      tentaNasEnvironmentRequest: () => ({ environment: polls < 3 ? unset : environment }),
      tentaNasElevationProvisionRequest: { job: job('running') },
      tentaNasJobGetRequest: () => { polls += 1; return { job: job(polls < 3 ? 'running' : 'succeeded') }; },
    });
    const root = await mountScreen({ node: LOCAL, setup: '1' });
    assert.equal(absent(root, '#nas-setup'), false);
    Screen.openChannelWizard('helper');
    await flush();
    const win = document.querySelector('tf-window.nas-modal');
    const pass = win.querySelector('#nas-wz-pass');
    pass.value = 'hunter2';
    pass.dispatchEvent(new window.CustomEvent('input', { bubbles: true, detail: { value: 'hunter2' } }));
    win.querySelector('[data-wizard-next]').click();
    await flush();
    if (closes) win.remove();
    await new Promise((resolve) => { real(resolve, 200); });
    assert.equal(polls, 3);
    assert.equal(absent(root, '#nas-setup'), true, 'the step gives way to the page behind it');
    assert.match(root.querySelector('#nas-head-badges').innerHTML, /tryb A/i);
  });
}

// -----------------------------------------------------------------------------
// Straight after the install (the owner's actual requirement), the viewer's
// state, and the two states around the environment probe
// -----------------------------------------------------------------------------

// --- Real functionality critic 2026-09-21 + mockups n01-n10 critic ----------

// critic-round2-wave2 MAJOR 1, and backlog M1: every reason `score_health`
// and `grade_disk_health` (tentanas/disks.rs) can put FIRST on a disk arrives
// as a code, and its chip word is composed from that code - never parsed out
// of the node's English, which stays whole in the tooltip.
const SERVER_REASONS = [
  ['critical', 'SMART overall status FAILED', R('smart_failed'), 'SMART: awaria'],
  ['critical', 'last self-test failed', R('self_test_failed'), 'self-test niezaliczony'],
  ['warning', '2 pending sectors', R('pending_sectors', { count: '2' }), '2 oczek. sekt.'],
  ['warning', '4 media errors', R('media_errors', { count: '4' }), '4 bł. nośnika'],
  ['warning', 'reallocated sectors growing (3 → 8 in 7 days)', R('reallocated_growing', { from: '3', to: '8' }), 'realok. 3 → 8'],
  ['warning', '3 reallocated sectors', R('reallocated', { count: '3' }), '3 realok.'],
  ['warning', '63°C (over the 60°C limit)', R('temperature_over_limit', { celsius: '63', limit: '60' }), '63°C, ponad limit 60°C'],
  ['warning', '54°C', R('temperature_high', { celsius: '54' }), '54°C'],
  ['warning', '1 UDMA CRC errors (cable/backplane)', R('crc_errors', { count: '1' }), '1 CRC'],
  ['warning', '87% worn', R('wear', { pct: '87' }), 'zużycie 87%'],
  ['critical', 'ZFS reports this disk FAULTED', R('zfs_faulted'), 'ZFS: awaria (FAULTED)'],
  ['critical', 'ZFS reports this disk UNAVAIL', R('zfs_unavail'), 'ZFS: niedostępny (UNAVAIL)'],
];

for (const [health, sentence, reason, label] of SERVER_REASONS) {
}

// ---------------------------------------------------------------------------
// Wave 7 - targets in the fleet figures (M7 / MAJOR 11), the services chip
// over iSCSI / NVMe-oF, `armed_until` (MAJOR 17) and the n18c overlay
// (MAJOR 23).
// ---------------------------------------------------------------------------

function target(overrides) {
  return {
    targetId: 't1', name: 'vm-store', protocol: 'iscsi', wwn: 'iqn.2026-09.local.tentaflow:vega.vm-store', enabled: true,
    luns: [{ index: 0, source: 'tank/vm-store', devicePath: '/dev/zvol/tank/vm-store', sizeBytes: 2e12, thin: false }],
    portals: [{ interface: 'storage0', address: '10.10.0.5', port: 3260, transport: 'tcp' }],
    auth: { method: 'chap', username: 'u' }, initiators: ['iqn.1994-05.com.redhat:a', 'iqn.1994-05.com.redhat:b'],
    portGroups: [], sessions: 2, sessionsKnown: true, state: 'active', stateDetail: '', stateReasons: [], createdAt: '', updatedAt: '',
    ...overrides,
  };
}

