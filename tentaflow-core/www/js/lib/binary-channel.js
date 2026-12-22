// ============ File: binary-channel.js - Connection lifecycle for browser-only binary channels ============

import { ApiBinary } from '/js/protocol/api-binary-shim.js';

export function browserTransport(wasm, variant) {
  const frameListeners = new Set();
  const lifecycleListeners = new Set();
  let client = null;
  let unsubscribe = null;
  const attach = (next) => {
    if (client === next) return;
    if (unsubscribe) unsubscribe();
    client = next;
    unsubscribe = next.addUnsolicitedListener(({ body }) => {
      if (!body || body._variant !== variant) return;
      for (const cb of frameListeners) cb(body.value);
    });
  };
  const emit = (type) => {
    for (const cb of lifecycleListeners) cb(type);
  };
  ApiBinary.onLifecycle((event) => {
    if (!event) return;
    if (event.type === 'disconnected' || event.type === 'close') {
      emit('closed');
    } else if (event.type === 'open') {
      // Handles of the previous connection are gone even when no
      // `disconnected` was seen (a replaced client).
      emit('open');
      ApiBinary.client().then(attach).catch(() => {});
    }
  });
  return {
    attach,
    isOpen: () => !!client && client.connected === true && !!client.transport?.isOpen?.(),
    renew: () => ApiBinary.reconnectNow(),
    send(body) {
      client._send(wasm.encodeEnvelopeDirect(
        BigInt(client.nextCorrelationId()),
        BigInt(client.takeSequence()),
        wasm.messageKind().META_HEARTBEAT,
        body,
      ));
    },
    onFrame(cb) {
      frameListeners.add(cb);
      return () => frameListeners.delete(cb);
    },
    onLifecycle(cb) {
      lifecycleListeners.add(cb);
      return () => lifecycleListeners.delete(cb);
    },
  };
}
