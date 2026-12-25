// =============================================================================
// Plik: protocol/profiling.js
// Opis: Wysokopoziomowe helpery dla par request/response multi-source
//       profilingu (V2). Buduja frame przez codec.encode.profiling*Request,
//       dispatchuja przez ApiBinary i zwracaja zdekodowany body. Field names
//       zwracane przez wasm-glue sa juz w camelCase (sessionId, entries,
//       tarballBytes, envelope, info, ...). `scope` to obiekt zgodny z
//       `ProfileScope`:
//         {
//           sources: u32 (bitmask ProfileSourceFlags),
//           gpuTargets: 'all' | 'none' | { indices: number[] }
//                                        | { byVendor: 'nvidia'|'amd'|... },
//           cpuSamplingHz: u32,
//           target: 'system_wide' | 'own_process' | { pid: u32 },
//           durationSeconds: u32 (0 == manual stop),
//           label: string,
//         }
// =============================================================================

import { ApiBinary } from './api-binary-shim.js';

/**
 * Start nowej sesji multi-source profilingu.
 *
 * @param {object} args
 * @param {string} args.nodeId - endpoint id nodu, na ktorym ma sie uruchomic
 *                               sesja (dla local node mozna podac wlasny id).
 * @param {object} args.scope - patrz naglowek pliku (ProfileScope).
 * @param {string} args.label - przyjazna etykieta sesji (max 128 chars,
 *                              bez control chars; walidowane po stronie backend).
 * @param {string|null=} args.elevationPassword - sudo/admin password gdy
 *                              ktorykolwiek collector wymaga elevation; `null`
 *                              jesli nie podano.
 * @param {number|null=} args.restartService - a service of that server to start
 *                              again during the measurement: what NVIDIA cards
 *                              compute is seen only in programs started then.
 * @returns {Promise<{
 *   sessionId: string,
 *   startedAtUnixNs: number,
 *   collectorsStarted: string[],
 *   collectorsSkipped: Array<{id: string, reason: string}>,
 * }>}
 */
export async function profilingStart({ nodeId, scope, label, elevationPassword, restartService }) {
  return ApiBinary.one('profilingStartRequest', {
    nodeId,
    scope,
    label,
    elevationPassword: elevationPassword == null ? null : elevationPassword,
    restartService: restartService ?? null,
  });
}

/**
 * Wczesniejsze zatrzymanie aktywnej sesji.
 *
 * @returns {Promise<{ sessionId: string }>} the report can be read once
 *          `profilingActiveInfo` says that nothing is going on.
 */
export async function profilingStop({ nodeId, sessionId }) {
  return ApiBinary.one('profilingStopRequest', { nodeId, sessionId });
}

/**
 * Lista sesji widocznych na nodzie (FIFO). Kazda pozycja:
 *   { sessionId, label, startedAt: string, durationNs, kind,
 *     collectorsUsed: string[], sizeBytes }.
 *
 * @returns {Promise<{ nodeId: string, entries: Array<object> }>}
 */
export async function profilingSessions({ nodeId }) {
  return ApiBinary.one('profilingSessionsRequest', { nodeId });
}

/**
 * Pobranie raportu sesji.
 *
 * @returns {Promise<{ report: object }>}
 */
export async function profilingReport({ nodeId, sessionId }) {
  return ApiBinary.one('profilingReportRequest', { nodeId, sessionId });
}

/**
 * Usuniecie sesji (raw + parsed) na nodzie.
 *
 * @returns {Promise<{ sessionId: string, deleted: boolean }>}
 */
export async function profilingDelete({ nodeId, sessionId }) {
  return ApiBinary.one('profilingDeleteRequest', { nodeId, sessionId });
}

/**
 * Pobranie tarballu (.tar.gz) z manifest.json + summary.bin + raw/.
 *
 * @returns {Promise<{ sessionId: string, filename: string, tarballBytes: Uint8Array }>}
 */
export async function profilingDownload({ nodeId, sessionId }) {
  return ApiBinary.one('profilingDownloadRequest', { nodeId, sessionId });
}

/**
 * Info o aktywnej sesji na nodzie. `info: null` = brak aktywnej sesji.
 * Aktywne info zawiera m.in. plannedDurationNs / elapsedNs / collectorsRunning.
 *
 * @returns {Promise<{ info: object | null }>}
 */
export function profilingActiveInfo({ nodeId }) {
  // The banner and the recording pill poll the same node every second; a request
  // already in flight answers both instead of sending the same one twice.
  let pending = activeInfoInFlight.get(nodeId);
  if (!pending) {
    pending = ApiBinary.one('profilingActiveInfoRequest', { nodeId })
      .finally(() => activeInfoInFlight.delete(nodeId));
    activeInfoInFlight.set(nodeId, pending);
  }
  return pending;
}

const activeInfoInFlight = new Map();

/**
 * Walidacja sudo password (bez utrwalania) przez binary protocol.
 * Reason tags: ok | empty | bad_password | not_allowed | no_sudo | timeout |
 * not_needed | failed.
 *
 * @returns {Promise<{ ok: boolean, message: string, reason: string }>}
 */
export async function profilingValidateSudo({ nodeId, password }) {
  return ApiBinary.one('profilingValidateSudoRequest', {
    nodeId: nodeId ?? '',
    password,
  });
}

/**
 * What can be measured on a server, the programs it takes and how an
 * installation goes.
 *
 * @returns {Promise<{ collectors: Array<object>, programs: Array<object>, install: object | null, machine: object, root: boolean }>}
 */
export async function profilingCollectorsStatus({ nodeId } = {}) {
  return ApiBinary.one('profilingCollectorsStatusRequest', { nodeId: nodeId ?? '' });
}

/** Installs programs of `profilingCollectorsStatus().programs` on a server, in the background. */
export async function profilingInstall({ nodeId, programs, password }) {
  return ApiBinary.one('profilingInstallRequest', { nodeId: nodeId ?? '', programs, elevationPassword: password });
}

/** The sources of a server as the window that starts a measurement takes them. */
export async function profilingSources(nodeId) {
  const { collectors = [] } = await profilingCollectorsStatus({ nodeId });
  return collectors.map((one) => ({
    id: one.id,
    label: one.name || one.id,
    description: one.note || '',
    flags: one.flags,
    status: !one.available ? 'unavailable' : one.needsSudo ? 'needs_sudo' : 'available',
  }));
}
