// ============ File: mesh-driver.js - Pair test nodes through their dashboard sessions. ============
const os = require('os');

// Pairing refuses loopback and link-local peer addresses, so the nodes reach each
// other through the host's first routable IPv4 address (they bind 0.0.0.0).
const HOST_IP = Object.values(os.networkInterfaces()).flat()
  .find((i) => i && i.family === 'IPv4' && !i.internal && !i.address.startsWith('169.254.'))?.address;

function meshDriver(pages, CONFIGS) {
  function peerAddresses(node) {
    return [`${HOST_IP}:${CONFIGS[node].port}`];
  }

  // Runs one protocol call inside the node's page. A refusal comes back as data
  // ({ error, code }) so a spec can assert on the exact refusal.
  async function call(node, kind, args = {}, { list = null, one = false } = {}) {
    return pages[node].evaluate(async ({ kind, args, list, one }) => {
      const { ApiBinary } = await import('/js/protocol/api-binary-shim.js');
      try {
        const value = list
          ? await ApiBinary.list(kind, { ...args, arrayKey: list })
          : one ? await ApiBinary.one(kind) : await ApiBinary.action(kind, args);
        return { value };
      } catch (e) {
        return { error: String(e?.message ?? e), code: e?.code ?? null };
      }
    }, { kind, args, list, one });
  }

  async function callOk(node, kind, args, opts) {
    const r = await call(node, kind, args, opts);
    if (r.error) throw new Error(`${node} ${kind}: ${r.error} (${r.code})`);
    return r.value;
  }

  const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

  async function getTrustedNodes(node) {
    const nodes = await callOk(node, 'meshNodeListRequest', {}, { list: 'nodes' });
    return nodes.filter((n) => n.source === 'trusted').map((n) => n.nodeId);
  }

  async function getPendingPairings(node) {
    return callOk(node, 'meshPendingListRequest', {}, { list: 'pending' });
  }

  // The initiator starts pairing and receives the PIN; the responder confirms it.
  // Retried while the peer connection is not up yet.
  async function pairNodes(initiator, responder, ids) {
    let start = null;
    for (let attempt = 0; attempt < 10; attempt++) {
      start = await call(initiator, 'meshPairingStartRequest', {
        remoteAddress: ids[responder],
        remoteAddresses: peerAddresses(responder),
      });
      console.log(`[pair] ${initiator}->${responder} start (${attempt + 1}): ${start.error ?? 'ok'}`);
      if (!start.error) break;
      await sleep(2000);
    }
    if (start.error) return false;
    const pin = start.value.pin;
    if (start.value.completed) return true;

    let pending = null;
    for (let i = 0; i < 20 && !pending; i++) {
      pending = (await getPendingPairings(responder)).find((p) => p.remoteNodeId === ids[initiator]);
      if (!pending) await sleep(1000);
    }
    if (!pending) return false;

    const confirm = await call(responder, 'meshPairingConfirmRequest', { pairId: ids[initiator], pin });
    console.log(`[pair] ${responder} confirm: ${confirm.error ?? 'ok'}`);
    return !confirm.error;
  }

  async function waitForTrust(node, targetNodeId, timeoutMs = 20000) {
    const start = Date.now();
    while (Date.now() - start < timeoutMs) {
      if ((await getTrustedNodes(node)).includes(targetNodeId)) return true;
      await sleep(1000);
    }
    return false;
  }

  return { call, callOk, sleep, pairNodes, waitForTrust, peerAddresses, getPendingPairings };
}

module.exports = { HOST_IP, meshDriver };
