// =============================================================================
// Plik: tests/e2e/mesh-pairing.spec.js
// Opis: Testy E2E parowania nodow mesh - 4 nody na roznych portach.
//       Testuje pelny flow: discovery, parowanie PIN, TrustedKeysSync,
//       cofniecie zaufania z propagacja, re-pair, rate limiting.
// =============================================================================

// Wylacz weryfikacje TLS dla self-signed certs
process.env.NODE_TLS_REJECT_UNAUTHORIZED = '0';

const { test, expect } = require('@playwright/test');
const { spawn } = require('child_process');
const path = require('path');
const fs = require('fs');
const { HOST_IP, meshDriver } = require('./helpers/mesh-driver');

const { BINARY } = require('./helpers/spawn');

const CONFIGS = {
  A: { port: 18091, config: 'config-node-a.toml', db: '/tmp/e2e-node-a.db' },
  B: { port: 18092, config: 'config-node-b.toml', db: '/tmp/e2e-node-b.db' },
  C: { port: 18093, config: 'config-node-c.toml', db: '/tmp/e2e-node-c.db' },
  D: { port: 18094, config: 'config-node-d.toml', db: '/tmp/e2e-node-d.db' },
};

let processes = {};

function baseUrl(node) {
  return `https://127.0.0.1:${CONFIGS[node].port}`;
}

// Every node is driven the way the dashboard drives it: a browser page logged in
// through the UI, then binary-protocol requests through the page's own transport.
// There is no REST surface for mesh administration.
const { loginAsAdmin } = require('./helpers/auth');

const pages = {};
const { call, callOk, sleep, pairNodes, waitForTrust, peerAddresses, getPendingPairings } = meshDriver(pages, CONFIGS);

// Pomocnik: poczekaj az serwer odpowie
async function waitForServer(node, maxWaitMs = 30000) {
  const start = Date.now();
  while (Date.now() - start < maxWaitMs) {
    try {
      const res = await fetch(`${baseUrl(node)}/`);
      if (res.ok) return;
    } catch { /* serwer jeszcze nie wstal */ }
    await new Promise(r => setTimeout(r, 500));
  }
  throw new Error(`Node ${node} nie uruchomil sie w ${maxWaitMs}ms`);
}

// Pomocnik: uruchom node
function startNode(name) {
  const cfg = CONFIGS[name];
  // Usun stara baze i pliki WAL/SHM
  for (const suffix of ['', '-wal', '-shm']) {
    try { fs.unlinkSync(cfg.db + suffix); } catch {}
  }
  // Each node needs its own home: the ledger store locks its directory and the
  // signing keys live there, so nodes sharing the default home break each other.
  const home = path.join(__dirname, '../../.runtime/e2e-home', `mesh-pairing-${name}`);
  fs.rmSync(home, { recursive: true, force: true });
  fs.mkdirSync(home, { recursive: true });
  const proc = spawn(BINARY, [
    '-c', path.join(__dirname, cfg.config),
    '--db', cfg.db,
  ], {
    env: { ...process.env, RUST_LOG: 'warn', TENTAFLOW_HOME: home },
  });
  proc.stderr.on('data', d => process.stderr.write(`[${name}] ${d}`));
  processes[name] = proc;
  return proc;
}

// Pomocnik: zatrzymaj node
function stopNode(name) {
  if (processes[name]) {
    processes[name].kill('SIGTERM');
    processes[name] = null;
  }
}

test.describe.serial('Mesh Pairing E2E - 4 nodes', () => {
  const nodeIds = {};
  const NAMES = ['A', 'B', 'C', 'D'];

  test.beforeAll(async ({ browser }) => {
    test.skip(!HOST_IP, 'no routable IPv4 address on this host');
    for (const name of NAMES) startNode(name);
    await Promise.all(NAMES.map((name) => waitForServer(name)));

    for (const name of NAMES) {
      pages[name] = await browser.newPage({ ignoreHTTPSErrors: true });
      await loginAsAdmin(pages[name], { port: CONFIGS[name].port });
      nodeIds[name] = (await callOk(name, 'meshIdentityRequest', {}, { one: true })).nodeId;
    }
  });

  test.afterAll(async () => {
    for (const name of NAMES) {
      await pages[name]?.close();
      stopNode(name);
    }
    await sleep(2000);
  });

  test('2. basic pair between A and B', async () => {
    expect(await pairNodes('A', 'B', nodeIds)).toBe(true);
    expect(await waitForTrust('A', nodeIds.B)).toBe(true);
    expect(await waitForTrust('B', nodeIds.A)).toBe(true);
  });

  test('3. hub pairing: A pairs C, B sees C via TrustedKeysSync', async () => {
    expect(await pairNodes('A', 'C', nodeIds)).toBe(true);
    expect(await waitForTrust('A', nodeIds.C)).toBe(true);
    expect(await waitForTrust('B', nodeIds.C)).toBe(true);
    expect(await waitForTrust('C', nodeIds.B)).toBe(true);
  });

  test('4. A pairs D, all 4 nodes trust each other', async () => {
    expect(await pairNodes('A', 'D', nodeIds)).toBe(true);
    await sleep(5000);
    for (const from of NAMES) {
      for (const to of NAMES) {
        if (from === to) continue;
        expect(await waitForTrust(from, nodeIds[to])).toBe(true);
      }
    }
  });

  test('7. trust required for send_command', async () => {
    const trusted = await call('A', 'meshNodeCommandRequest', {
      nodeId: nodeIds.B, command: 'list_containers', args: [],
    });
    // A refusal for lack of trust is PolicyDenied; Docker being
    // unavailable on the peer is not one.
    expect(`${trusted.error ?? ''} ${trusted.code ?? ''}`).not.toMatch(/PolicyDenied/);

    await callOk('A', 'meshTrustRevokeRequest', { nodeId: nodeIds.D });
    await sleep(3000);

    const untrusted = await call('A', 'meshNodeCommandRequest', {
      nodeId: nodeIds.D, command: 'list_containers', args: [],
    });
    expect(untrusted.error).toBeTruthy();
    expect(`${untrusted.error} ${untrusted.code}`).toMatch(/PolicyDenied/);
  });

  test('8. PIN rate limiting', async () => {
    const start = await call('A', 'meshPairingStartRequest', {
      remoteAddress: nodeIds.D,
      remoteAddresses: peerAddresses('D'),
    });
    expect(start.error).toBeUndefined();

    let pending = null;
    for (let i = 0; i < 15 && !pending; i++) {
      pending = (await getPendingPairings('D')).find((p) => p.remoteNodeId === nodeIds.A);
      if (!pending) await sleep(1000);
    }
    expect(pending).toBeTruthy();

    // A wrong PIN is refused as an authentication failure.
    for (let i = 0; i < 3; i++) {
      const r = await call('D', 'meshPairingConfirmRequest', { pairId: nodeIds.A, pin: '000000' });
      expect(r.error).toBeTruthy();
      expect(String(r.code)).not.toMatch(/rate/i);
    }
    // The fourth attempt hits the limiter.
    const limited = await call('D', 'meshPairingConfirmRequest', { pairId: nodeIds.A, pin: '000000' });
    expect(`${limited.error} ${limited.code}`).toMatch(/rate|too many|retry/i);
  });

  test('10. PIN not leaked in pending response', async () => {
    const start = await call('B', 'meshPairingStartRequest', {
      remoteAddress: nodeIds.D,
      remoteAddresses: peerAddresses('D'),
    });
    test.skip(Boolean(start.error), `pairing blocked: ${start.error}`);
    expect(start.value.pin).toMatch(/^\d{6}$/);

    await sleep(2000);
    const incoming = (await getPendingPairings('D')).filter((p) => p.remoteNodeId === nodeIds.B);
    for (const entry of incoming) {
      expect(entry.pin ?? null).toBeNull();
    }
  });
});
