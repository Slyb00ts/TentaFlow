// ===== File: modules/tentabus/bridge-model.js - the bridges to outside systems (TB-07 M5-UI-1): what the screens know, no DOM =====
//
// PLAN-M5-MOSTKI.md sections 15 and 16. The wire speaks in tokens (`running`,
// `access_refused`, `bus.bridge_changed`) and in opaque JSON sections
// (`endpointJson`, a route's `externalJson`); this file turns them into what
// the screens show and back into what the server takes: the state words, the
// blockers, the rights a route gives its key, the draft of a connection or a
// route and the config it makes (section 16.7 of the plan, value by value),
// the loop rule, the test steps and the refusals in plain words.
// Secrets are never part of a config: they travel on their own
// (`BridgeSecretSet`) and no function here keeps one.

import { I18n } from '/js/i18n.js';

export const TB = (key, params) => I18n.t(`tentabus_bridges.${key}`, params);

const KIND_LABELS = { mqtt: 'MQTT', kafka: 'Kafka', amqp: 'RabbitMQ', mllp: 'HL7 v2 (MLLP)' };
export const kindLabel = (kind) => (kind === 'message_log' ? TB('kind.message_log') : KIND_LABELS[kind] || String(kind || ''));

/** `model::MAX_NAME_CHARS`. */
export const BRIDGE_NAME_MAX = 48;
/** `model::MAX_ROUTES`. */
export const MAX_ROUTES = 64;

const num = (v) => Number(v) || 0;
const parseJson = (text) => {
  if (text == null || String(text).trim() === '') return null;
  try { return JSON.parse(text); } catch { return null; }
};
const object = (value) => (value && typeof value === 'object' && !Array.isArray(value) ? value : {});

// ---------------------------------------------------------------------------
// State words
// ---------------------------------------------------------------------------

const STATE_TONES = {
  running: 'ok',
  idle: 'neutral',
  reconnecting: 'warn',
  access_refused: 'err',
  key_disabled: 'err',
  key_missing: 'err',
  paused_by_admin: 'warn',
  bridge_disabled: 'neutral',
  environment_mismatch: 'warn',
  config_invalid: 'err',
  driver_unavailable: 'err',
  waiting_for_replication: 'warn',
  starting: 'warn',
  waiting_for_secret: 'warn',
  no_report: 'neutral',
};
const PROBLEM_STATES = new Set(['reconnecting', 'access_refused', 'key_disabled', 'key_missing', 'config_invalid', 'driver_unavailable', 'environment_mismatch']);
const PAUSED_STATES = new Set(['bridge_disabled', 'paused_by_admin']);

/** The chip tone of a `BridgeState` token (`no_report` included). */
// After "Włącz mostek" (or turning the key on) the status takes ten to twenty seconds to catch up. Until it does, a state that
// still says "wstrzymany" or "klucz wyłączony" reads "uruchamia się" - client side only, for a short window, never a server state.
export const STARTING_WINDOW_MS = 20_000;
export const STARTING_FAST_POLL_MS = 1000;
const STATES_BEFORE_START = new Set(['bridge_disabled', 'key_disabled']);

/** Whether a start made at `startedAtMs` still has its window open. */
export const startingOpen = (startedAtMs, nowMs = Date.now()) => Number(startedAtMs) > 0 && nowMs - Number(startedAtMs) < STARTING_WINDOW_MS;

/** `state` as shown while a start is pending: `starting` when it still holds the state from before the start. */
export const stateWhileStarting = (state, startedAtMs, nowMs = Date.now()) => (startingOpen(startedAtMs, nowMs) && STATES_BEFORE_START.has(state) ? 'starting' : state);

/** The list row with its state as shown while a start is pending (the same object when nothing changes). */
export function rowWhileStarting(row, startedAtMs, nowMs = Date.now()) {
  const shown = stateWhileStarting(row?.state, startedAtMs, nowMs);
  return shown === row?.state ? row : { ...row, state: shown };
}

/** A status answer with the states of its nodes and of their routes as shown while a start is pending. */
export function statusWhileStarting(status, startedAtMs, nowMs = Date.now()) {
  if (!status || !startingOpen(startedAtMs, nowMs)) return status;
  return { ...status, status: (status.status || []).map((n) => (n.stale ? n : { ...n, state: stateWhileStarting(n.state, startedAtMs, nowMs), routes: (n.routes || []).map((r) => ({ ...r, state: stateWhileStarting(r.state, startedAtMs, nowMs) })) })) };
}

// A node that has the bridge and not yet its password (the secrets reach the other nodes a little after the bridge row) reports
// `idle` with `secret_awaited`; it reads "czeka na sekret", not a quiet bridge - client side only, never a server state.
/** `state` as shown, from the state and the detail code the server sent with it. */
export const shownState = (state, detailCode) => (state === 'idle' && detailCode === 'secret_awaited' ? 'waiting_for_secret' : state);

/** The list row with its state as shown (the same object when nothing changes). */
export function rowAsShown(row) {
  const shown = shownState(row?.state, row?.stateDetailCode);
  return shown === row?.state ? row : { ...row, state: shown };
}

export const stateTone = (state) => STATE_TONES[state] || 'neutral';
/** The chip text of a state; an unknown token is said to be unknown, never printed. */
export const stateLabel = (state) => TB(`state.${STATE_TONES[state] ? state : 'unknown'}`);
/** A bridge that should run and cannot (the filter "Z problemami", the overview alert). */
export const isProblem = (b) => PROBLEM_STATES.has(b?.state);
/** A bridge that is paused: switched off, or one of its routes paused from Odbiorcy. */
export const isPaused = (b) => b?.enabled === false || PAUSED_STATES.has(b?.state);

export const BRIDGE_FILTERS = ['all', 'problems', 'paused'];

/** The list rows of one filter and one search text, and the count of each filter. */
export function filterBridges(bridges, { filter = 'all', query = '' } = {}) {
  const list = bridges || [];
  const q = String(query || '').trim().toLowerCase();
  const counts = {
    all: list.length,
    problems: list.filter(isProblem).length,
    paused: list.filter(isPaused).length,
  };
  const inFilter = (b) => filter === 'all' || (filter === 'problems' ? isProblem(b) : isPaused(b));
  const matches = (b) => !q || b.name.toLowerCase().includes(q) || b.address.toLowerCase().includes(q) || kindLabel(b.kind).toLowerCase().includes(q);
  return { rows: list.filter((b) => inFilter(b) && matches(b)).sort((a, b) => a.name.localeCompare(b.name)), counts };
}

/** "mqtt.szpital.local:8883 +2" - the first host as the server sends it, the others counted. */
export function addressText(b) {
  // A journal that writes to a file of every node has no server to name.
  if (b.kind === 'message_log' && !b.address) return TB('journal.file_address');
  const extra = num(b.extraHosts);
  return `${b.address || '-'}${extra > 0 ? ` +${extra}` : ''}`;
}

/** The direction of a bridge from its route counts: 'out' | 'in' | 'both' | null (no routes). */
export function directionOf(b) {
  const out = num(b.routesOut) > 0;
  const inn = num(b.routesIn) > 0;
  if (out && inn) return 'both';
  return out ? 'out' : inn ? 'in' : null;
}

export const DIRECTION_ARROWS = { out: '↑', in: '↓', both: '↕' };

/**
 * Messages per second of a bridge between two reads of the list: the server
 * sends counters, not rates. `null` while there is no second read, when the
 * newest report is not newer than the last one (the figure stands) or a counter
 * went backwards (a node restarted).
 */
export function rateBetween(prev, cur) {
  if (!prev || !cur) return null;
  const secs = (num(cur.reportedAtMs) - num(prev.reportedAtMs)) / 1000;
  const delta = num(cur.msgsTotal) - num(prev.msgsTotal);
  if (!(secs > 0) || delta < 0) return null;
  return delta / secs;
}

/**
 * The bridges that need a person: refused login, disabled key, reconnecting,
 * broken configuration; and the ones paused from the start. Used by the list
 * banner and the overview alerts.
 */
export function problemBridges(bridges) {
  return (bridges || []).filter(isProblem).sort((a, b) => a.name.localeCompare(b.name));
}

/** The tile of the overview: how many run of how many, and what the rest do. */
export function overviewTile(bridges) {
  const list = bridges || [];
  const running = list.filter((b) => b.state === 'running').length;
  const refused = list.filter((b) => b.state === 'access_refused').length;
  const keyOff = list.filter((b) => b.state === 'key_disabled' || b.state === 'key_missing').length;
  const paused = list.filter((b) => isPaused(b)).length;
  const other = list.filter((b) => isProblem(b) && !['access_refused', 'key_disabled', 'key_missing'].includes(b.state)).length;
  return { total: list.length, running, refused, keyOff, paused, other, problems: list.filter(isProblem).length };
}

// ---------------------------------------------------------------------------
// Errors a bridge reports
// ---------------------------------------------------------------------------

export const KNOWN_ERRORS = new Set([
  'auth_refused', 'client_id_refused', 'protocol_version', 'server_unavailable', 'tls_certificate', 'tls_handshake', 'network', 'timeout', 'protocol',
  'topic_not_authorized', 'subscribe_refused', 'subscribe_downgraded', 'message_too_large', 'payload_too_large', 'source_dropped', 'route_invalid',
  'connect', 'closed', 'io', 'ack', 'config_invalid', 'tls_invalid', 'address_not_allowed', 'address_unresolved',
  'bridge_rejected', 'mapping', 'bridge_delivery_failed',
  'exchange_not_found', 'queue_not_found', 'declare_mismatch', 'vhost_not_allowed', 'queue_locked', 'broker_blocked',
  'driver_unavailable', 'topic_missing', 'topic', 'offset_gap', 'access_denied', 'environment', 'open_consumer', 'fetch', 'send', 'delivery', 'delivery_failure', 'publish',
  'topic_not_found', 'partition_not_found', 'too_many_partitions', 'source_gap', 'source_reset', 'cursor_lost', 'cursor_read', 'cursor_write', 'sasl_mechanism',
  'clock_skew', 'topic_required', 'invalid_topic_name', 'epoch_regressed', 'stream_id_collision',
  // A message journal (PostgreSQL or a file of the node).
  'content_needs_rule', 'rule_conceals_nothing',
  'file_busy', 'file_corrupt', 'file_error', 'file_unavailable', 'journal_file_limit', 'journal_maintenance_failed', 'journal_rule_conceals_nothing',
  'journal_schema_newer', 'maintenance_permission_denied', 'partition_missing', 'permission_denied', 'table_missing',
  // A hospital system over MLLP: who connects, the port of this computer, and what the other side answered.
  'message_refused', 'peer_not_allowed', 'too_many_connections', 'peer_tls', 'port_in_use', 'address_not_here', 'port_not_allowed', 'port_not_opened', 'port_closed', 'hung_up',
]);

/** A short stable token the runtime reports, in words; an unknown token degrades to the generic line. */
export function errorText(code) {
  return TB(`last_error.${KNOWN_ERRORS.has(code) ? code : 'other'}`);
}

// ---------------------------------------------------------------------------
// What stops a bridge from being created
// ---------------------------------------------------------------------------

/** `BridgeList.blockers` that stop "Dodaj mostek": a list never probes, so `unchecked` is not one. */
export function blockingBlockers(blockers) {
  return (blockers || []).filter((b) => b.reason !== 'unchecked');
}

/** The nodes the list has not asked yet: said, but they do not hold the button. */
export function uncheckedBlockers(blockers) {
  return (blockers || []).filter((b) => b.reason === 'unchecked');
}

const BLOCKER_REASONS = new Set(['lacks_bridge_support', 'lacks_message_log_support', 'lacks_mllp_support', 'not_answering', 'unchecked', 'membership_unknown']);

/** One line for a blocker: "Serwer B ma starszą wersję…"; `nodeName(id)` names a node the server only gave an id. */
export function blockerLine(blocker, nodeName = (id, label) => label || id) {
  const reason = BLOCKER_REASONS.has(blocker.reason) ? blocker.reason : 'unknown';
  const node = nodeName(blocker.nodeId, blocker.nodeLabel) || blocker.nodeLabel || '';
  return TB(`blocker.${reason}`, { node });
}

/**
 * The refusal of a create: `bus.bridge_nodes_not_ready: <node>=<reason>,...`
 * as blockers (`nodeId` is whatever the server wrote before the `=`).
 */
export function parseNodesNotReady(message) {
  const m = /bus\.bridge_nodes_not_ready:\s*([^\n]*)/.exec(String(message || ''));
  if (!m) return [];
  return m[1].split(',').map((part) => part.trim()).filter(Boolean).map((part) => {
    const at = part.lastIndexOf('=');
    return at > 0 ? { nodeId: part.slice(0, at).trim(), nodeLabel: '', reason: part.slice(at + 1).trim() } : { nodeId: part, nodeLabel: '', reason: 'unknown' };
  });
}

// ---------------------------------------------------------------------------
// Refusals
// ---------------------------------------------------------------------------

export const BRIDGE_ERROR_CODES = [
  'bridge_not_found', 'bridge_name_taken', 'bridge_changed', 'bridge_immutable', 'bridge_invalid', 'bridge_tls_invalid', 'bridge_mapping_invalid',
  'bridge_confirm_name_mismatch', 'bridge_unencrypted_unconfirmed', 'bridge_nodes_not_ready', 'bridge_secret_too_large', 'bridge_route_not_found',
  'bridge_topic_not_hl7', 'bridge_corrupt', 'bridge_db_error', 'bridge_key_managed', 'bridge_key_protected', 'topic_used_by_bridge',
  'bridge_cursor_unreachable', 'bridge_cursor_unavailable', 'bridge_cursor_failed', 'bridge_cursor_conflict', 'bridge_cursor_access_refused',
  // The message journal: what a save of its route refuses, and what reading it answers.
  'bridge_content_needs_rule', 'bridge_content_conceals_nothing',
  'log_secret_unavailable', 'log_timeout', 'log_backend_error', 'log_not_a_journal', 'log_invalid_query', 'log_journal_config', 'log_node_timeout', 'log_key_unavailable', 'log_topic_denied',
  'log_environment_mismatch', 'log_node_unsupported', 'log_audit_failed', 'log_rights_mismatch',
];

/** The text key of a refusal: the ones of a move of the read position are worded with the move's window (`cursor.err.*`). */
export const bridgeErrorKey = (code) => (code.startsWith('bridge_cursor_') ? `cursor.err.${code.slice('bridge_cursor_'.length)}` : `errors.${code}`);

/** The stable `bus.<code>` of a refusal when it is one of the bridge screens' own, else `null`. */
export function bridgeErrorCode(message) {
  const m = /\bbus\.([a-z0-9_]+)/.exec(String(message || ''));
  return m && BRIDGE_ERROR_CODES.includes(m[1]) ? m[1] : null;
}

/**
 * The refusal as a person reads it, or `null` when it is not a bridge's.
 * `bus.bridge_invalid` names the field and a code (`<field>: <text> (<code>)`):
 * the code is worded when it is one of the known ones.
 */
export function bridgeErrorText(message, nodeName = (id) => id) {
  const code = bridgeErrorCode(message);
  if (!code) return null;
  const text = String(message || '');
  if (code === 'topic_used_by_bridge') {
    const m = /bus\.topic_used_by_bridge:\s*'([^']*)'\s+by\s+'([^']*)'/.exec(text);
    return TB('errors.topic_used_by_bridge', { topic: m?.[1] || '', bridge: m?.[2] || '' });
  }
  if (code === 'bridge_topic_not_hl7') return TB('errors.bridge_topic_not_hl7', { topic: /bus\.bridge_topic_not_hl7:\s*'([^']*)'/.exec(text)?.[1] || '' });
  if (code === 'bridge_nodes_not_ready') {
    const lines = parseNodesNotReady(text).map((b) => blockerLine(b, nodeName));
    return `${TB('errors.bridge_nodes_not_ready')}${lines.length ? ` ${lines.join(' ')}` : ''}`;
  }
  if (code === 'bridge_invalid') {
    const m = /\(([a-z0-9_]+)\)\s*$/.exec(text.split('\n')[0]);
    // A PostgreSQL journal without TLS that nobody allowed (TB-08 #22): the box that allows it is named.
    if (m?.[1] === 'unencrypted_not_allowed') return TC('encryption.not_allowed');
    const known = m && KNOWN_INVALID.has(m[1]) ? TB(`errors.invalid.${m[1]}`) : null;
    if (known) return known;
    const detail = bridgeErrorDetail(text).slice(0, 200);
    return detail ? `${TB('errors.bridge_invalid')} ${TB('errors.server_says', { detail })}` : TB('errors.bridge_invalid');
  }
  if (code === 'bridge_tls_invalid' || code === 'bridge_mapping_invalid') {
    const detail = bridgeErrorDetail(text).slice(0, 200);
    return detail ? `${TB(`errors.${code}`)} ${TB('errors.server_says', { detail })}` : TB(`errors.${code}`);
  }
  if (code === 'bridge_cursor_unreachable') {
    // `bus.bridge_cursor_unreachable: <code>`: why Kafka could not be asked, when the code is one we have words for.
    const why = /bus\.bridge_cursor_unreachable:\s*([a-z0-9_]+)/.exec(text)?.[1];
    return why && KNOWN_ERRORS.has(why) ? `${TB(bridgeErrorKey(code))} ${errorText(why)}.` : TB(bridgeErrorKey(code));
  }
  return TB(bridgeErrorKey(code));
}

/** What the server wrote after the code (the field and the reason): said after the plain words so "check the marked fields" can be followed. */
function bridgeErrorDetail(message) {
  const m = /\bbus\.bridge_(?:invalid|tls_invalid|mapping_invalid):\s*([^\n]*)/.exec(String(message || ''));
  return m ? m[1].trim() : '';
}

const KNOWN_INVALID = new Set(['in_qos2_unsupported', 'route_id_required', 'full_content_topic_mismatch', 'table_reserved']);

// ---------------------------------------------------------------------------
// Names, addresses and secrets
// ---------------------------------------------------------------------------

/** Why a name cannot be used (`model::validate_name`), or `null`: `empty`, `invalid`, `taken`. */
export function bridgeNameProblem(name, existing = []) {
  const s = String(name || '');
  if (!s) return 'empty';
  if (s.length > BRIDGE_NAME_MAX || !/^[a-z0-9](?:[a-z0-9-]*[a-z0-9])?$/.test(s)) return 'invalid';
  if (existing.includes(s)) return 'taken';
  return null;
}

/** `host` with the port the server shows ("mqtt.szpital.local:8883"). */
export const hostPort = (host, port) => (host ? `${host}${port ? `:${port}` : ''}` : '');

/**
 * The one host a draft names, or why not: `empty`, `invalid` (a scheme, a path, a login or a space in it; for Kafka also an
 * IPv6 address without brackets, which the server refuses), `port_range` (a port of its own outside 1..65535).
 */
export function hostProblem(host, kind = '') {
  const s = String(host || '').trim();
  if (!s) return 'empty';
  if (/[\s@/\\?#]/.test(s) || s.includes('://')) return 'invalid';
  if (kind === 'kafka' && !s.startsWith('[') && s.split(':').length > 2) return 'invalid';
  // A port typed into the address ("h:99999", "[::1]:0") is checked here, as the port field is.
  const embedded = /^\[[^\]]*\]:(\d+)$/.exec(s) || /^[^:[\]]+:(\d+)$/.exec(s);
  if (embedded && !(Number(embedded[1]) >= 1 && Number(embedded[1]) <= 65535)) return 'port_range';
  return null;
}

/** A port as a number in 1..65535, or `null`. */
export function portValue(raw) {
  const text = String(raw ?? '').trim();
  if (!/^\d{1,5}$/.test(text)) return null;
  const n = Number(text);
  return n >= 1 && n <= 65535 ? n : null;
}

/** The hosts of a stored endpoint as "host:port" lines for the form (a host without a port takes the endpoint's). */
export function endpointAddresses(endpoint) {
  const e = object(endpoint);
  const hosts = Array.isArray(e.hosts) ? e.hosts.map(String) : [];
  return { hosts, port: e.port == null ? null : num(e.port) };
}

/** `model::MAX_HOSTS`: the connection tries the hosts in order, the first that answers wins. */
export const MAX_HOSTS = 16;

/** Whether a host line names its own port ("h:1883", "[::1]:1883"); an IPv6 address without brackets has several colons and none. */
export const hostHasPort = (host) => /^\[[^\]]+\]:\d+$/.test(String(host).trim()) || (/^[^:]+:\d+$/.test(String(host).trim()));

/**
 * The `host:port` pairs an endpoint names as the server compares them (`supervisor::parse_hosts`: a host without its
 * own port takes the endpoint's, case ignored, order ignored); an endpoint that does not parse compares by its raw text.
 */
function endpointTargets(endpoint) {
  const e = object(endpoint);
  const defaultPort = Number.isInteger(e.port) && e.port > 0 && e.port <= 65535 ? e.port : null;
  const hosts = Array.isArray(e.hosts) ? e.hosts : [];
  const targets = [];
  for (const entry of hosts) {
    const text = typeof entry === 'string' ? entry.trim() : '';
    let host = text;
    let port = null;
    const bracket = /^\[([^\]]*)\](?::(.*))?$/.exec(text);
    if (bracket) { host = bracket[1]; port = bracket[2] ?? null; } else if (text.split(':').length === 2) { [host, port] = text.split(':'); }
    const resolved = port == null ? defaultPort : /^\d+$/.test(port) && Number(port) <= 65535 ? Number(port) : null;
    if (!text || resolved == null) return [`raw:${JSON.stringify(e.hosts ?? null)}:${JSON.stringify(e.port ?? null)}`];
    targets.push(`${host.toLowerCase()}:${resolved}`);
  }
  return targets.sort();
}

/** The endpoint section of a stored config as it is held (never rebuilt from a draft: a draft may not carry everything in it). */
export const endpointOf = (config) => object(parseJson(config?.endpointJson));

/** Whether two endpoints name different servers: the server then drops the stored secrets (`endpoint_targets` in `bus_bridge.rs`). */
export function hostsChanged(before, after) {
  // A port of this computer names nobody a secret could be sent to.
  if (object(before).role === 'listen' && object(after).role === 'listen') return false;
  return JSON.stringify(endpointTargets(before)) !== JSON.stringify(endpointTargets(after));
}

/** The problem of each extra host row (`null` = fine): the same check as the first host. */
export const extraHostProblems = (draft) => (draft.extraHosts || []).map((h) => hostProblem(h, draft.kind));

/** The addresses a draft names, as the form shows them: the first host and the extra ones, each with the port it will use. */
export function draftAddresses(draft) {
  const withPort = (h) => (hostHasPort(h) ? String(h).trim() : hostPort(String(h).trim(), draft.port));
  return [draft.host, ...(draft.extraHosts || [])].map((h) => String(h || '').trim()).filter(Boolean).map(withPort);
}

// ---------------------------------------------------------------------------
// MQTT connection: draft <-> config (PLAN-M5-MOSTKI.md 16.6, 16.7)
// ---------------------------------------------------------------------------

export const SECURITY_MODES = ['off', 'server', 'mutual'];
/** `endpoint.compression` of a Kafka bridge (the batches it sends; it reads every one of them). */
export const COMPRESSIONS = ['none', 'gzip', 'snappy', 'lz4', 'zstd'];
export const DEFAULT_COMPRESSION = 'lz4';
/** `endpoint.client_id` (`kafka::settings`): 1 to 255 characters of letters, digits, dot, underscore and hyphen. */
export const validClientId = (id) => /^[A-Za-z0-9._-]{1,255}$/.test(id);
export const MQTT_VERSIONS = ['auto', 'v5', 'v3'];
/** `tls.min_version`: not set (TLS 1.2 or 1.3), "1.2" (the same, written out) or "1.3" (TLS 1.3 only). */
export const TLS_MIN_VERSIONS = ['', '1.2', '1.3'];
/** The logins a kind offers: AMQP has no "bez logowania" (`none` is refused by the server); Kafka has no certificate login (mutual TLS goes with any of its logins). */
export const LOGIN_MODES = { mqtt: ['none', 'plain', 'external'], amqp: ['plain', 'external'], kafka: ['none', 'plain', 'scram256', 'scram512'], message_log: ['plain', 'external'], mllp: ['none'] };
/** The defaults and limits of a message journal (`journal::JournalSettings`). */
export const JOURNAL_DEFAULTS = { schema: 'tentabus', table: 'message_log', retentionDays: 30, maxFileMb: 1024 };
export const JOURNAL_LIMITS = { retentionDays: 3650, maxFileMb: 100 * 1024 * 1024 };
const JOURNAL_IDENTIFIER = /^[a-z_][a-z0-9_]{0,39}$/;
/** A journal that writes to a file of each node: no server, no login, no encryption to choose. */
export const isFileJournal = (draft) => draft.kind === 'message_log' && draft.backend === 'sqlite';
/** The `auth.mechanism` of a Kafka login, and back. */
const KAFKA_MECHANISMS = { none: 'none', plain: 'plain', scram256: 'scram_sha_256', scram512: 'scram_sha_512' };
const KAFKA_LOGINS = Object.fromEntries(Object.entries(KAFKA_MECHANISMS).map(([login, mechanism]) => [mechanism, login]));
/** Whether a login has a name and a password (everything but "bez logowania" and the client certificate). */
export const loginHasPassword = (login) => ['plain', 'scram256', 'scram512'].includes(login);
/** The settings the plan accepts but the mockups do not show, per kind: `[key, draft field, min, max, default]`. The AMQP heartbeat reuses the keep-alive field. */
export const ADVANCED_ENDPOINT = {
  mqtt: [
    ['keepalive_s', 'keepaliveS', 5, 1200, 30],
    ['session_expiry_s', 'sessionExpiryS', 60, 604_800, 3600],
    ['connect_timeout_ms', 'connectTimeoutMs', 1000, 120_000, 10_000],
    ['request_timeout_ms', 'requestTimeoutMs', 1000, 300_000, 30_000],
    ['max_inflight', 'maxInflight', 1, 10_000, 1000],
  ],
  message_log: [],
  amqp: [
    ['heartbeat_s', 'keepaliveS', 5, 1200, 30],
    ['connect_timeout_ms', 'connectTimeoutMs', 1000, 120_000, 10_000],
    ['request_timeout_ms', 'requestTimeoutMs', 1000, 300_000, 30_000],
  ],
  kafka: [
    ['batch_bytes', 'batchBytes', 1024, 16_777_216, 1_000_000],
    ['connect_timeout_ms', 'connectTimeoutMs', 1000, 120_000, 10_000],
    ['request_timeout_ms', 'requestTimeoutMs', 1000, 300_000, 30_000],
    ['metadata_refresh_s', 'metadataRefreshS', 10, 3600, 60],
    ['fetch_max_wait_ms', 'fetchMaxWaitMs', 10, 10_000, 500],
    ['fetch_max_bytes', 'fetchMaxBytes', 65_536, 16_777_216, 1_048_576],
  ],
  mllp_listen: [
    ['max_connections', 'maxConnections', 1, 256, 16],
    ['answer_timeout_ms', 'answerTimeoutMs', 1000, 300_000, 30_000],
  ],
  mllp_connect: [
    ['connect_timeout_ms', 'connectTimeoutMs', 1000, 120_000, 10_000],
    ['answer_timeout_ms', 'answerTimeoutMs', 1000, 300_000, 30_000],
  ],
};
export const loginModes = (kind) => LOGIN_MODES[kind] || LOGIN_MODES.mqtt;
export const advancedEndpoint = (draft) => ADVANCED_ENDPOINT[draft.kind === 'mllp' ? `mllp_${draft.role}` : draft.kind] || ADVANCED_ENDPOINT.mqtt;
/** The default ports of a kind: encrypted first, then plain. */
const DEFAULT_PORTS = { mqtt: ['8883', '1883'], amqp: ['5671', '5672'], kafka: ['9093', '9092'], message_log: ['5432', '5432'], mllp: ['2575', '2575'] };
/** The port a new connection of a kind starts on for a security choice. */
export const defaultPort = (kind, security) => (DEFAULT_PORTS[kind] || DEFAULT_PORTS.mqtt)[security === 'off' ? 1 : 0];
/** The port a security choice moves a default port to: 8883 <-> 1883, 5671 <-> 5672, 9093 <-> 9092; `null` when the port is not a default. */
export function portAfterSecurity(kind, security, port) {
  const [secure, plain] = DEFAULT_PORTS[kind] || DEFAULT_PORTS.mqtt;
  if (security === 'off') return port === secure ? plain : null;
  return port === plain ? secure : null;
}
/**
 * `limits`: whole numbers, in bytes or messages: `[key, draft field, default, min, max]` (`PumpLimits::from_json` in
 * `bus/bridge/pump.rs`, which clamps a value out of range without a word: the form refuses it instead).
 */
export const LIMIT_KEYS = [
  ['max_inflight_bytes', 'maxInflightBytes', 8 * 1024 * 1024, 1024 * 1024, 64 * 1024 * 1024],
  ['max_inflight_msgs', 'maxInflightMsgs', 1000, 1, 10_000],
  ['max_msg_bytes', 'maxMsgBytes', 8 * 1024 * 1024, 1, 64 * 1024 * 1024],
];
/** The limits a kind has: a hospital system sends one message at a time, and the server reads HL7 up to 32 MB. */
const MLLP_LIMIT_KEYS = [['max_msg_bytes', 'maxMsgBytes', 8 * 1024 * 1024, 1, 32 * 1024 * 1024]];
export const limitKeys = (kind) => (kind === 'mllp' ? MLLP_LIMIT_KEYS : LIMIT_KEYS);

// ---------------------------------------------------------------------------
// A hospital system (HL7 v2 over MLLP): who connects to whom (`bus/bridge/mllp`)
// ---------------------------------------------------------------------------

/** Whether the other side connects to us: the connection then is a port of this computer. */
export const listens = (draft) => draft.kind === 'mllp' && draft.role === 'listen';
/** A bridge whose port is open says who it is with its own certificate as soon as the connection is encrypted. */
export const hasOwnCertificate = (draft) => draft.security === 'mutual' || (listens(draft) && draft.security !== 'off');
/** The name of a security choice: with a hospital system both sides are named plainly. */
export const securityText = (draft) => TB(draft.kind === 'mllp' && draft.security === 'mutual' ? 'mllp.security_mutual' : `form.security_${draft.security}`);
/** The direction of the routes of a bridge: MLLP has the one its role gives. */
export const mllpDirection = (draft) => (draft.role === 'listen' ? 'in' : 'out');
/** `mllp::MOST_ALLOWED`. */
const MOST_ALLOWED = 64;
/** The character sets offered for a message that names none (the names of the HL7 table 0211). */
export const HL7_LETTERS = ['', 'UNICODE UTF-8', '8859/2', 'WINDOWS-1250', '8859/1', '8859/15', '8859/5', 'WINDOWS-1251'];

/** Whether a text is an IP address, as the server reads one. */
export function validIp(text) {
  if (!text.includes(':')) return /^(?:(?:0|[1-9]\d{0,2})(?:\.|$)){4}$/.test(text) && !text.endsWith('.') && text.split('.').every((n) => Number(n) <= 255);
  try { return Boolean(new URL(`http://[${text}]`).hostname); } catch { return false; }
}

/** The addresses and networks typed under "Kto może się łączyć". */
export const allowedPeers = (draft) => String(draft.allow || '').split(/[\s,;]+/).filter(Boolean);

const validNetwork = (text) => {
  const [address, length, ...rest] = text.split('/');
  if (rest.length || !validIp(address)) return false;
  return length === undefined || (/^\d{1,3}$/.test(length) && Number(length) <= (address.includes(':') ? 128 : 32));
};

function listenerProblems(draft, out) {
  const host = String(draft.host || '').trim();
  if (!host) out.host = 'empty';
  else if (!validIp(host)) out.host = 'not_ip';
  else delete out.host;
  const peers = allowedPeers(draft);
  if (!peers.length) { if (draft.security !== 'mutual') out.allow = 'empty'; } else if (peers.length > MOST_ALLOWED) out.allow = 'too_many';
  else if (!peers.every(validNetwork)) out.allow = 'invalid';
  if (draft.security === 'mutual' && !String(draft.caPem || '').trim()) out.ca = 'empty';
}

function mllpEndpoint(draft, base) {
  const out = { ...object(base), role: draft.role, port: portValue(draft.port) };
  if (draft.role === 'listen') {
    out.hosts = [String(draft.host).trim()];
    out.allow = allowedPeers(draft);
  } else {
    out.hosts = [draft.host, ...(draft.extraHosts || [])].map((h) => String(h).trim());
    if (out.port == null) delete out.port;
  }
  return out;
}

/** A new connection draft. Secrets live in `secrets` only while the form is open. */
export function newConnectionDraft(kind = 'mqtt') {
  return {
    kind,
    host: '',
    // The other servers of the connection, tried in order when the first does not answer (`endpoint.hosts` after the first).
    extraHosts: [],
    port: defaultPort(kind, 'server'),
    version: kind === 'mqtt' ? 'auto' : '',
    vhost: kind === 'amqp' ? '/' : '',
    // Kafka only: `endpoint.client_id` (empty = a name TentaBus gives) and `endpoint.compression` (lz4 is what the server uses when absent).
    clientId: '',
    compression: DEFAULT_COMPRESSION,
    security: 'server',
    caPem: '',
    caName: '',
    certPem: '',
    certName: '',
    serverName: '',
    pin: '',
    // `tls.min_version`: '' (not set: TLS 1.2 or 1.3), '1.2' or '1.3'.
    minVersion: '',
    login: loginModes(kind).includes('plain') ? 'plain' : 'none',
    username: '',
    keepaliveS: '',
    sessionExpiryS: '',
    connectTimeoutMs: '',
    requestTimeoutMs: '',
    batchBytes: '',
    metadataRefreshS: '',
    fetchMaxWaitMs: '',
    fetchMaxBytes: '',
    maxInflight: '',
    maxInflightBytes: '',
    maxInflightMsgs: '',
    maxMsgBytes: '',
    // A hospital system only: who connects to whom, and for a port of ours who may.
    role: 'listen',
    allow: '',
    maxConnections: '',
    answerTimeoutMs: '',
    // A message journal only (`endpoint.backend` and what follows it).
    backend: 'postgres',
    database: '',
    schema: JOURNAL_DEFAULTS.schema,
    table: JOURNAL_DEFAULTS.table,
    schemaMode: 'managed',
    retentionDays: String(JOURNAL_DEFAULTS.retentionDays),
    maxFileMb: String(JOURNAL_DEFAULTS.maxFileMb),
    confirmPlain: false,
    // A PostgreSQL journal only: `endpoint.allow_unencrypted`, the administrator's leave to connect without TLS (off: TLS only).
    allowPlain: false,
    secrets: { password: '', clientKeyPem: '', clientKeyPassword: '' },
  };
}

/** A name the AMQP server takes (`amqp::plain_name`): at most 255 bytes, no control character. */
export const amqpName = (text) => new TextEncoder().encode(String(text)).length <= 255 && !/[\u0000-\u001f\u007f-\u009f]/.test(String(text));

const advancedNumber = (raw, min, max) => {
  const text = String(raw ?? '').trim();
  if (text === '') return { empty: true };
  if (!/^\d+$/.test(text)) return { bad: true };
  const n = Number(text);
  return n >= min && n <= max ? { value: n } : { bad: true };
};

/**
 * What a draft still lacks, as `{ field: code }`; empty when it can be saved.
 * `secretsSet` = the secrets the server already holds (a change does not ask
 * again for what is there). Nothing here looks at a secret's value but its
 * presence.
 */
export function connectionProblems(draft, { secretsSet = [] } = {}) {
  const out = {};
  if (draft.kind === 'message_log') {
    if (advancedNumber(draft.retentionDays, 1, JOURNAL_LIMITS.retentionDays).value == null) out.retentionDays = 'range';
    if (isFileJournal(draft)) {
      if (advancedNumber(draft.maxFileMb, 1, JOURNAL_LIMITS.maxFileMb).value == null) out.maxFileMb = 'range';
      return out;
    }
    if (!String(draft.database || '').trim()) out.database = 'empty';
    if (!JOURNAL_IDENTIFIER.test(draft.schema)) out.schema = 'invalid';
    if (!JOURNAL_IDENTIFIER.test(draft.table)) out.table = 'invalid';
    if (!String(draft.username || '').trim()) out.username = 'empty';
  }
  const host = hostProblem(draft.host, draft.kind);
  if (host) out.host = host;
  const extras = extraHostProblems(draft);
  if (extras.some(Boolean)) out.extraHosts = extras.find(Boolean);
  else if (1 + extras.length > MAX_HOSTS) out.extraHosts = 'too_many';
  // A port is only needed by a host that names none.
  const everyHostHasPort = [draft.host, ...(draft.extraHosts || [])].every((h) => hostHasPort(h));
  if (portValue(draft.port) == null && !(String(draft.port ?? '').trim() === '' && everyHostHasPort)) out.port = 'invalid';
  if (draft.kind === 'amqp' && (!draft.vhost || !amqpName(draft.vhost))) out.vhost = 'invalid';
  if (draft.kind === 'kafka' && String(draft.clientId || '').trim() && !validClientId(String(draft.clientId).trim())) out.clientId = 'invalid';
  if (loginHasPassword(draft.login) && !String(draft.username || '').trim()) out.username = 'empty';
  if (loginHasPassword(draft.login) && !secretsSet.includes('password') && !draft.secrets?.password) out.password = 'empty';
  if (draft.login === 'external' && draft.security !== 'mutual') out.login = 'needs_mutual';
  if (listens(draft)) listenerProblems(draft, out);
  if (hasOwnCertificate(draft)) {
    if (!String(draft.certPem || '').trim()) out.cert = 'empty';
    if (!secretsSet.includes('client_key_pem') && !draft.secrets?.clientKeyPem) out.clientKey = 'empty';
  }
  if (draft.pin && draft.security !== 'off' && !listens(draft) && !/^(sha256\/)?[0-9a-fA-F:]{64,95}$/.test(String(draft.pin).trim())) out.pin = 'invalid';
  for (const [, field, min, max] of advancedEndpoint(draft)) if (advancedNumber(draft[field], min, max).bad) out[field] = 'range';
  for (const [, field, , min, max] of limitKeys(draft.kind)) if (advancedNumber(draft[field], min, max).bad) out[field] = 'range';
  return out;
}

function journalEndpoint(draft, base) {
  const out = { ...object(base), backend: draft.backend, retention_days: Number(draft.retentionDays) };
  if (draft.backend === 'sqlite') {
    for (const key of ['hosts', 'port', 'database', 'schema', 'table', 'schema_mode', 'allow_unencrypted']) delete out[key];
    out.max_file_mb = Number(draft.maxFileMb);
    return out;
  }
  delete out.max_file_mb;
  out.hosts = [draft.host, ...(draft.extraHosts || [])].map((h) => String(h).trim());
  out.port = portValue(draft.port);
  if (out.port == null) delete out.port;
  out.database = String(draft.database).trim();
  out.schema = draft.schema;
  out.table = draft.table;
  out.schema_mode = draft.schemaMode === 'external' ? 'external' : 'managed';
  // Absent means not allowed: a bridge saved before the setting existed reads the same as one that never allowed it.
  if (draft.allowPlain) out.allow_unencrypted = true;
  else delete out.allow_unencrypted;
  return out;
}

/** `endpoint` of the config: only what the draft sets, over what the server already holds (`base`). */
export function buildEndpoint(draft, base = {}) {
  if (draft.kind === 'message_log') return journalEndpoint(draft, base);
  const out = draft.kind === 'mllp' ? mllpEndpoint(draft, base) : { ...object(base), hosts: [draft.host, ...(draft.extraHosts || [])].map((h) => String(h).trim()), port: portValue(draft.port) };
  if (out.port == null) delete out.port;
  // The AMQP, Kafka and MLLP endpoints are strict: AMQP has a virtual host and no protocol version, the others have neither.
  if (draft.kind === 'amqp') out.vhost = draft.vhost;
  else if (draft.kind === 'kafka') {
    const clientId = String(draft.clientId || '').trim();
    if (clientId) out.client_id = clientId; else delete out.client_id;
    if (draft.compression && draft.compression !== DEFAULT_COMPRESSION) out.compression = draft.compression; else delete out.compression;
  } else if (draft.kind !== 'mllp') out.version = draft.version;
  for (const [key, field, min, max] of advancedEndpoint(draft)) {
    const n = advancedNumber(draft[field], min, max);
    if (n.value != null) out[key] = n.value;
    else if (n.empty) delete out[key];
  }
  return out;
}

/** `tls` of the config. A key and its password are secrets: not here. */
export function buildTls(draft, base = {}) {
  if (isFileJournal(draft)) return { mode: 'off' };
  const out = { ...object(base) };
  out.mode = draft.security;
  for (const key of ['ca_pem', 'client_cert_pem', 'server_name', 'pin_sha256', 'min_version']) delete out[key];
  if (draft.minVersion) out.min_version = draft.minVersion;
  if (draft.security === 'off') return { ...out, mode: 'off' };
  // A port of ours checks a certificate only when the other side has to show one, and names no server.
  if (String(draft.caPem || '').trim() && (!listens(draft) || draft.security === 'mutual')) out.ca_pem = draft.caPem;
  if (String(draft.serverName || '').trim() && !listens(draft)) out.server_name = String(draft.serverName).trim();
  if (String(draft.pin || '').trim() && !listens(draft)) out.pin_sha256 = String(draft.pin).trim();
  if (hasOwnCertificate(draft) && String(draft.certPem || '').trim()) out.client_cert_pem = draft.certPem;
  return out;
}

/** `auth` of the config: the mechanism, and the name when the login has one. */
export function buildAuth(draft, base = {}) {
  if (draft.kind === 'message_log') {
    if (isFileJournal(draft)) return {};
    return { ...object(base), mechanism: draft.login === 'external' ? 'certificate' : 'scram_sha_256', username: String(draft.username).trim() };
  }
  if (draft.kind === 'mllp') return {};
  const out = { ...object(base) };
  delete out.username;
  out.mechanism = draft.kind === 'kafka' ? KAFKA_MECHANISMS[draft.login] || 'none' : draft.login;
  if (loginHasPassword(draft.login)) out.username = String(draft.username).trim();
  return out;
}

/** `limits` of the config, or `null` when nothing is set. */
export function buildLimits(draft, base = null) {
  const out = { ...object(base) };
  for (const [key, field, , min, max] of limitKeys(draft.kind)) {
    const n = advancedNumber(draft[field], min, max);
    if (n.value != null) out[key] = n.value;
    else if (n.empty) delete out[key];
  }
  return Object.keys(out).length ? out : null;
}

/** The connection part of a draft from a stored bridge (secrets stay empty: the server never returns them). */
export function connectionDraftFromConfig(config) {
  const endpoint = object(parseJson(config?.endpointJson));
  const tls = object(parseJson(config?.tlsJson));
  const auth = object(parseJson(config?.authJson));
  const limits = object(parseJson(config?.limitsJson));
  const draft = newConnectionDraft(config?.kind || 'mqtt');
  const { hosts, port } = endpointAddresses(endpoint);
  const first = String(hosts[0] || '');
  const at = first.lastIndexOf(':');
  // With several hosts the first keeps its own port as written: splitting it off would move the others to that port.
  const embedded = hosts.length === 1 && at > 0 && /^\d+$/.test(first.slice(at + 1)) && !first.endsWith(']') && first.indexOf(':') === at;
  draft.host = embedded ? first.slice(0, at) : first;
  draft.extraHosts = hosts.slice(1);
  draft.port = embedded ? first.slice(at + 1) : port != null ? String(port) : '';
  if (draft.kind === 'message_log') {
    draft.backend = endpoint.backend === 'sqlite' ? 'sqlite' : 'postgres';
    draft.database = String(endpoint.database || '');
    draft.schema = String(endpoint.schema || JOURNAL_DEFAULTS.schema);
    draft.table = String(endpoint.table || JOURNAL_DEFAULTS.table);
    draft.schemaMode = endpoint.schema_mode === 'external' ? 'external' : 'managed';
    draft.retentionDays = String(endpoint.retention_days ?? JOURNAL_DEFAULTS.retentionDays);
    draft.maxFileMb = String(endpoint.max_file_mb ?? JOURNAL_DEFAULTS.maxFileMb);
    draft.allowPlain = endpoint.allow_unencrypted === true;
  } else if (draft.kind === 'mllp') {
    draft.role = endpoint.role === 'connect' ? 'connect' : 'listen';
    draft.allow = (Array.isArray(endpoint.allow) ? endpoint.allow : []).join('\n');
  } else if (draft.kind === 'amqp') draft.vhost = typeof endpoint.vhost === 'string' && endpoint.vhost ? endpoint.vhost : '/';
  else if (draft.kind === 'kafka') {
    draft.clientId = typeof endpoint.client_id === 'string' ? endpoint.client_id : '';
    draft.compression = COMPRESSIONS.includes(endpoint.compression) ? endpoint.compression : DEFAULT_COMPRESSION;
  } else draft.version = { v5: 'v5', 5: 'v5', '5.0': 'v5', v3: 'v3', 3: 'v3', '3.1.1': 'v3', 'v3.1.1': 'v3' }[endpoint.version] || 'auto';
  draft.security = SECURITY_MODES.includes(tls.mode) ? tls.mode : 'off';
  draft.caPem = String(tls.ca_pem || '');
  draft.certPem = String(tls.client_cert_pem || '');
  draft.serverName = String(tls.server_name || '');
  draft.pin = String(tls.pin_sha256 || '');
  draft.minVersion = ['1.2', '1.3'].includes(tls.min_version) ? tls.min_version : '';
  let mechanism = draft.kind === 'kafka' ? KAFKA_LOGINS[auth.mechanism] || 'none' : auth.mechanism || (auth.username || draft.kind === 'amqp' ? 'plain' : 'none');
  if (draft.kind === 'message_log') mechanism = auth.mechanism === 'certificate' ? 'external' : 'plain';
  const modes = loginModes(draft.kind);
  draft.login = modes.includes(mechanism) ? mechanism : modes.includes('none') ? 'none' : 'plain';
  draft.username = String(auth.username || '');
  for (const [key, field] of advancedEndpoint(draft)) draft[field] = endpoint[key] == null ? '' : String(endpoint[key]);
  for (const [key, field] of LIMIT_KEYS) draft[field] = limits[key] == null ? '' : String(limits[key]);
  return draft;
}

/** The three sections of a config from a connection draft, over the stored ones when there are. */
export function connectionSections(draft, base = {}) {
  const baseEndpoint = parseJson(base.endpointJson);
  return {
    endpoint: buildEndpoint(draft, baseEndpoint),
    tls: buildTls(draft, parseJson(base.tlsJson)),
    auth: buildAuth(draft, parseJson(base.authJson)),
    limits: buildLimits(draft, parseJson(base.limitsJson)),
  };
}

/** Whether a draft's connection has no TLS: the case that needs the owner's confirmation in `prod`. */
export const isUnencrypted = (draft) => draft.security === 'off' && !isFileJournal(draft);
/** The same for a config as the server holds it (`tls.mode` absent or `off`). */
export function configUnencrypted(config) {
  const tls = object(parseJson(config?.tlsJson));
  return !tls.mode || tls.mode === 'off';
}

/**
 * The secrets a draft holds as `[{ name, value }]` for the connection test and
 * for the `BridgeSecretSet` calls after a create. Empty values are left out.
 */
export function draftSecrets(draft) {
  if (isFileJournal(draft)) return [];
  const s = draft.secrets || {};
  const out = [];
  if (loginHasPassword(draft.login) && s.password) out.push({ name: 'password', value: s.password });
  if (hasOwnCertificate(draft) && s.clientKeyPem) out.push({ name: 'client_key_pem', value: s.clientKeyPem });
  if (hasOwnCertificate(draft) && s.clientKeyPassword) out.push({ name: 'client_key_password', value: s.clientKeyPassword });
  return out;
}

const SECRET_NAME_KEYS = ['password', 'client_key_pem', 'client_key_password', 'sasl_password'];
const secretNameText = (name) => TB(`secret.name_${SECRET_NAME_KEYS.includes(name) ? name : 'other'}`);

/**
 * What a changed server address says about the stored secrets (`held` = the names the bridge holds): the sentence naming the ones
 * that are removed, and, only when the connection still needs some that are not typed in this window, the one naming those left to set.
 */
export function connectionClearLines(held, draft) {
  const typed = draftSecrets(draft).map((s) => s.name);
  const needed = (name) => (name === 'password' ? loginHasPassword(draft.login) : name.startsWith('client_key') ? hasOwnCertificate(draft) : true);
  const left = held.filter((n) => needed(n) && !typed.includes(n));
  const lines = [TB('connection.will_clear', { secrets: held.map(secretNameText).join(', ') })];
  if (left.length) lines.push(TB('connection.will_clear_again', { secrets: left.map(secretNameText).join(', ') }));
  return lines;
}

// ---------------------------------------------------------------------------
// The read position of an in route (Kafka)
// ---------------------------------------------------------------------------

/**
 * What the card says of one in route from its figures: the positions in the order of topic and partition, what is still
 * waiting in Kafka (the sum of what is left in each partition; `null` when it is not known: no position yet, or positions
 * from the saved cursor, which does not keep the end of a partition), the source's time of the newest message read and who
 * moved the position by hand last. `live` = the route has a session now; without one the positions are the last known
 * ones and what was waiting then is not what waits now.
 */
export function cursorFigures(figure) {
  const positions = [...(figure?.positions || [])].sort((a, b) => String(a.topic).localeCompare(String(b.topic)) || num(a.partition) - num(b.partition));
  const endsKnown = positions.length > 0 && positions.every((p) => num(p.highWatermark) >= 0);
  const waiting = endsKnown ? positions.reduce((sum, p) => sum + Math.max(0, num(p.highWatermark) - num(p.nextOffset)), 0) : null;
  const lastTsMs = positions.reduce((max, p) => Math.max(max, num(p.lastTsMs)), 0);
  return { positions, waiting, lastTsMs, reset: figure?.cursorReset || null, live: figure?.state === 'running', state: figure?.state || 'idle' };
}

/** The state a route is not reading in, as the reason the card gives ("potem odmowa logowania"); `other` for the rest. */
export const cursorStopKey = (state) => (['access_refused', 'paused_by_admin', 'bridge_disabled', 'reconnecting', 'key_disabled', 'key_missing'].includes(state) ? state : 'other');

/** What the card says of how far the route has read: the time of the newest message, and why it reads no more when it does not ("29.11 14:19, potem odmowa logowania"). */
export function cursorNowLine(view, fmtWhen) {
  // A position just set by a move has no message time to say "then" about.
  const stopped = view.live || !(view.lastTsMs > 0) ? '' : `, ${TB(`cursor.stopped.${cursorStopKey(view.state)}`)}`;
  const at = view.lastTsMs > 0 ? fmtWhen(view.lastTsMs) : TB(`cursor.at_${view.reset?.to || 'unknown'}`);
  return `${at}${stopped}`;
}

/**
 * What a move would do, from the dry run the server answers (`previous` = where the route reads from now, `positions` =
 * where it would read from, each with the end of its partition): the messages skipped (the position goes forward), the
 * ones read again (it goes back) and the partitions. `known` = false when the route has no saved position to compare with.
 */
export function cursorPreview(answer) {
  const at = (list) => new Map((list || []).map((p) => [`${p.topic}/${p.partition}`, num(p.nextOffset)]));
  const before = at(answer?.previous);
  const positions = answer?.positions || [];
  let skipped = 0;
  let again = 0;
  let known = positions.length > 0;
  for (const p of positions) {
    const old = before.get(`${p.topic}/${p.partition}`);
    if (old === undefined) { known = false; continue; }
    const delta = num(p.nextOffset) - old;
    if (delta > 0) skipped += delta; else again -= delta;
  }
  return { skipped, again, partitions: positions.length, known };
}

/** The most partitions the card names one by one; the rest is counted ("+12"). */
export const POSITIONS_SHOWN = 8;

/** "p0 2 410 · p1 2 388": the next message of each partition (with the topic in front when the route reads several topics). */
export function positionsText(positions, fmt = (n) => String(n), shown = POSITIONS_SHOWN) {
  const topics = new Set(positions.map((p) => p.topic));
  const label = (p) => `${topics.size > 1 ? `${p.topic}:` : ''}p${p.partition} ${fmt(num(p.nextOffset))}`;
  const head = positions.slice(0, shown).map(label).join(' · ');
  return positions.length > shown ? `${head} +${positions.length - shown}` : head;
}

/** The login of a connection draft in words: "login x i hasło", "SCRAM-SHA-256 · x", "Bez logowania". */
export function loginText(c) {
  if (c.login === 'plain') return TB('summary.login_plain', { user: c.username });
  return loginHasPassword(c.login) ? `${TB(`form.login_${c.login}`)} · ${c.username}` : TB(`form.login_${c.login}`);
}

/** Reads the secret text out of a typed value once: a PEM key that is encrypted is refused here, with the reason (`BEGIN ENCRYPTED PRIVATE KEY`). */
export function keyFileProblem(pem) {
  const text = String(pem || '');
  if (!text.trim()) return 'empty';
  if (/ENCRYPTED PRIVATE KEY|Proc-Type:\s*4,ENCRYPTED/.test(text)) return 'encrypted';
  if (!/-----BEGIN [A-Z ]*PRIVATE KEY-----/.test(text)) return 'not_a_key';
  return null;
}

/** The certificate files: a PEM block of a certificate. */
export function certFileProblem(pem) {
  const text = String(pem || '');
  if (!text.trim()) return 'empty';
  if (/PRIVATE KEY/.test(text)) return 'is_a_key';
  if (!/-----BEGIN CERTIFICATE-----/.test(text)) return 'not_a_certificate';
  return null;
}

// ---------------------------------------------------------------------------
// MQTT routes: draft <-> route (16.6, 16.7)
// ---------------------------------------------------------------------------

export const CONFIRM_OUT = ['none', 'once', 'exact'];
const QOS_OF_OUT = { none: 0, once: 1, exact: 2 };
const OUT_OF_QOS = { 0: 'none', 1: 'once', 2: 'exact' };
export const RETAIN_MODES = ['no', 'yes', 'header'];
const RETAIN_VALUE = { no: 'never', yes: 'always', header: 'from_header' };
const RETAIN_CHOICE = { never: 'no', false: 'no', always: 'yes', true: 'yes', from_header: 'header' };
export const CONFIRM_IN = ['stored', 'none'];
export const RETAINED_MODES = ['deliver', 'ignore'];
export const HEADER_MODES = ['all', 'list', 'none'];
export const REJECT_MODES = ['quarantine', 'drop'];
export const HOPS_DEFAULT = 3;
export const MAX_FILTERS = 32;

export const QUEUE_TYPES = ['quorum', 'classic'];
/**
 * The key an in route gives a message (`mapping.key`): `record` is what the server does when the setting is absent (the key
 * the other system sent: the AMQP message id; MQTT has none), `none` drops it, `cel` computes it from the message.
 */
export const KEY_MODES = { mqtt: ['record', 'cel'], amqp: ['record', 'none', 'cel'], kafka: ['record', 'none', 'cel'] };
export const keyModes = (kind) => KEY_MODES[kind] || KEY_MODES.mqtt;
export const PREFETCH_DEFAULT = 500;
export const PREFETCH_MAX = 2000;

// Kafka routes (`kafka::settings`, PLAN-M5-MOSTKI 18.8). The place in Kafka is held in the fields the other kinds already use for
// theirs: an out route's topic in `place`, an in route's topics (comma or line separated) in `filters`.
export const PARTITIONERS = ['key', 'round', 'fixed'];
export const KAFKA_START = ['latest', 'earliest', 'timestamp'];
export const MAX_KAFKA_TOPICS = 16;
export const MAX_PARTITIONS_DEFAULT = 64;
const DAY_MS = 86_400_000;

/** A topic name Kafka takes of us (`settings::validate_topic_name`): 1 to 249 of letters, digits, dot, underscore and hyphen; not `.`, `..` or `__*`. */
export const validKafkaTopic = (t) => /^[A-Za-z0-9._-]{1,249}$/.test(t) && t !== '.' && t !== '..' && !t.startsWith('__');

const pad2 = (n) => String(n).padStart(2, '0');
/** "2026-11-29 14:19": a time in the reader's own zone, as the form shows it. */
export function localDateTimeText(ms) {
  const d = new Date(Number(ms));
  return Number.isFinite(d.getTime()) ? `${d.getFullYear()}-${pad2(d.getMonth() + 1)}-${pad2(d.getDate())} ${pad2(d.getHours())}:${pad2(d.getMinutes())}` : '';
}
/** The time of "2026-11-29 14:19" (read in the reader's own zone) in Unix ms, or `null` when it is not a real date and minute. */
export function parseLocalDateTime(text) {
  const m = /^(\d{4})-(\d{2})-(\d{2})[ T](\d{2}):(\d{2})$/.exec(String(text || '').trim());
  if (!m) return null;
  const [y, mo, d, h, mi] = m.slice(1).map(Number);
  const date = new Date(y, mo - 1, d, h, mi);
  const real = date.getFullYear() === y && date.getMonth() === mo - 1 && date.getDate() === d && date.getHours() === h && date.getMinutes() === mi;
  return real ? date.getTime() : null;
}
/** Why `start_timestamp_ms` cannot be that time, or `null`: `invalid` (not a date and a minute) or `future` (the server takes at most a day ahead). */
export const startTimeProblem = (text, nowMs = Date.now()) => {
  const ms = parseLocalDateTime(text);
  if (ms == null || ms < 0) return 'invalid';
  return ms > nowMs + DAY_MS ? 'future' : null;
};
/** The zone the typed time is read in, for the hint under the field. */
export const timeZoneName = () => {
  try { return Intl.DateTimeFormat().resolvedOptions().timeZone || ''; } catch { return ''; }
};

/** A new route draft. `kind` picks the fields of the other system: topic and filters (MQTT) or exchange and queue (AMQP). */
export function newRouteDraft(direction = 'out', kind = 'mqtt') {
  return {
    kind,
    routeId: '',
    direction,
    topic: '',
    enabled: true,
    place: '',
    exchange: '',
    routingKey: '',
    mandatory: true,
    keyMode: 'record',
    keyExpr: '',
    queue: '',
    createQueue: false,
    queueType: 'quorum',
    prefetch: String(PREFETCH_DEFAULT),
    filters: '',
    // Kafka: how an out route picks the partition (`partition` only with `fixed`), where an in route starts the first time
    // (`startAt` = local "RRRR-MM-DD GG:MM" only with `timestamp`) and how many partitions it reads at most (empty = 64).
    partitioner: 'key',
    partition: '',
    start: 'latest',
    startAt: '',
    maxPartitions: '',
    // A hospital system: whether a message that breaks the HL7 standard is refused, and the letters of one that names none.
    check: false,
    letters: '',
    confirmOut: 'once',
    retain: 'no',
    retained: 'deliver',
    confirmIn: 'stored',
    headers: 'all',
    headerList: '',
    contentType: 'topic',
    contentFixed: '',
    // Out routes only: `mapping.destination` (a CEL expression, empty = not set), `mapping.headers.extra` (one "name = expression" per line)
    // and `mapping.include_provenance`.
    destination: '',
    extraHeaders: '',
    includeProvenance: false,
    hopsMax: String(HOPS_DEFAULT),
    allowEcho: false,
    onReject: 'quarantine',
  };
}

/** A topic name a message can be published to (`mqtt::valid_topic_name`). */
export const validMqttTopic = (t) => Boolean(t) && t.length <= 65_535 && !t.startsWith('$') && !/[+#\0]/.test(t);

/** A topic filter a client can subscribe to (`mqtt::valid_filter`), shared subscriptions excluded. */
export function validMqttFilter(filter) {
  if (!filter || filter.length > 65_535 || filter.includes('\0') || filter.startsWith('$share/')) return false;
  const levels = filter.split('/');
  return levels.every((level, i) => (level === '#' ? i === levels.length - 1 : level === '+' ? true : !/[+#]/.test(level)));
}

/** Whether `filter` matches the topic name `topic` (MQTT 4.7), as `mqtt::filter_matches`. */
export function filterMatches(filter, topic) {
  if (topic.startsWith('$') && (filter.startsWith('#') || filter.startsWith('+'))) return false;
  const f = filter.split('/');
  const t = topic.split('/');
  for (let i = 0; ; i += 1) {
    if (f[i] === '#') return true;
    if (f[i] === undefined && t[i] === undefined) return true;
    if (f[i] === undefined || t[i] === undefined) return false;
    if (f[i] !== '+' && f[i] !== t[i]) return false;
  }
}

/** The filters typed in the field: one per line or comma, empty ones left out. */
export const filtersOf = (text) => String(text || '').split(/[\n,]/).map((s) => s.trim()).filter(Boolean);

/** The names typed in the header list: one per line or comma. */
export const headerNamesOf = (text) => String(text || '').split(/[\n,]/).map((s) => s.trim()).filter(Boolean);

/** Headers the bridge writes itself (`mapping::is_managed`) and the prefix of the provenance ones: an added header cannot use them. */
const MANAGED_HEADERS = ['tf-msg-id', 'tf-bridge-origin', 'tf-hops'];
export const reservedHeader = (name) => name.startsWith('tf.') || MANAGED_HEADERS.includes(name.toLowerCase());

/**
 * The added headers typed as one "name = expression" per line (`mapping.headers.extra`), read as `{ headers: { name: { cel } }, problem }`.
 * `problem`: `format` (a line without a name or without an expression), `reserved` (a name the bridge keeps for itself) or `duplicate`.
 * The text of a CEL expression is not parsed here: the server checks its syntax when the route is saved.
 */
export function parseExtraHeaders(text) {
  const headers = {};
  let problem = null;
  for (const line of String(text || '').split('\n').map((l) => l.trim()).filter(Boolean)) {
    const at = line.indexOf('=');
    const name = at > 0 ? line.slice(0, at).trim() : '';
    const cel = at > 0 ? line.slice(at + 1).trim() : '';
    if (!name || /\s/.test(name) || !cel) problem = problem || 'format';
    else if (reservedHeader(name)) problem = problem || 'reserved';
    else if (name in headers) problem = problem || 'duplicate';
    else headers[name] = { cel };
  }
  return { headers, problem };
}

/** The destination expression a draft sets: trimmed, empty = none. */
export const destinationOf = (draft) => String(draft.destination || '').trim();

/**
 * What a route draft still lacks, as `{ field: code }`. `topics` = the topics
 * of the instance a route can name (`null` = not known: the name is not judged).
 */
export function routeProblems(draft, { topics = null, queues = [] } = {}) {
  const out = {};
  if (!draft.topic) out.topic = 'empty';
  else if (String(draft.topic).startsWith('__')) out.topic = 'reserved';
  else if (topics && !topics.includes(draft.topic)) out.topic = 'unknown';
  if (draft.kind === 'mllp') return out;
  const dir = draft.direction;
  if (draft.kind === 'kafka') {
    if (dir === 'out' || dir === 'both') {
      const place = String(draft.place || '').trim();
      // A destination expression names the topic of each message, so the route's own may stay empty.
      if (!place) { if (!destinationOf(draft)) out.place = 'empty'; } else if (!validKafkaTopic(place)) out.place = 'invalid';
      if (draft.partitioner === 'fixed') {
        const n = String(draft.partition ?? '').trim();
        if (!/^\d{1,4}$/.test(n)) out.partition = 'range';
      }
    }
    if (dir === 'in' || dir === 'both') {
      const topics = filtersOf(draft.filters);
      if (!topics.length) out.filters = 'empty';
      else if (topics.length > MAX_KAFKA_TOPICS) out.filters = 'too_many';
      else if (new Set(topics).size !== topics.length) out.filters = 'duplicate';
      else if (!topics.every(validKafkaTopic)) out.filters = 'invalid';
      const startProblem = draft.start === 'timestamp' ? startTimeProblem(draft.startAt) : null;
      if (startProblem) out.startAt = startProblem;
      const max = String(draft.maxPartitions ?? '').trim();
      if (max !== '' && (!/^\d+$/.test(max) || Number(max) < 1 || Number(max) > 256)) out.maxPartitions = 'range';
    }
    return commonRouteProblems(draft, out);
  }
  if (draft.kind === 'amqp') {
    if (dir === 'out' || dir === 'both') {
      const exchange = String(draft.exchange || '').trim();
      const key = String(draft.routingKey || '').trim();
      if (!amqpName(exchange)) out.exchange = 'invalid';
      if (!amqpName(key)) out.routingKey = 'invalid';
      // A destination expression names the routing key of each message, so the route's own may stay empty.
      else if (!exchange && !key && !destinationOf(draft)) out.routingKey = 'empty';
    }
    if (dir === 'in' || dir === 'both') {
      const queue = String(draft.queue || '').trim();
      if (!queue) out.queue = 'empty';
      else if (!amqpName(queue)) out.queue = 'invalid';
      else if (draft.createQueue && queue.startsWith('amq.')) out.queue = 'reserved';
      else if (queues.includes(queue)) out.queue = 'duplicate';
      const prefetch = String(draft.prefetch ?? '').trim();
      if (!/^\d+$/.test(prefetch) || Number(prefetch) < 1 || Number(prefetch) > PREFETCH_MAX) out.prefetch = 'range';
    }
    return commonRouteProblems(draft, out);
  }
  if (dir === 'out' || dir === 'both') {
    const place = String(draft.place || '').trim();
    // A destination expression names the topic of each message, so the route's own may stay empty.
    if (!place) { if (!destinationOf(draft)) out.place = 'empty'; } else if (!validMqttTopic(place)) out.place = 'invalid';
  }
  if (dir === 'in' || dir === 'both') {
    const filters = filtersOf(draft.filters);
    if (!filters.length) out.filters = 'empty';
    else if (filters.length > MAX_FILTERS) out.filters = 'too_many';
    else if (filters.some((f) => f.startsWith('$share/'))) out.filters = 'shared';
    else if (!filters.every(validMqttFilter)) out.filters = 'invalid';
  }
  return commonRouteProblems(draft, out);
}

/** The problems of the fields every kind's route has: the header list, the fixed content type, the hop limit. */
function commonRouteProblems(draft, out) {
  if (draft.direction !== 'out' && draft.keyMode === 'cel' && !String(draft.keyExpr || '').trim()) out.keyExpr = 'empty';
  if (draft.headers === 'list' && !headerNamesOf(draft.headerList).length) out.headerList = 'empty';
  if (draft.direction !== 'in') {
    const extra = parseExtraHeaders(draft.extraHeaders).problem;
    if (extra) out.extraHeaders = extra;
  }
  if (draft.contentType === 'fixed' && !String(draft.contentFixed || '').trim()) out.contentFixed = 'empty';
  const hops = String(draft.hopsMax ?? '').trim();
  if (!/^\d+$/.test(hops) || Number(hops) < 1 || Number(hops) > 32) out.hopsMax = 'range';
  return out;
}

/** The fields of a route form that can have a problem, in the order the form shows them (the first one is the one said). */
export const routeFieldNames = (kind) => (kind === 'mllp' ? ['topic'] : kind === 'amqp'
  ? ['topic', 'exchange', 'routingKey', 'queue', 'prefetch', 'keyExpr', 'headerList', 'destination', 'extraHeaders', 'contentFixed', 'hopsMax']
  : kind === 'kafka'
    ? ['topic', 'place', 'partition', 'filters', 'startAt', 'maxPartitions', 'keyExpr', 'headerList', 'destination', 'extraHeaders', 'contentFixed', 'hopsMax']
    : ['topic', 'place', 'filters', 'keyExpr', 'headerList', 'destination', 'extraHeaders', 'contentFixed', 'hopsMax']);

/** The text key (under `route.err.`) of a route field's problem; `kind` is the bridge's, as Kafka words a few of them its own way. */
export function routeErrorKey(field, code, kind = '') {
  if (['exchange', 'routingKey', 'queue'].includes(field) && code === 'invalid') return 'name_invalid';
  if (kind === 'kafka') {
    if (field === 'place' && code === 'invalid') return 'kafka_topic_invalid';
    if (field === 'filters' && code === 'invalid') return 'kafka_topic_invalid';
    if (field === 'filters') return code === 'duplicate' ? 'kafka_topics_duplicate' : 'kafka_topics_count';
    if (field === 'startAt') return code === 'future' ? 'start_at_future' : 'start_at_invalid';
    if (field === 'maxPartitions') return 'max_partitions_range';
  }
  return `${field === 'routingKey' ? 'routing_key' : field}_${code}`;
}

/** What a route still lacks, in words: a field left empty says what to enter, any other refusal says why. */
export function routeLackText(draft, field, code) {
  if (draft.kind === 'kafka') return ['place', 'filters', 'partition', 'startAt', 'maxPartitions'].includes(field) ? TB(`route.err.${routeErrorKey(field, code, 'kafka')}`) : TB(`route.lacks.${field}`);
  const saysWhatToEnter = draft.kind !== 'amqp' || ['topic', 'prefetch', 'keyExpr', 'headerList', 'extraHeaders', 'contentFixed', 'hopsMax'].includes(field) || (code === 'empty' && ['queue', 'routingKey'].includes(field));
  return saysWhatToEnter ? TB(`route.lacks.${field}`) : TB(`route.err.${routeErrorKey(field, code)}`);
}

const AMQP_EXTERNAL_KEYS = ['exchange', 'routing_key', 'mandatory', 'queue', 'prefetch', 'create_queue', 'queue_type'];
/** Whether the `external` section of a route is an AMQP one (an MQTT one has a topic, a topic template or filters). */
export const isAmqpExternal = (external) => AMQP_EXTERNAL_KEYS.some((key) => key in object(external));

const KAFKA_EXTERNAL_KEYS = ['topics', 'partitioner', 'partition', 'start', 'start_timestamp_ms', 'max_partitions'];
/** Whether the `external` section of a route is a Kafka one: an in route has `topics`, an out route always carries its `partitioner`. */
export const isKafkaExternal = (external) => KAFKA_EXTERNAL_KEYS.some((key) => key in object(external));

/**
 * The loop rule of the saved bridge (`mqtt::validate_config`): with MQTT 5 the
 * headers stop a loop, so only the very same place is refused; with 3.1.1 or
 * automatic version (which may end on 3.1.1) an out topic that an in filter
 * matches is refused. `allowEcho` on either route waives it. Routes are the
 * route objects of `routesFromDraft` or of a stored bridge.
 * Returns `{ out, in }` (the two routes) or `null`.
 */
export function routeLoop(routes, version = 'auto') {
  const live = (routes || []).filter((r) => r.enabled !== false);
  for (const out of live.filter((r) => r.direction === 'out')) {
    const outExt = object(parseJson(out.externalJson));
    const hasDestination = Boolean(object(parseJson(out.mappingJson)).destination);
    if (isKafkaExternal(outExt)) {
      // Kafka has no headers a loop is stopped by here: the very same topic read and written is refused (the destination expression's topic is only known per message).
      const topic = String(outExt.topic || '');
      if (!topic || hasDestination) continue;
      for (const input of live.filter((r) => r.direction === 'in')) {
        const echo = Boolean(object(parseJson(out.loopGuardJson)).allow_echo) || Boolean(object(parseJson(input.loopGuardJson)).allow_echo);
        const topics = object(parseJson(input.externalJson)).topics;
        if (!echo && Array.isArray(topics) && topics.includes(topic)) return { out, in: input };
      }
      continue;
    }
    if (isAmqpExternal(outExt)) {
      // The default exchange sends to the queue named by the routing key: that is a place an in route can read.
      // The server does not look for a loop through a destination expression with AMQP: the key is only known per message.
      const key = String(outExt.routing_key || '');
      if (outExt.exchange || !key || hasDestination) continue;
      for (const input of live.filter((r) => r.direction === 'in')) {
        const echo = Boolean(object(parseJson(out.loopGuardJson)).allow_echo) || Boolean(object(parseJson(input.loopGuardJson)).allow_echo);
        if (!echo && object(parseJson(input.externalJson)).queue === key) return { out, in: input };
      }
      continue;
    }
    const outTopic = String(outExt.topic || outExt.topic_template || '');
    if (!outTopic && !hasDestination) continue;
    for (const input of live.filter((r) => r.direction === 'in')) {
      const inExt = object(parseJson(input.externalJson));
      const filters = Array.isArray(inExt.filters) ? inExt.filters : inExt.filter ? [inExt.filter] : [];
      const echo = Boolean(object(parseJson(out.loopGuardJson)).allow_echo) || Boolean(object(parseJson(input.loopGuardJson)).allow_echo);
      if (echo) continue;
      // A destination expression can name any topic, so with MQTT 3.1.1 (no headers to stop a loop) it may land on anything an in route reads.
      const meets = version === 'v5' ? Boolean(outTopic) && filters.includes(outTopic) : hasDestination || filters.some((f) => filterMatches(f, outTopic));
      if (meets) return { out, in: input };
    }
  }
  return null;
}

/** The loop a draft would make with itself ("w obie strony" on one place), before it is even added. */
export function draftLoop(draft, version = 'auto') {
  if (draft.direction !== 'both' || draft.allowEcho) return false;
  if (draft.kind === 'amqp') {
    const key = String(draft.routingKey || '').trim();
    return !destinationOf(draft) && !String(draft.exchange || '').trim() && key !== '' && key === String(draft.queue || '').trim();
  }
  if (draft.kind === 'kafka') {
    const topic = String(draft.place || '').trim();
    return !destinationOf(draft) && topic !== '' && filtersOf(draft.filters).includes(topic);
  }
  const place = String(draft.place || '').trim();
  const filters = filtersOf(draft.filters);
  if (destinationOf(draft) && version !== 'v5') return filters.length > 0;
  if (!place) return false;
  return version === 'v5' ? filters.includes(place) : filters.some((f) => filterMatches(f, place));
}

/**
 * The routes (1 or 2) a draft stands for, as wire routes. `originals` = the
 * stored routes of the same ids, whose unknown keys survive (a destination
 * expression, a key rule, extra headers set elsewhere).
 */
export function routesFromDraft(draft, originals = {}) {
  const hops = Number(String(draft.hopsMax).trim());
  const base = (direction, ids) => {
    const original = ids.get(direction);
    const mapping = { ...object(parseJson(original?.mappingJson)) };
    const headers = { ...object(mapping.headers) };
    headers.copy = draft.headers === 'list' ? headerNamesOf(draft.headerList) : draft.headers;
    mapping.headers = headers;
    mapping.content_type = draft.contentType === 'fixed' ? { fixed: String(draft.contentFixed).trim() } : 'from_topic';
    const loopGuard = { ...object(parseJson(original?.loopGuardJson)), hops_max: hops, allow_echo: Boolean(draft.allowEcho) };
    return { original, mapping, loopGuard };
  };
  const ids = new Map(Object.entries(originals));
  const routes = [];
  if (draft.direction === 'out' || draft.direction === 'both') {
    const { original, mapping, loopGuard } = base('out', ids);
    const external = { ...object(parseJson(original?.externalJson)) };
    if (draft.kind === 'amqp') {
      external.exchange = String(draft.exchange).trim();
      external.routing_key = String(draft.routingKey).trim();
      external.mandatory = draft.mandatory !== false;
    } else if (draft.kind === 'kafka') {
      // An empty topic is a topic left to the destination expression.
      const topic = String(draft.place).trim();
      if (topic) external.topic = topic; else delete external.topic;
      external.partitioner = PARTITIONERS.includes(draft.partitioner) ? draft.partitioner : 'key';
      if (external.partitioner === 'fixed') external.partition = Number(String(draft.partition).trim()); else delete external.partition;
    // The connection of an MLLP bridge is the place: its route has nothing more to name.
    } else if (draft.kind !== 'mllp') {
      delete external.topic_template;
      external.topic = String(draft.place).trim();
      external.qos = QOS_OF_OUT[draft.confirmOut] ?? 1;
      external.retain = RETAIN_VALUE[draft.retain] || 'never';
    }
    // What only an out route has: where each message goes, the headers added to it and the provenance headers.
    const destination = destinationOf(draft);
    if (destination) mapping.destination = { cel: destination }; else delete mapping.destination;
    const extra = parseExtraHeaders(draft.extraHeaders).headers;
    if (Object.keys(extra).length) mapping.headers = { ...mapping.headers, extra }; else if (mapping.headers.extra !== undefined) { mapping.headers = { ...mapping.headers }; delete mapping.headers.extra; }
    if (draft.includeProvenance) mapping.include_provenance = true; else if (mapping.include_provenance !== undefined) mapping.include_provenance = false;
    routes.push({ routeId: original?.routeId || (draft.direction === 'out' ? draft.routeId : ''), direction: 'out', topic: draft.topic, enabled: draft.enabled !== false, external, mapping, loopGuard });
  }
  if (draft.direction === 'in' || draft.direction === 'both') {
    const { original, mapping, loopGuard } = base('in', ids);
    const external = { ...object(parseJson(original?.externalJson)) };
    if (draft.kind === 'amqp') {
      external.queue = String(draft.queue).trim();
      external.prefetch = Number(String(draft.prefetch).trim());
      external.create_queue = Boolean(draft.createQueue);
      // The server refuses a queue type for a queue the bridge does not create.
      if (draft.createQueue) external.queue_type = draft.queueType === 'classic' ? 'classic' : 'quorum';
      else delete external.queue_type;
    } else if (draft.kind === 'mllp') {
      external.check = draft.check ? 'standard' : 'readable';
      if (draft.letters) external.letters = draft.letters; else delete external.letters;
    } else if (draft.kind === 'kafka') {
      external.topics = filtersOf(draft.filters);
      external.start = KAFKA_START.includes(draft.start) ? draft.start : 'latest';
      if (external.start === 'timestamp') {
        // The form holds minutes: a stored time that reads the same in minutes is kept as it is (it may carry seconds).
        const kept = Number(original?.externalJson ? object(parseJson(original.externalJson)).start_timestamp_ms : NaN);
        external.start_timestamp_ms = Number.isFinite(kept) && localDateTimeText(kept) === String(draft.startAt).trim() ? kept : parseLocalDateTime(draft.startAt);
      } else delete external.start_timestamp_ms;
      const max = String(draft.maxPartitions ?? '').trim();
      if (max !== '') external.max_partitions = Number(max); else delete external.max_partitions;
    } else {
      delete external.filter;
      external.filters = filtersOf(draft.filters);
      external.qos = draft.confirmIn === 'none' ? 0 : 1;
      external.retained = draft.retained;
    }
    // Absent is the server's default (`record`): it is written only when the choice differs from it.
    if (draft.keyMode === 'cel') mapping.key = { cel: String(draft.keyExpr).trim() };
    else if (draft.keyMode === 'none' && draft.kind !== 'mqtt') mapping.key = 'none';
    // An MQTT message has no key, so "none" and the default read the same: a stored "none" stays when the choice was not changed.
    else if (mapping.key !== 'record_key' && !(draft.kind === 'mqtt' && mapping.key === 'none')) delete mapping.key;
    routes.push({
      routeId: original?.routeId || (draft.direction === 'in' ? draft.routeId : ''),
      direction: 'in',
      topic: draft.topic,
      enabled: draft.enabled !== false,
      external,
      mapping,
      loopGuard,
      // The wire carries the choice as JSON text: the string needs its quotes.
      onReject: JSON.stringify(draft.onReject === 'drop' ? 'drop' : 'quarantine'),
    });
  }
  return routes;
}

/** The draft of a stored route (one direction). */
export function routeToDraft(route, kind = 'mqtt') {
  const draft = newRouteDraft(route.direction === 'in' ? 'in' : 'out', kind);
  draft.routeId = route.routeId || '';
  draft.topic = route.topic || '';
  draft.enabled = route.enabled !== false;
  const external = object(parseJson(route.externalJson));
  const mapping = object(parseJson(route.mappingJson));
  const guard = object(parseJson(route.loopGuardJson));
  if (kind === 'amqp') {
    if (route.direction === 'in') {
      draft.queue = String(external.queue || '');
      draft.prefetch = String(external.prefetch ?? PREFETCH_DEFAULT);
      draft.createQueue = external.create_queue === true;
      draft.queueType = external.queue_type === 'classic' ? 'classic' : 'quorum';
      draft.onReject = parseJson(route.onRejectJson) === 'drop' ? 'drop' : 'quarantine';
    } else {
      draft.exchange = String(external.exchange || '');
      draft.routingKey = String(external.routing_key || '');
      draft.mandatory = external.mandatory !== false;
    }
  } else if (kind === 'mllp') {
    draft.check = external.check === 'standard';
    draft.letters = typeof external.letters === 'string' ? external.letters : '';
  } else if (kind === 'kafka') {
    if (route.direction === 'in') {
      draft.filters = (Array.isArray(external.topics) ? external.topics : []).join(', ');
      draft.start = KAFKA_START.includes(external.start) ? external.start : 'latest';
      draft.startAt = draft.start === 'timestamp' && external.start_timestamp_ms != null ? localDateTimeText(external.start_timestamp_ms) : '';
      draft.maxPartitions = external.max_partitions == null ? '' : String(external.max_partitions);
      draft.onReject = parseJson(route.onRejectJson) === 'drop' ? 'drop' : 'quarantine';
    } else {
      draft.place = String(external.topic || '');
      draft.partitioner = PARTITIONERS.includes(external.partitioner) ? external.partitioner : 'key';
      draft.partition = external.partition == null ? '' : String(external.partition);
    }
  } else if (route.direction === 'in') {
    draft.filters = (Array.isArray(external.filters) ? external.filters : external.filter ? [external.filter] : []).join('\n');
    draft.confirmIn = external.qos === 0 ? 'none' : 'stored';
    draft.retained = external.retained === 'ignore' ? 'ignore' : 'deliver';
    draft.onReject = parseJson(route.onRejectJson) === 'drop' ? 'drop' : 'quarantine';
  } else {
    draft.place = String(external.topic || external.topic_template || '');
    draft.confirmOut = OUT_OF_QOS[external.qos] || 'once';
    draft.retain = RETAIN_CHOICE[external.retain] || 'no';
  }
  if (route.direction === 'out') {
    const cel = (value) => (value && typeof value === 'object' && typeof value.cel === 'string' ? value.cel : '');
    draft.destination = cel(mapping.destination);
    draft.extraHeaders = Object.entries(object(object(mapping.headers).extra)).filter(([, v]) => cel(v)).map(([name, v]) => `${name} = ${cel(v)}`).join('\n');
    draft.includeProvenance = mapping.include_provenance === true;
  }
  if (route.direction === 'in') {
    const key = mapping.key;
    if (key && typeof key === 'object' && typeof key.cel === 'string') { draft.keyMode = 'cel'; draft.keyExpr = key.cel; }
    else if (key === 'none' && kind !== 'mqtt') draft.keyMode = 'none';
  }
  const copy = object(mapping.headers).copy;
  if (Array.isArray(copy)) { draft.headers = 'list'; draft.headerList = copy.join('\n'); } else draft.headers = copy === 'none' ? 'none' : 'all';
  const fixed = object(mapping.content_type).fixed;
  if (fixed) { draft.contentType = 'fixed'; draft.contentFixed = String(fixed); }
  if (guard.hops_max != null) draft.hopsMax = String(guard.hops_max);
  draft.allowEcho = guard.allow_echo === true;
  return draft;
}

/** The wire shape of a route: the open sections as objects (the encoder turns them into text). */
export function wireRoute(route) {
  return {
    routeId: route.routeId || '',
    direction: route.direction,
    topic: route.topic,
    enabled: route.enabled !== false,
    external: route.external,
    mapping: route.mapping,
    loopGuard: route.loopGuard,
    onReject: route.onReject,
  };
}

/** A stored route (text sections) as the wire shape: the text passes through as it is. */
export function storedWireRoute(route) {
  return {
    routeId: route.routeId,
    direction: route.direction,
    topic: route.topic,
    enabled: route.enabled !== false,
    externalJson: route.externalJson || '',
    mappingJson: route.mappingJson || '',
    loopGuardJson: route.loopGuardJson || '',
    onRejectJson: route.onRejectJson || '',
  };
}

/** What a journal route keeps: the metadata only, also the content after masking, or (confirmed with the topic's name) the content without masking. */
export function journalContentMode(route) {
  const external = object(parseJson(route.externalJson ?? JSON.stringify(route.external || {})));
  if (external.content_mode !== 'content_masked') return 'metadata';
  return external.store_full_content_topic === route.topic ? 'content_full' : 'content_masked';
}
export const journalModeText = (route) => TB(`journal.mode_${journalContentMode(route)}`);
const JOURNAL_ROUTE_KEYS = new Set(['content_mode', 'store_full_content_topic', 'max_payload_bytes']);

/**
 * The place a route names outside, as a line: "szpital/wyniki" or the filters. A destination expression replaces the
 * MQTT topic and the routing key of an out route (they are never used then), so the line names the expression instead.
 * `kind` = the bridge's: a route of a hospital system names no place, the connection is the place.
 */
export function routePlace(route, kind = '') {
  if (kind === 'mllp') return TB('mllp.place');
  const external = object(parseJson(route.externalJson ?? JSON.stringify(route.external || {})));
  // A journal route names no place outside: it holds journal keys only, or none.
  if (route.direction !== 'in' && Object.keys(external).every((key) => JOURNAL_ROUTE_KEYS.has(key))) return journalModeText(route);
  const mapping = object(parseJson(route.mappingJson ?? JSON.stringify(route.mapping || {})));
  const byExpression = route.direction !== 'in' && mapping.destination ? TB('route.by_destination') : '';
  if (isKafkaExternal(external)) return route.direction === 'in' ? (Array.isArray(external.topics) ? external.topics : []).join(', ') : byExpression || String(external.topic || '');
  if (isAmqpExternal(external)) {
    if (route.direction === 'in') return String(external.queue || '');
    return exchangeLine(external.exchange, byExpression || external.routing_key);
  }
  if (route.direction === 'in') return (Array.isArray(external.filters) ? external.filters : external.filter ? [external.filter] : []).join(', ');
  return byExpression || String(external.topic || external.topic_template || '');
}

/**
 * What an out route sets beyond its place, as short lines for the route's row and window: the destination expression, the
 * added headers and the provenance headers. Empty for a route that sets none of them.
 */
export function routeExtras(route, kind = '') {
  const external = object(parseJson(route.externalJson ?? JSON.stringify(route.external || {})));
  if (kind === 'mllp') return route.direction === 'in' ? [checkText(external.check === 'standard'), external.letters ? TB('mllp.letters_line', { name: lettersText(external.letters) }) : ''].filter(Boolean) : [];
  if (isKafkaExternal(external)) {
    const kafka = [];
    if (route.direction === 'in') {
      const start = KAFKA_START.includes(external.start) ? external.start : 'latest';
      const when = start === 'timestamp' && external.start_timestamp_ms != null ? localDateTimeText(external.start_timestamp_ms) : '';
      kafka.push(TB('route.extra_kafka_in', { start: TB(`route.extra_start.${start}`, { when }) }));
      if (external.max_partitions != null) kafka.push(TB('route.extra_max_partitions', { count: external.max_partitions, n: external.max_partitions }));
    } else {
      const how = PARTITIONERS.includes(external.partitioner) ? external.partitioner : 'key';
      kafka.push(TB('route.extra_kafka_out', { how: TB(`route.extra_partitioner.${how}`, { partition: external.partition ?? '' }) }));
    }
    if (route.direction === 'in') return kafka;
    return [...kafka, ...routeOutExtras(route)];
  }
  return route.direction === 'in' ? [] : routeOutExtras(route);
}

function routeOutExtras(route) {
  const mapping = object(parseJson(route.mappingJson ?? JSON.stringify(route.mapping || {})));
  const cel = (value) => (value && typeof value === 'object' && typeof value.cel === 'string' ? value.cel : '');
  const lines = [];
  if (cel(mapping.destination)) lines.push(TB('route.extra_destination', { expr: cel(mapping.destination) }));
  const names = Object.keys(object(object(mapping.headers).extra));
  if (names.length) lines.push(TB('route.extra_headers_line', { names: names.join(', ') }));
  if (mapping.include_provenance === true) lines.push(TB('route.extra_provenance'));
  return lines;
}

/** What happens to a message that breaks the HL7 standard, in words. */
export const checkText = (checked) => TB(checked ? 'mllp.check_standard' : 'mllp.check_readable');
/** The name of a character set as the form offers it; one that is not offered is shown as it is stored. */
export const lettersText = (name) => (name === '' ? TB('mllp.letters_auto') : HL7_LETTERS.includes(name) ? TB(`mllp.letters_opt.${name.toLowerCase().replace(/[^a-z0-9]+/g, '_')}`) : name);

/** Whether a route form has been started: something typed that "Dodaj trasę" has not taken yet. */
export function routeDraftStarted(draft) {
  const typed = [draft.topic, draft.destination, draft.extraHeaders, draft.kind === 'amqp' ? draft.exchange || draft.routingKey || draft.queue : draft.place || draft.filters];
  return typed.some((v) => String(v || '').trim() !== '');
}

/** "orders → created": the exchange (or the default one) and the routing key an out route sends with. */
const exchangeLine = (exchange, key) => {
  const name = String(exchange || '') || TB('route.default_exchange');
  return key ? `${name} → ${key}` : name;
};

/** The place of a route draft as a line, for the lists that show a draft before it is saved. */
export function routeDraftPlace(draft) {
  if (draft.kind === 'mllp') return TB('mllp.place');
  const byExpression = destinationOf(draft) ? TB('route.by_destination') : '';
  if (draft.kind === 'amqp') {
    const exchange = String(draft.exchange || '').trim();
    const key = String(draft.routingKey || '').trim();
    const out = exchangeLine(exchange, byExpression || key);
    const inn = String(draft.queue || '').trim();
    return draft.direction === 'in' ? inn : draft.direction === 'out' ? out : `${out} / ${inn}`;
  }
  const place = byExpression || String(draft.place || '').trim();
  return draft.direction === 'in' ? filtersOf(draft.filters).join(', ') : draft.direction === 'out' ? place : `${place} / ${filtersOf(draft.filters).join(', ')}`;
}

/** "↑ wyniki-badan → szpital/wyniki" */
export function routeLine(route, kind = '') {
  return `${route.direction === 'in' ? '↓' : '↑'} ${route.topic} ${route.direction === 'in' ? '←' : '→'} ${routePlace(route, kind)}`;
}

/** How a route confirms, in the words of the mockup (never "QoS"). */
export function confirmText(route) {
  // An AMQP route has no QoS: it publishes with confirms (`once`) and acknowledges after the write (`stored`), which is what an absent QoS reads as.
  const external = object(parseJson(route.externalJson));
  if (route.direction === 'in') return TB(`confirm.in.${external.qos === 0 ? 'none' : 'stored'}`);
  return TB(`confirm.out.${OUT_OF_QOS[external.qos] || 'once'}`);
}

/** The headers rule of a stored route, in words. */
export function headersText(route) {
  const copy = object(object(parseJson(route.mappingJson)).headers).copy;
  if (Array.isArray(copy)) return TB('route.headers_some');
  return TB(`route.headers_${copy === 'none' ? 'none' : 'all'}`);
}

/** The rights a set of routes gives the key of its bridge: read for out, write for in, per topic. */
export function rightsOf(routes) {
  const byTopic = new Map();
  for (const r of routes || []) {
    const row = byTopic.get(r.topic) || { topic: r.topic, read: false, write: false, routes: [] };
    if (r.direction === 'out') row.read = true; else row.write = true;
    row.routes.push(r);
    byTopic.set(r.topic, row);
  }
  return [...byTopic.values()].sort((a, b) => a.topic.localeCompare(b.topic));
}

/** The topics a bridge sends out (they need a hiding rule decision). */
export const outTopics = (routes) => [...new Set((routes || []).filter((r) => r.direction === 'out').map((r) => r.topic))].sort();

// ---------------------------------------------------------------------------
// The whole config of a create and an update
// ---------------------------------------------------------------------------

/**
 * The config the wizard creates. `routes` = the wire routes (`routesFromDraft`).
 * The environment is the node's own: left empty, the server stamps it.
 */
export function buildCreateConfig({ name, kind, connection, routes }) {
  const sections = connectionSections(connection, {});
  return {
    name,
    kind,
    environment: '',
    endpoint: sections.endpoint,
    tls: sections.tls,
    auth: sections.auth,
    limits: sections.limits,
    routes: routes.map(wireRoute),
  };
}

/**
 * The config of an update from the stored detail: everything as it is (the
 * text sections pass through), with `override` applied. Every route keeps its
 * id (the server refuses an update without them).
 */
export function buildUpdateConfig(detail, override = {}) {
  const c = detail.config;
  const config = {
    name: c.name,
    kind: c.kind,
    environment: c.environment || '',
    endpoint: c.endpointJson || '',
    tls: c.tlsJson || '',
    auth: c.authJson || '',
    limits: c.limitsJson || '',
    routes: (override.routes || c.routes.map(storedWireRoute)).map((r) => ({ ...r, routeId: r.routeId })),
  };
  for (const key of ['endpoint', 'tls', 'auth', 'limits']) if (override[key] !== undefined) config[key] = override[key] ?? '';
  return config;
}

// ---------------------------------------------------------------------------
// Detail: nodes, routes, secrets, key
// ---------------------------------------------------------------------------

/** The secrets the server holds as `{ name -> { setAtMs, by } }`. */
export function secretsByName(secrets) {
  return new Map((secrets || []).map((s) => [s.name, { setAtMs: num(s.setAtMs), by: s.setByLabel || null }]));
}

/** "ustawione 12.11 przez Anna Kowalska" / "nie ustawiono"; `fmtWhen` words the date. */
export function secretLine(entry, fmtWhen) {
  if (!entry) return TB('secret.not_set');
  return entry.by ? TB('secret.set_by', { when: fmtWhen(entry.setAtMs), who: entry.by }) : TB('secret.set', { when: fmtWhen(entry.setAtMs) });
}

/** The status of one node as the page's rows need it: a snapshot older than a minute is stale. */
export function nodeRows(status, nodeName = (id, label) => label || id) {
  return (status || []).map((s) => ({
    nodeId: s.nodeId,
    label: nodeName(s.nodeId, s.nodeLabel) || s.nodeLabel || s.nodeId,
    isLocal: Boolean(s.isLocal),
    state: s.stale ? 'no_report' : shownState(s.state, s.detailCode),
    sinceMs: num(s.sinceMs),
    stale: Boolean(s.stale),
    protocol: s.protocol || null,
    detail: codedDetail(s.detailCode, s.detail),
    certExpiresMs: s.certExpiresMs == null ? null : num(s.certExpiresMs),
    routes: s.routes || [],
    tsMs: num(s.tsMs),
  }));
}

/**
 * The routes with their figures summed over the fresh node snapshots:
 * `{ routeId, state, rate-less counters, lag, msgs, errors, rejected, dropped, loopDropped, deduplicated, fenced, sourceDropped, lastError }`.
 * The state of a route is the most telling one across nodes that run it
 * (anything but `idle`), `idle` when none does.
 */
export function routeFigures(status) {
  const out = new Map();
  for (const node of (status || []).filter((s) => !s.stale)) {
    for (const r of node.routes || []) {
      const row = out.get(r.routeId) || { routeId: r.routeId, direction: r.direction, topic: r.topic, state: 'idle', sinceMs: 0, lag: 0, msgs: 0, bytes: 0, errors: 0, rejected: 0, dropped: 0, loopDropped: 0, deduplicated: 0, fenced: 0, lastError: null, detail: null, positions: [], positionsTsMs: 0, cursorReset: null };
      row.lag += num(r.lag);
      row.msgs += num(r.msgs);
      row.bytes += num(r.bytes);
      row.errors += num(r.errors);
      row.rejected += num(r.rejected);
      row.dropped += num(r.dropped);
      row.loopDropped += num(r.loopDropped);
      row.deduplicated += num(r.deduplicated);
      row.fenced += num(r.fenced);
      if (r.state !== 'idle' && (row.state === 'idle' || stateRank(r.state) > stateRank(row.state))) { row.state = r.state; row.sinceMs = num(r.sinceMs); row.detail = codedDetail(r.detailCode, r.detail); }
      if (r.lastError && (!row.lastError || num(r.lastError.ms) > num(row.lastError.ms))) row.lastError = r.lastError;
      // The read position of an in route is the one of the node that runs it: the newest snapshot that has one.
      if (Array.isArray(r.sourcePositions) && r.sourcePositions.length && num(node.tsMs) >= row.positionsTsMs) { row.positions = r.sourcePositions; row.positionsTsMs = num(node.tsMs); }
      if (r.cursorReset && (!row.cursorReset || num(r.cursorReset.atMs) > num(row.cursorReset.atMs))) row.cursorReset = r.cursorReset;
      out.set(r.routeId, row);
    }
  }
  return out;
}

const stateRank = (state) => (PROBLEM_STATES.has(state) ? 3 : state === 'paused_by_admin' || state === 'waiting_for_replication' ? 2 : state === 'running' ? 1 : 0);

/** The sum of a counter over every route of a status (drop counters, loop drops). */
export function totalOf(figures, field) {
  let sum = 0;
  for (const r of figures.values()) sum += num(r[field]);
  return sum;
}

export const HISTORY_STEP_MS = 900_000;
const HISTORY_WINDOW_MS = 86_400_000;
const HISTORY_MAX_POINTS = 2000;

/** The time of a history sample in epoch ms, whatever it is called or counted in (seconds below year 5138 in ms). */
function sampleTime(p) {
  const raw = p?.tsMs ?? p?.ts_ms ?? p?.timestampMs ?? p?.atMs ?? p?.ts ?? p?.tsSecs ?? p?.ts_secs;
  const n = Number(raw);
  if (!Number.isFinite(n) || n <= 0) return null;
  return n < 100_000_000_000 ? n * 1000 : n;
}

/** The messages a sample carries: out and in together, or the one total the sample has. */
function sampleMessages(p) {
  const out = p?.outMsgs ?? p?.out_msgs;
  const inn = p?.inMsgs ?? p?.in_msgs;
  if (out != null || inn != null) return num(out) + num(inn);
  return num(p?.msgs ?? p?.messages ?? p?.count ?? p?.value);
}

/**
 * The chart points of the 24 hours: this node's samples, messages per bucket, out and in together.
 * The line is contiguous: a bucket without a sample is a zero, the series runs on to the bucket of `nowMs`,
 * and a lone sample stays one point (the page draws it as a dot, not as a made-up line).
 */
export function historyPoints(history, nowMs = Date.now()) {
  const samples = (history || []).map((p) => ({ x: sampleTime(p), y: sampleMessages(p) })).filter((p) => p.x != null)
    .sort((a, b) => a.x - b.x);
  if (!samples.length) return [];
  let step = HISTORY_STEP_MS;
  for (let i = 1; i < samples.length; i += 1) {
    const gap = samples[i].x - samples[i - 1].x;
    if (gap > 0 && gap < step) step = gap;
  }
  step = Math.max(step, 60_000);
  const floor = nowMs - HISTORY_WINDOW_MS;
  const points = [];
  for (const s of samples) {
    if (s.x < floor) continue;
    for (let at = points.length ? points[points.length - 1].x + step : null; at != null && at <= s.x - step * 0.5 && points.length < HISTORY_MAX_POINTS; at += step) points.push({ x: at, y: 0 });
    points.push(s);
  }
  while (points.length && points[points.length - 1].x + step <= nowMs && points.length < HISTORY_MAX_POINTS) points.push({ x: points[points.length - 1].x + step, y: 0 });
  return points;
}

/** The newest point later than `lastX`, for the chart that only appends. */
export const newerPoints = (points, lastX) => points.filter((p) => p.x > lastX);

// ---------------------------------------------------------------------------
// The connection test
// ---------------------------------------------------------------------------

export const TEST_STEPS = ['config', 'driver', 'address', 'tls', 'connect', 'places'];
/** The texts of the PostgreSQL connection settings TB-08 added: the leave to connect without TLS, the table names, a node's version. */
export const TC = (key, params) => I18n.t(`tentabus.connections.${key}`, params);
const TEST_CODES = new Set(['ok', 'skipped', 'config_invalid', 'driver_unavailable', 'address_unresolved', 'address_not_allowed', 'tls_invalid', 'auth_refused', 'connect_failed', 'place_missing', 'place_refused', 'place_maintenance_refused', 'queue_locked', 'port_not_opened']);
const TEST_HINTS = new Set(['check_port', 'fix_configuration', 'driver_unavailable', 'fix_hosts', 'check_address', 'check_certificates', 'check_login', 'check_server', 'check_places', 'check_rights']);

/** Splits a step's `key=value` facts. */
export function stepFacts(detail) {
  const out = {};
  for (const part of String(detail || '').split(/\s+/)) {
    const at = part.indexOf('=');
    if (at > 0) out[part.slice(0, at)] = part.slice(at + 1);
  }
  return out;
}

/**
 * The rows of the result: `{ step, label, result: 'ok'|'err'|'skip', ms, text, hint }`.
 * The server's words are tokens: they are worded here, never shown raw. `routes` = the routes the test was run on
 * (`routeId` and the route's own fields): a failing `places` step names its route by `route=<id>`, and the row says which one.
 * `kind` = the bridge's: a Kafka bridge's places are topics, so what to do about a missing one is worded for them.
 */
export function testRows(steps, fmtDate = (ms) => String(ms), routes = [], kind = '') {
  const opensPort = (steps || []).some((s) => s.step === 'address' && s.ok && stepFacts(s.detail).listen);
  return (steps || []).flatMap((s) => {
    const places = kind === 'kafka' && s.step === 'places' && !s.ok ? placeRows(s, routes) : null;
    if (places) return places;
    return [oneTestRow(s, fmtDate, routes, kind, opensPort)];
  });
}

/** The `place=<route>:<code>:<topic>:<a>:<b>` facts of a failed places step, one per place that is not fine ("-" = not given). */
export function placeFacts(detail) {
  return String(detail || '').split(/\s+/).filter((part) => part.startsWith('place=')).map((part) => {
    const [routeId, code, topic, a, b] = part.slice(6).split(':');
    const value = (v) => (v == null || v === '-' ? '' : v);
    return { routeId, code, topic: value(topic), a: value(a), b: value(b) };
  }).filter((p) => p.routeId && p.code);
}

// The places check of a Kafka bridge as one row per topic: the ones that fail, with what is wrong and what to do, and the ones that are fine.
function placeRows(step, routes) {
  const bad = placeFacts(step.detail);
  if (!bad.length) return null;
  const facts = stepFacts(step.detail);
  const row = (label, result, text, hint = '') => ({ step: 'places', label, result, ms: result === 'err' ? num(step.ms) : null, text, hint });
  const rows = bad.map((p) => {
    // The partitions of a route are counted over all its topics: its own place names them.
    const own = (routes || []).find((r) => r.routeId === p.routeId);
    const label = TB('test.place_topic', { topic: p.topic || (own ? routePlace(own) : '') || TB('test.place_unnamed') });
    const params = { topic: p.topic, partition: p.a, count: p.b, n: Number(p.b) };
    if (p.code === 'topic_not_found') return row(label, 'err', TB('test.place.topic_not_found'), TB('test.hint.check_places_kafka'));
    if (p.code === 'partition_not_found') return row(label, 'err', TB('test.place.partition_not_found', params), TB('test.hint.check_partition_kafka'));
    if (p.code === 'too_many_partitions') return row(label, 'err', TB('test.place.too_many_partitions', { topic: p.topic || (own ? routePlace(own) : ''), count: p.a, n: Number(p.a), max: p.b }), TB('test.hint.check_max_partitions_kafka'));
    if (p.code === 'topic_not_authorized') return row(label, 'err', TB('test.place.topic_not_authorized'), TB('test.hint.check_rights_kafka'));
    return row(label, 'err', TB('test.msg.config_invalid'), TB('test.hint.fix_configuration'));
  });
  const badIds = new Set(bad.map((p) => p.routeId));
  const fine = (routes || []).filter((r) => r.routeId && !badIds.has(r.routeId));
  if (fine.length) {
    // A topic named by more than one route is one row.
    const seen = new Set();
    for (const r of fine) {
      const place = routePlace(r);
      if (!place || seen.has(place)) continue;
      seen.add(place);
      rows.push(row(TB('test.place_topic', { topic: place }), 'ok', TB('test.ok.place_exists')));
    }
  } else if (Number(facts.ok) > 0) {
    rows.push(row(TB('test.step.places'), 'ok', TB('test.ok.places_more', { count: Number(facts.ok), n: Number(facts.ok) })));
  }
  return rows;
}

/**
 * The table names a PostgreSQL journal's schema already gives to something that is not the traffic statistics
 * (the `names` step of the test, `names_taken`): `{ schema, table, count }` of the first one, or `null` when the
 * names are free or were not looked at. The statistics settings warn with it before a save.
 */
export function namesTaken(result) {
  const step = (result?.steps || []).find((s) => s.step === 'names' && s.messageCode === 'names_taken');
  if (!step) return null;
  const facts = stepFacts(step.detail);
  return { schema: facts.schema || '', table: facts.table || '', count: Number(facts.count) || 1 };
}

// The names step: a taken name does not fail the test (the journal itself works), it is a warning for the statistics.
function namesRow(s) {
  const taken = namesTaken({ steps: [s] });
  const unknown = !taken && String(s.detail || '').trim() === 'unknown';
  const text = taken ? TC('table_names.detail', taken) : TC(unknown ? 'table_names.unknown' : 'table_names.free');
  return { step: 'names', label: TC('table_names.step'), result: taken ? 'warn' : unknown ? 'skip' : 'ok', ms: unknown ? null : num(s.ms), text, hint: '' };
}

function oneTestRow(s, fmtDate, routes, kind, opensPort) {
  if (s.step === 'names') return namesRow(s);
  const facts = stepFacts(s.detail);
  // A kind with no places to check (MQTT) answers `none`: shown as not tried, never as "exist".
  const notApplicable = s.step === 'places' && s.ok && String(s.detail || '').trim() === 'none';
  const result = s.messageCode === 'skipped' || notApplicable ? 'skip' : s.ok ? 'ok' : 'err';
  let text = TB(`test.msg.${TEST_CODES.has(s.messageCode) ? s.messageCode : 'unknown'}`);
  if (notApplicable) text = TB('test.ok.places_none');
  else if (s.ok) {
    if (s.step === 'driver' && facts.kind) text = TB('test.ok_driver', { kind: kindLabel(facts.kind) });
    else if (s.step === 'address' && facts.listen) text = TB('test.ok_address_listen');
    else if (s.step === 'address' && facts.hosts) text = TB('test.ok_address', { hosts: facts.hosts, h: facts.hosts, addresses: facts.addresses || '0', a: facts.addresses || '0' });
    else if (s.step === 'tls') text = facts.mode === 'off' ? TB('test.ok_tls_off') : facts.not_after_ms ? TB('test.ok_tls_until', { date: fmtDate(Number(facts.not_after_ms)) }) : TB('test.ok_tls');
    // A missing queue the bridge will create is not an existing place: it is said so.
    else if (s.step === 'places' && String(s.detail || '').trim() === 'create') text = TB('test.ok.places_create');
    // With no right check available the topics are only known to exist.
    else if (s.step === 'places' && facts.rights === 'unverified') text = TB('test.ok.places_unverified');
    // A Kafka connection also reached every server the cluster named: how many.
    else if (s.step === 'connect' && Number(facts.brokers) > 0) text = TB(facts.login === 'none' ? 'test.ok.connect_brokers_nologin' : 'test.ok.connect_brokers', { count: Number(facts.brokers), n: Number(facts.brokers) });
    else if (s.step === 'connect' && opensPort) text = TB('test.ok.port');
    else if (s.step === 'connect' && kind === 'mllp') text = TB('test.ok.connected');
    // A connection with no login was not logged in.
    else if (s.step === 'connect' && facts.login === 'none') text = TB('test.ok.connect_nologin');
    else text = TB(`test.ok.${s.step}`);
  } else if (result === 'err') {
    if (s.step === 'config' && facts.section) text = TB(`test.config_section.${['tls', 'mapping', 'driver'].includes(facts.section) ? facts.section : 'other'}`);
    // The setting the server refused, when it names one ("endpoint.hosts"): the group it belongs to in words.
    if (s.step === 'config' && facts.field) {
      const known = ['endpoint.hosts', 'endpoint.port'].includes(facts.field) ? facts.field.replace('.', '_') : ['endpoint', 'auth', 'limits'].includes(facts.field.split('.')[0]) ? facts.field.split('.')[0] : 'other';
      text = `${text} ${TB('test.config_field', { field: TB(`test.field.${known}`) })}`;
    }
    // A refused setting the server names by its code ("code=vhost_not_allowed") says which one.
    if (s.step === 'connect' && facts.code && facts.code !== 'config_invalid' && KNOWN_ERRORS.has(facts.code)) text = `${text} ${errorText(facts.code)}.`;
    // An answer the bridge cannot read is not a wrong setting of the bridge: the sentence stands alone.
  if (s.step === 'connect' && facts.code === 'protocol') text = `${errorText('protocol')}.`;
  if (s.step === 'connect' && facts.broker) text = `${text} ${TB('test.broker_named', { broker: facts.broker })}`;
    if (facts.timeout) text = `${text} ${TB('test.timeout')}`;
    // The route the places step stopped at: said by its line (topic and place), never by an id.
    const named = s.step === 'places' && facts.route ? (routes || []).find((r) => r.routeId === facts.route) : null;
    if (named) text = `${text} ${TB('test.route_named', { route: routeLine(named, kind) })}`;
  }
  const hintKey = kind === 'kafka' && (s.hintCode === 'check_places' || s.hintCode === 'check_rights') ? `${s.hintCode}_kafka` : s.hintCode;
  let hint = s.hintCode && TEST_HINTS.has(s.hintCode) ? TB(`test.hint.${hintKey}`) : '';
  // An address the security rules refuse (loopback outside Dev, a metadata or link-local address) is not an address "the node cannot see".
  if (s.messageCode === 'address_not_allowed' && result === 'err') hint = TB(facts.reason === 'loopback_dev_only' ? 'test.loopback_dev_only' : 'test.hint.address_not_allowed');
  if (facts.sni === 'none' && result === 'err') hint = `${hint} ${TB('test.sni_none')}`.trim();
  if (facts.code === 'hung_up' && result === 'err') hint = TB('test.hint.check_peer');
  if (facts.code === 'vhost_not_allowed' && result === 'err') hint = TB('test.hint.check_vhost');
  // A server that answers in a way the bridge does not speak: most often the port of another listener (login or TLS expected, or the other way round).
  if (facts.code === 'protocol' && result === 'err') hint = TB(kind === 'kafka' ? 'test.hint.check_listener_kafka' : 'test.hint.check_listener');
  return { step: s.step, label: TB(`test.step.${TEST_STEPS.includes(s.step) ? s.step : 'other'}`), result, ms: num(s.ms), text, hint };
}

/** The tone and the title of the whole result: the first failing step names what failed. */
export function testSummary(result, kind = '') {
  const steps = result?.steps || [];
  const failed = steps.find((s) => !s.ok && s.messageCode !== 'skipped');
  if (!failed) return { ok: Boolean(result?.ok), tone: result?.ok ? 'success' : 'warning', step: null };
  // The server is reached and only a topic a route names is wrong: the connection works, the route will report an error.
  if (kind === 'kafka' && failed.step === 'places') {
    const bad = placeFacts(failed.detail);
    if (bad.length) return { ok: false, tone: 'warning', step: failed.step, places: bad.length, missing: bad.length === 1 && bad[0].code === 'topic_not_found', route: bad[0].routeId };
  }
  return { ok: false, tone: 'danger', step: failed.step };
}

// ---------------------------------------------------------------------------
// Journal
// ---------------------------------------------------------------------------

export const JOURNAL_ACTIONS = new Set(['create', 'update', 'delete', 'enable', 'disable', 'route_add', 'route_change', 'route_remove', 'connection_change', 'key_disable', 'key_enable', 'secret_set', 'secret_clear', 'key_refused', 'test', 'unencrypted_confirmed', 'state', 'delivery_failed', 'delivery_retry', 'data_gap', 'loop_dropped', 'cursor_reset', 'content_mode', 'full_content_confirmed', 'full_content_withdrawn']);
export const JOURNAL_FACT_KEYS = new Set(['name', 'enabled', 'topic', 'direction', 'hosts_changed', 'options_changed', 'tls_changed', 'auth_changed', 'limits_changed', 'environment_changed', 'secret', 'reason', 'from', 'to', 'count', 'attempted', 'rights_removed', 'policies_removed', 'key_kept', 'ok', 'code', 'last', 'old', 'new', 'previous_topic']);
const YES = new Set(['yes', 'true', '1']);
const NO = new Set(['no', 'false', '0']);
// Facts that are counts: printed as the number the server wrote, never read as yes/no (a count of 1 is not "yes").
const NUMERIC_FACTS = new Set(['count', 'attempted', 'rights_removed', 'policies_removed']);

/** The title of a journal row: its `code` (the action without `bus.bridge.`), else the action itself. */
export function journalTitle(entry) {
  const raw = typeof entry === 'string' ? entry : (entry?.code || entry?.action);
  const short = String(raw || '').replace(/^bus\.bridge\./, '');
  return TB(`journal.${JOURNAL_ACTIONS.has(short) ? short : 'other'}`);
}

// Fact values the server sends as tokens, by fact key: one entry per token (adding a code later is one line here and its text in the locale files).
const FACT_TOKENS = {
  secret: { password: 'secret.name_password', client_key_pem: 'secret.name_client_key_pem', client_key_password: 'secret.name_client_key_password', sasl_password: 'secret.name_sasl_password' },
  reason: { hosts_changed: 'journal_reason.hosts_changed' },
  direction: { in: 'journal_val.in', out: 'journal_val.out', both: 'journal_val.both' },
  from: { none: 'journal_val.none', metadata: 'journal_val.metadata', content_masked: 'journal_val.content_masked' },
  to: { none: 'journal_val.none', earliest: 'journal_val.earliest', latest: 'journal_val.latest', timestamp: 'journal_val.timestamp', metadata: 'journal_val.metadata', content_masked: 'journal_val.content_masked' },
  last: { none: 'journal_val.none' },
  code: { ok: 'journal_val.ok', skipped: 'journal_val.skipped', connect_failed: 'last_error.connect' },
};
// Facts that carry a bridge state or a last-error code reuse the words of the state chips and of the route errors.
const STATE_FACTS = new Set(['from', 'to']);
const ERROR_FACTS = new Set(['last', 'code']);

/** One fact's value in words: yes/no, a known token of its key, a state, an error code; any other value is the short plain token the server sent. */
function journalValue(key, value) {
  const v = String(value ?? '');
  if (NUMERIC_FACTS.has(key)) return v;
  if (YES.has(v)) return TB('journal_val.yes');
  if (NO.has(v)) return TB('journal_val.no');
  const token = FACT_TOKENS[key]?.[v];
  if (token) return TB(token);
  if (STATE_FACTS.has(key) && STATE_TONES[v]) return stateLabel(v);
  if (ERROR_FACTS.has(key) && KNOWN_ERRORS.has(v)) return errorText(v);
  return v;
}

/**
 * The facts of a journal row as one line ("nazwa x, topik y, kierunek na zewnątrz"). Only the whitelisted keys are
 * worded; the raw `details` text is never shown. A fact the screen does not know is left out.
 */
export function journalFacts(facts, code = '') {
  // A state row folds the changes of one minute: its count says how many, which the bare word "liczba" does not.
  const COUNT_LABEL = { state: 'count_changes', data_gap: 'count_lost' };
  const labelOf = (key) => (key === 'count' && COUNT_LABEL[code] ? COUNT_LABEL[code] : key);
  return (Array.isArray(facts) ? facts : [])
    .filter((f) => JOURNAL_FACT_KEYS.has(f?.key))
    .map((f) => TB(`journal_key.${labelOf(f.key)}`, { value: journalValue(f.key, f.value) }))
    .join(', ');
}

/** When a journal row happened: `tsMs` (0 = unknown) in the reader's time, '-' when the server did not know. */
export function journalWhen(entry, fmtWhen) {
  const ms = num(entry?.tsMs);
  return ms > 0 ? fmtWhen(ms) : '-';
}

// ---------------------------------------------------------------------------
// Coded details ("topic=prod node=dev")
// ---------------------------------------------------------------------------

export const DETAIL_CODES = new Set(['topic_environment_mismatch', 'bridge_environment_mismatch', 'secret_missing', 'secret_awaited', 'journal_content_needs_rule', 'journal_rule_conceals_nothing']);

export const envWord = (v) => {
  const key = `settings_environment.badge_${String(v || '').toLowerCase()}`;
  const word = I18n.t(key);
  return word && word !== key ? word : String(v || '-');
};

/**
 * A route topic of another environment than the bridge runs in: `{ topic, bridge }` (the two environments, lowercase)
 * or `null`, also when either one is not known. The engine fences such a topic, so the route never moves and the bridge
 * reports `environment_mismatch` (`supervisor`: `topic_environment_mismatch`). `topicEnvironment(name)` names a topic's.
 */
export function topicEnvironmentClash(topic, topicEnvironment, bridgeEnvironment) {
  if (!topic || typeof topicEnvironment !== 'function') return null;
  const t = String(topicEnvironment(topic) || '').toLowerCase();
  const b = String(bridgeEnvironment || '').toLowerCase();
  return t && b && t !== b ? { topic: t, bridge: b } : null;
}

/**
 * The sentence of a coded detail, or `null` when the server sent none (free text is not shown: it may name the
 * remote server's own words). `facts` are the `key=value` pairs of `detail`.
 */
export function detailSentence(code, detail) {
  if (!code) return null;
  const facts = stepFacts(detail);
  const params = { ...facts, topic: envWord(facts.topic), node: envWord(facts.node), bridge: envWord(facts.bridge) };
  if (facts.secret) params.secret = TB(`secret.name_${['password', 'client_key_pem', 'client_key_password'].includes(facts.secret) ? facts.secret : 'other'}`);
  return TB(`detail_code.${DETAIL_CODES.has(code) ? code : 'other'}`, params);
}

/** What a multi-step save stored and what it did not, in one sentence: "Zapisano: trasa na zewnątrz. Nie zapisano: trasa z zewnątrz. Powód: ...". */
export function partialText({ saved = [], notSaved = [], reason = '' }) {
  const list = (items) => items.map((k) => TB(`partial.what.${k}`)).join(', ');
  return TB('notice.partial_text', { saved: list(saved), notSaved: list(notSaved), reason });
}

/**
 * "Usunięto też odbiorców mostka: 2": the groups of this node that went with the route (the server deletes them within
 * seconds). Empty when no consumer goes with it.
 */
export function consumersRemovedText(count) {
  const n = num(count);
  return n > 0 ? TB('notice.consumers_removed', { count: n }) : '';
}

const codedDetail = (code, detail) => detailSentence(code, detail);

// ---------------------------------------------------------------------------
// The lock of a bridge's key and consumers
// ---------------------------------------------------------------------------

/** The bridge a consumer group belongs to (`k:<key uid>.br-<route id>`), or `null`. */
export function bridgeOfGroup(group, bridges) {
  const m = /^k:([^.]+)\.br-(.+)$/.exec(String(group || ''));
  if (!m) return null;
  const bridge = (bridges || []).find((b) => b.keyUid === m[1]);
  return bridge ? { bridge, routeId: m[2] } : null;
}

/**
 * A bridge consumer whose route is no longer in any bridge (the route or the bridge was deleted): `{ routeId }`, else `null`.
 * Only said when the bridges are loaded, and, for a bridge that is there, when its routes are known (`routesKnown`).
 * The server sweeps such a group by itself.
 */
export function orphanBridgeGroup(group, bridges) {
  const m = /^k:([^.]+)\.br-(.+)$/.exec(String(group || ''));
  if (!m || !Array.isArray(bridges)) return null;
  const bridge = bridges.find((b) => b.keyUid === m[1]);
  if (!bridge) return { routeId: m[2] };
  if (bridge.routesKnown !== true) return null;
  return (bridge.routes || []).some((r) => r.routeId === m[2]) ? null : { routeId: m[2] };
}

/**
 * Why a bridge's consumer is not running although its group is not paused: its bridge is switched off (`bridge_paused`) or the
 * bridge's key is (`key_disabled`); `null` when nothing stops it. Read from the bridge's list row, so it needs no extra call.
 */
export function bridgeConsumerStop(hit) {
  const b = hit?.bridge;
  if (!b) return null;
  if (b.state === 'key_disabled') return 'key_disabled';
  if (b.state === 'bridge_disabled' || b.enabled === false) return 'bridge_paused';
  return null;
}

/**
 * The consumer groups of a stats snapshot with their bridge names: a bridge's group (`k:<key uid>.br-<route id>`) carries its
 * `displayLabel` ("Mostek x · trasa a → b"), a group of a deleted route says so, any other group is left as it is.
 * `dropOrphans` leaves the groups of deleted routes out (the overview: they are no lagging consumer).
 */
export function groupsWithBridgeLabels(groups, bridges, { dropOrphans = false } = {}) {
  return (groups || []).flatMap((g) => {
    const orphan = orphanBridgeGroup(g.group, bridges);
    if (orphan) return dropOrphans ? [] : [{ ...g, displayLabel: orphanConsumerLabel() }];
    const hit = bridgeOfGroup(g.group, bridges);
    if (hit) return [{ ...g, displayLabel: bridgeConsumerLabel(hit) }];
    return [/^k:[^.]+\.br-.+$/.test(String(g.group)) ? { ...g, displayLabel: TB('integ.consumers.bridge_generic') } : g];
  });
}

/** The name of a consumer of a deleted route: nothing about that route is left to name it by. */
export const orphanConsumerLabel = () => TB('integ.consumers.orphan_label');

/** What a bridge's consumer is called: the bridge and the route it carries ("Mostek x · trasa topik → miejsce"); the bridge alone while its routes are not loaded. */
export function bridgeConsumerLabel(hit) {
  const route = (hit.bridge.routes || []).find((r) => r.routeId === hit.routeId);
  if (!route) return TB('integ.consumers.label_bridge', { bridge: hit.bridge.name });
  return TB('integ.consumers.label', { bridge: hit.bridge.name, route: `${route.topic} ${route.direction === 'in' ? '←' : '→'} ${routePlace(route, hit.bridge.kind)}` });
}

/** The topic rights of a general key as the "Zakres" column says them: up to `max` names, then "+N". */
export function scopeTopicsText(rights, max = 3) {
  const reads = [...new Set((rights || []).filter((r) => r.action === 'read' && r.accessLevel === 'allow').map((r) => r.topic))].sort();
  const writes = [...new Set((rights || []).filter((r) => r.action === 'write' && r.accessLevel === 'allow').map((r) => r.topic))].sort();
  const names = (list) => (list.length <= max ? list.join(', ') : `${list.slice(0, max).join(', ')} +${list.length - max}`);
  return { reads: reads.length ? names(reads) : '', writes: writes.length ? names(writes) : '', all: reads.length + writes.length };
}

/** A wire route made of open sections as the stored shape (text sections), for the checks that read stored routes. */
export function asStored(route) {
  return {
    ...route,
    externalJson: JSON.stringify(route.external ?? {}),
    mappingJson: JSON.stringify(route.mapping ?? {}),
    loopGuardJson: JSON.stringify(route.loopGuard ?? {}),
    onRejectJson: route.onReject ?? '',
  };
}

/** "MQTT 5" / "MQTT 3.1.1" / "AMQP 0-9-1" / "Kafka" / "SQLite" / "PostgreSQL" from what a node reports for the live connection; `null` when none. */
export function protocolLabel(protocol) {
  if (!protocol) return null;
  if (/mllp/i.test(String(protocol))) return 'MLLP';
  if (/amqp/i.test(String(protocol))) return 'AMQP 0-9-1';
  if (/kafka/i.test(String(protocol))) return 'Kafka';
  if (/sqlite/i.test(String(protocol))) return 'SQLite';
  if (/postgres/i.test(String(protocol))) return 'PostgreSQL';
  return /3/.test(String(protocol)) ? 'MQTT 3.1.1' : 'MQTT 5';
}

/**
 * The bridges that have a route on `topic`: `[{ bridge, routes: [{ direction, line }] }]`, from the list and the stored
 * configs (`details`: bridge id -> detail). A bridge whose config is not loaded is left out; the server still refuses.
 */
export function bridgesUsingTopic(list, details, topic) {
  const out = [];
  for (const b of list || []) {
    const routes = (details?.get?.(b.bridgeId)?.config?.routes || []).filter((r) => r.topic === topic);
    if (routes.length) out.push({ bridge: b.name, bridgeId: b.bridgeId, routes: routes.map((r) => ({ direction: r.direction, line: `${r.topic} ${r.direction === 'in' ? '←' : '→'} ${routePlace(r, b.kind)}` })) });
  }
  return out;
}
