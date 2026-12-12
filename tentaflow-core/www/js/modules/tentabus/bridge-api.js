// ===== File: modules/tentabus/bridge-api.js - the bridge calls of one instance, in one place =====
//
// `call(kind, request)` is the screen's `busCall` (it strips the envelope and
// returns the answer's own fields); `instanceId` is read when a call is made,
// never kept, so a call after the screen moved to another instance cannot
// address the old one. Every update carries the stored `updatedAtMs` the page
// last read (the server refuses a stale one: `bus.bridge_changed`) and every
// route with its id.

import { buildUpdateConfig } from '/js/modules/tentabus/bridge-model.js';
import { partialSave } from '/js/modules/tentabus/windows.js';

export function bridgeApi({ call, instanceId }) {
  const id = () => instanceId();
  return {
    list: () => call('busBridgeListRequest', { instanceId: id() }),
    get: (bridgeId) => call('busBridgeGetRequest', { instanceId: id(), bridgeId }).then((r) => r.bridge),
    create: (config, confirmUnencrypted = false) => call('busBridgeCreateRequest', { instanceId: id(), config, confirmUnencrypted }).then((r) => r.bridge),
    /** `override` = `{ endpoint, tls, auth, limits, routes }` over the stored detail (see `buildUpdateConfig`). */
    update: (detail, override, confirmUnencrypted = false) => call('busBridgeUpdateRequest', {
      instanceId: id(),
      bridgeId: detail.bridgeId,
      config: buildUpdateConfig(detail, override),
      expectedUpdatedAtMs: detail.updatedAtMs,
      confirmUnencrypted,
    }),
    remove: (bridgeId, confirmName) => call('busBridgeDeleteRequest', { instanceId: id(), bridgeId, confirmName }).then((r) => r.removal),
    setEnabled: (bridgeId, enabled) => call('busBridgeSetEnabledRequest', { instanceId: id(), bridgeId, enabled }).then((r) => r.bridge),
    /** `active` false switches the bridge's own key off (the bridge then reports `key_disabled`), true on again. Answers the detail. */
    keySetActive: (bridgeId, active) => call('busBridgeKeySetActiveRequest', { instanceId: id(), bridgeId, active }).then((r) => r.bridge),
    /** Moves the read position of an in route of a Kafka bridge: `to` is 'earliest', 'latest' or 'timestamp' (then `atMs`). Answers `{ routeId, epoch, positions, previous }`; `preview` asks Kafka and the saved position and writes nothing (epoch 0). */
    cursorReset: (bridgeId, routeId, to, atMs = null, preview = false) => call('busBridgeCursorResetRequest', { instanceId: id(), bridgeId, routeId, to, atMs, preview }),
    secretSet: (bridgeId, name, value) => call('busBridgeSecretSetRequest', { instanceId: id(), bridgeId, name, value }).then((r) => r.secrets),
    secretClear: (bridgeId, name) => call('busBridgeSecretClearRequest', { instanceId: id(), bridgeId, name }).then((r) => r.secrets),
    routeSet: (detail, route) => call('busBridgeRouteSetRequest', {
      instanceId: id(), bridgeId: detail.bridgeId, route, expectedUpdatedAtMs: detail.updatedAtMs,
    }),
    routeRemove: (detail, routeId) => call('busBridgeRouteRemoveRequest', {
      instanceId: id(), bridgeId: detail.bridgeId, routeId, expectedUpdatedAtMs: detail.updatedAtMs,
    }),
    status: (bridgeId, { history = false, journal = false } = {}) => call('busBridgeStatusRequest', {
      instanceId: id(), bridgeId, includeHistory: history, includeJournal: journal,
    }),
    /** Tests a stored bridge (`bridgeId`) or a draft config with the secrets typed so far. */
    test: ({ bridgeId = null, draft = null, secrets = [] }) => call('busBridgeTestRequest', {
      instanceId: id(), bridgeId, draft, secrets,
    }),
  };
}

/** Adds the routes (1 or 2) of a draft one by one, each against the `updatedAtMs` the last answer returned. Returns the last detail. */
export async function setRoutesSequentially(api, detail, routes) {
  let current = detail;
  const kinds = routes.map((r) => `route_${r.direction === 'in' ? 'in' : 'out'}`);
  for (let i = 0; i < routes.length; i += 1) {
    try {
      const answer = await api.routeSet(current, routes[i]);
      current = answer.bridge;
    } catch (err) {
      if (i === 0) throw err;
      throw partialSave({ bridge: current }, kinds.slice(0, i), kinds.slice(i), err);
    }
  }
  return current;
}
