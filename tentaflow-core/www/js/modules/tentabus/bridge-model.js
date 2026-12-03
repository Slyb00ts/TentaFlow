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

const KIND_LABELS = { mqtt: 'MQTT', kafka: 'Kafka', amqp: 'RabbitMQ' };
export const kindLabel = (kind) => KIND_LABELS[kind] || String(kind || '');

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
  'driver_unavailable', 'topic_missing', 'topic', 'offset_gap', 'access_denied', 'environment', 'open_consumer', 'fetch', 'send', 'delivery', 'delivery_failure', 'publish',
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

const BLOCKER_REASONS = new Set(['lacks_bridge_support', 'not_answering', 'unchecked', 'membership_unknown']);

/** One line for a blocker: "Serwer B ma starszą wersję…"; `nodeName(id)` names a node the server only gave an id. */
export function blockerLine(blocker, nodeName = (id) => id) {
  const reason = BLOCKER_REASONS.has(blocker.reason) ? blocker.reason : 'unknown';
  const node = blocker.nodeLabel || nodeName(blocker.nodeId) || '';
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
  'bridge_corrupt', 'bridge_db_error', 'bridge_key_managed', 'bridge_key_protected', 'topic_used_by_bridge',
];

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
  if (code === 'bridge_nodes_not_ready') {
    const lines = parseNodesNotReady(text).map((b) => blockerLine(b, nodeName));
    return `${TB('errors.bridge_nodes_not_ready')}${lines.length ? ` ${lines.join(' ')}` : ''}`;
  }
  if (code === 'bridge_invalid') {
    const m = /\(([a-z0-9_]+)\)\s*$/.exec(text.split('\n')[0]);
    const known = m && KNOWN_INVALID.has(m[1]) ? TB(`errors.invalid.${m[1]}`) : null;
    if (known) return known;
    const detail = bridgeErrorDetail(text).slice(0, 200);
    return detail ? `${TB('errors.bridge_invalid')} ${TB('errors.server_says', { detail })}` : TB('errors.bridge_invalid');
  }
  if (code === 'bridge_tls_invalid' || code === 'bridge_mapping_invalid') {
    const detail = bridgeErrorDetail(text).slice(0, 200);
    return detail ? `${TB(`errors.${code}`)} ${TB('errors.server_says', { detail })}` : TB(`errors.${code}`);
  }
  return TB(`errors.${code}`);
}

/** What the server wrote after the code (the field and the reason): said after the plain words so "check the marked fields" can be followed. */
function bridgeErrorDetail(message) {
  const m = /\bbus\.bridge_(?:invalid|tls_invalid|mapping_invalid):\s*([^\n]*)/.exec(String(message || ''));
  return m ? m[1].trim() : '';
}

const KNOWN_INVALID = new Set(['in_qos2_unsupported', 'route_id_required']);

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

/** The one host a draft names, or why not: `empty`, `invalid` (a scheme, a path, a login or a space in it). */
export function hostProblem(host) {
  const s = String(host || '').trim();
  if (!s) return 'empty';
  if (/[\s@/\\?#]/.test(s) || s.includes('://')) return 'invalid';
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

/** Whether two endpoints name the same servers: a changed address makes the server drop the stored secrets. */
export function hostsChanged(before, after) {
  const norm = (endpoint) => {
    const { hosts, port } = endpointAddresses(endpoint);
    return JSON.stringify([hosts.map((h) => h.trim().toLowerCase()), port]);
  };
  return norm(before) !== norm(after);
}

// ---------------------------------------------------------------------------
// MQTT connection: draft <-> config (PLAN-M5-MOSTKI.md 16.6, 16.7)
// ---------------------------------------------------------------------------

export const SECURITY_MODES = ['off', 'server', 'mutual'];
export const MQTT_VERSIONS = ['auto', 'v5', 'v3'];
export const LOGIN_MODES = ['none', 'plain', 'external'];
/** The five settings the plan accepts but the mockups do not show: `[key, draft field, min, max, default]`. */
export const ADVANCED_ENDPOINT = [
  ['keepalive_s', 'keepaliveS', 5, 1200, 30],
  ['session_expiry_s', 'sessionExpiryS', 60, 604_800, 3600],
  ['connect_timeout_ms', 'connectTimeoutMs', 1000, 120_000, 10_000],
  ['request_timeout_ms', 'requestTimeoutMs', 1000, 300_000, 30_000],
  ['max_inflight', 'maxInflight', 1, 10_000, 1000],
];
/** `limits`: whole numbers, in bytes or messages: `[key, draft field, default]` (defaults of `bus/bridge/pump.rs`). */
export const LIMIT_KEYS = [
  ['max_inflight_bytes', 'maxInflightBytes', 8 * 1024 * 1024],
  ['max_inflight_msgs', 'maxInflightMsgs', 1000],
  ['max_msg_bytes', 'maxMsgBytes', 8 * 1024 * 1024],
];

/** A new connection draft. Secrets live in `secrets` only while the form is open. */
export function newConnectionDraft(kind = 'mqtt') {
  return {
    kind,
    host: '',
    port: '8883',
    version: 'auto',
    security: 'server',
    caPem: '',
    caName: '',
    certPem: '',
    certName: '',
    serverName: '',
    pin: '',
    login: 'plain',
    username: '',
    keepaliveS: '',
    sessionExpiryS: '',
    connectTimeoutMs: '',
    requestTimeoutMs: '',
    maxInflight: '',
    maxInflightBytes: '',
    maxInflightMsgs: '',
    maxMsgBytes: '',
    confirmPlain: false,
    secrets: { password: '', clientKeyPem: '', clientKeyPassword: '' },
  };
}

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
  const host = hostProblem(draft.host);
  if (host) out.host = host;
  if (portValue(draft.port) == null) out.port = 'invalid';
  if (draft.login === 'plain' && !String(draft.username || '').trim()) out.username = 'empty';
  if (draft.login === 'plain' && !secretsSet.includes('password') && !draft.secrets?.password) out.password = 'empty';
  if (draft.login === 'external' && draft.security !== 'mutual') out.login = 'needs_mutual';
  if (draft.security === 'mutual') {
    if (!String(draft.certPem || '').trim()) out.cert = 'empty';
    if (!secretsSet.includes('client_key_pem') && !draft.secrets?.clientKeyPem) out.clientKey = 'empty';
  }
  if (draft.pin && draft.security !== 'off' && !/^(sha256\/)?[0-9a-fA-F:]{64,95}$/.test(String(draft.pin).trim())) out.pin = 'invalid';
  for (const [, field, min, max] of ADVANCED_ENDPOINT) if (advancedNumber(draft[field], min, max).bad) out[field] = 'range';
  for (const [, field] of LIMIT_KEYS) if (advancedNumber(draft[field], 0, Number.MAX_SAFE_INTEGER).bad) out[field] = 'range';
  return out;
}

/** `endpoint` of the config: only what the draft sets, over what the server already holds (`base`). */
export function buildEndpoint(draft, base = {}) {
  const out = { ...object(base), hosts: [String(draft.host).trim()], port: portValue(draft.port), version: draft.version };
  for (const [key, field, min, max] of ADVANCED_ENDPOINT) {
    const n = advancedNumber(draft[field], min, max);
    if (n.value != null) out[key] = n.value;
    else if (n.empty) delete out[key];
  }
  return out;
}

/** `tls` of the config. A key and its password are secrets: not here. */
export function buildTls(draft, base = {}) {
  const out = { ...object(base) };
  out.mode = draft.security;
  for (const key of ['ca_pem', 'client_cert_pem', 'server_name', 'pin_sha256']) delete out[key];
  if (draft.security === 'off') return { ...out, mode: 'off' };
  if (String(draft.caPem || '').trim()) out.ca_pem = draft.caPem;
  if (String(draft.serverName || '').trim()) out.server_name = String(draft.serverName).trim();
  if (String(draft.pin || '').trim()) out.pin_sha256 = String(draft.pin).trim();
  if (draft.security === 'mutual' && String(draft.certPem || '').trim()) out.client_cert_pem = draft.certPem;
  return out;
}

/** `auth` of the config: the mechanism, and the name when the login has one. */
export function buildAuth(draft, base = {}) {
  const out = { ...object(base) };
  delete out.username;
  out.mechanism = draft.login;
  if (draft.login === 'plain') out.username = String(draft.username).trim();
  return out;
}

/** `limits` of the config, or `null` when nothing is set. */
export function buildLimits(draft, base = null) {
  const out = { ...object(base) };
  for (const [key, field] of LIMIT_KEYS) {
    const n = advancedNumber(draft[field], 0, Number.MAX_SAFE_INTEGER);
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
  const embedded = at > 0 && /^\d+$/.test(first.slice(at + 1)) && !first.endsWith(']') && first.indexOf(':') === at;
  draft.host = embedded ? first.slice(0, at) : first;
  draft.port = embedded ? first.slice(at + 1) : port != null ? String(port) : '';
  draft.version = { v5: 'v5', 5: 'v5', '5.0': 'v5', v3: 'v3', 3: 'v3', '3.1.1': 'v3', 'v3.1.1': 'v3' }[endpoint.version] || 'auto';
  draft.security = SECURITY_MODES.includes(tls.mode) ? tls.mode : 'off';
  draft.caPem = String(tls.ca_pem || '');
  draft.certPem = String(tls.client_cert_pem || '');
  draft.serverName = String(tls.server_name || '');
  draft.pin = String(tls.pin_sha256 || '');
  const mechanism = auth.mechanism || (auth.username ? 'plain' : 'none');
  draft.login = LOGIN_MODES.includes(mechanism) ? mechanism : 'none';
  draft.username = String(auth.username || '');
  for (const [key, field] of ADVANCED_ENDPOINT) draft[field] = endpoint[key] == null ? '' : String(endpoint[key]);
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
export const isUnencrypted = (draft) => draft.security === 'off';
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
  const s = draft.secrets || {};
  const out = [];
  if (draft.login === 'plain' && s.password) out.push({ name: 'password', value: s.password });
  if (draft.security === 'mutual' && s.clientKeyPem) out.push({ name: 'client_key_pem', value: s.clientKeyPem });
  if (draft.security === 'mutual' && s.clientKeyPassword) out.push({ name: 'client_key_password', value: s.clientKeyPassword });
  return out;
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

/** A new route draft. */
export function newRouteDraft(direction = 'out') {
  return {
    routeId: '',
    direction,
    topic: '',
    enabled: true,
    place: '',
    filters: '',
    confirmOut: 'once',
    retain: 'no',
    retained: 'deliver',
    confirmIn: 'stored',
    headers: 'all',
    headerList: '',
    contentType: 'topic',
    contentFixed: '',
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

/**
 * What a route draft still lacks, as `{ field: code }`. `topics` = the topics
 * of the instance a route can name (`null` = not known: the name is not judged).
 */
export function routeProblems(draft, { topics = null } = {}) {
  const out = {};
  if (!draft.topic) out.topic = 'empty';
  else if (String(draft.topic).startsWith('__')) out.topic = 'reserved';
  else if (topics && !topics.includes(draft.topic)) out.topic = 'unknown';
  const dir = draft.direction;
  if (dir === 'out' || dir === 'both') {
    const place = String(draft.place || '').trim();
    if (!place) out.place = 'empty';
    else if (!validMqttTopic(place)) out.place = 'invalid';
  }
  if (dir === 'in' || dir === 'both') {
    const filters = filtersOf(draft.filters);
    if (!filters.length) out.filters = 'empty';
    else if (filters.length > MAX_FILTERS) out.filters = 'too_many';
    else if (filters.some((f) => f.startsWith('$share/'))) out.filters = 'shared';
    else if (!filters.every(validMqttFilter)) out.filters = 'invalid';
  }
  if (draft.headers === 'list' && !headerNamesOf(draft.headerList).length) out.headerList = 'empty';
  if (draft.contentType === 'fixed' && !String(draft.contentFixed || '').trim()) out.contentFixed = 'empty';
  const hops = String(draft.hopsMax ?? '').trim();
  if (!/^\d+$/.test(hops) || Number(hops) < 1 || Number(hops) > 32) out.hopsMax = 'range';
  return out;
}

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
    const outTopic = String(outExt.topic || outExt.topic_template || '');
    if (!outTopic) continue;
    for (const input of live.filter((r) => r.direction === 'in')) {
      const inExt = object(parseJson(input.externalJson));
      const filters = Array.isArray(inExt.filters) ? inExt.filters : inExt.filter ? [inExt.filter] : [];
      const echo = Boolean(object(parseJson(out.loopGuardJson)).allow_echo) || Boolean(object(parseJson(input.loopGuardJson)).allow_echo);
      if (echo) continue;
      const meets = version === 'v5' ? filters.includes(outTopic) : filters.some((f) => filterMatches(f, outTopic));
      if (meets) return { out, in: input };
    }
  }
  return null;
}

/** The loop a draft would make with itself ("w obie strony" on one place), before it is even added. */
export function draftLoop(draft, version = 'auto') {
  if (draft.direction !== 'both' || draft.allowEcho) return false;
  const place = String(draft.place || '').trim();
  const filters = filtersOf(draft.filters);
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
    delete external.topic_template;
    external.topic = String(draft.place).trim();
    external.qos = QOS_OF_OUT[draft.confirmOut] ?? 1;
    external.retain = RETAIN_VALUE[draft.retain] || 'never';
    routes.push({ routeId: original?.routeId || (draft.direction === 'out' ? draft.routeId : ''), direction: 'out', topic: draft.topic, enabled: draft.enabled !== false, external, mapping, loopGuard });
  }
  if (draft.direction === 'in' || draft.direction === 'both') {
    const { original, mapping, loopGuard } = base('in', ids);
    const external = { ...object(parseJson(original?.externalJson)) };
    delete external.filter;
    external.filters = filtersOf(draft.filters);
    external.qos = draft.confirmIn === 'none' ? 0 : 1;
    external.retained = draft.retained;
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
export function routeToDraft(route) {
  const draft = newRouteDraft(route.direction === 'in' ? 'in' : 'out');
  draft.routeId = route.routeId || '';
  draft.topic = route.topic || '';
  draft.enabled = route.enabled !== false;
  const external = object(parseJson(route.externalJson));
  const mapping = object(parseJson(route.mappingJson));
  const guard = object(parseJson(route.loopGuardJson));
  if (route.direction === 'in') {
    draft.filters = (Array.isArray(external.filters) ? external.filters : external.filter ? [external.filter] : []).join('\n');
    draft.confirmIn = external.qos === 0 ? 'none' : 'stored';
    draft.retained = external.retained === 'ignore' ? 'ignore' : 'deliver';
    draft.onReject = parseJson(route.onRejectJson) === 'drop' ? 'drop' : 'quarantine';
  } else {
    draft.place = String(external.topic || external.topic_template || '');
    draft.confirmOut = OUT_OF_QOS[external.qos] || 'once';
    draft.retain = RETAIN_CHOICE[external.retain] || 'no';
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

/** The place a route names outside, as a line: "szpital/wyniki" or the filters. */
export function routePlace(route) {
  const external = object(parseJson(route.externalJson ?? JSON.stringify(route.external || {})));
  if (route.direction === 'in') return (Array.isArray(external.filters) ? external.filters : external.filter ? [external.filter] : []).join(', ');
  return String(external.topic || external.topic_template || '');
}

/** "↑ wyniki-badan → szpital/wyniki" */
export function routeLine(route) {
  return `${route.direction === 'in' ? '↓' : '↑'} ${route.topic} ${route.direction === 'in' ? '←' : '→'} ${routePlace(route)}`;
}

/** How a route confirms, in the words of the mockup (never "QoS"). */
export function confirmText(route) {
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
export function nodeRows(status, nodeName = (id) => id) {
  return (status || []).map((s) => ({
    nodeId: s.nodeId,
    label: s.nodeLabel || nodeName(s.nodeId) || s.nodeId,
    isLocal: Boolean(s.isLocal),
    state: s.stale ? 'no_report' : s.state,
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
 * `{ routeId, state, rate-less counters, lag, msgs, errors, rejected, dropped, loopDropped, sourceDropped, lastError }`.
 * The state of a route is the most telling one across nodes that run it
 * (anything but `idle`), `idle` when none does.
 */
export function routeFigures(status) {
  const out = new Map();
  for (const node of (status || []).filter((s) => !s.stale)) {
    for (const r of node.routes || []) {
      const row = out.get(r.routeId) || { routeId: r.routeId, direction: r.direction, topic: r.topic, state: 'idle', sinceMs: 0, lag: 0, msgs: 0, bytes: 0, errors: 0, rejected: 0, dropped: 0, loopDropped: 0, lastError: null, detail: null };
      row.lag += num(r.lag);
      row.msgs += num(r.msgs);
      row.bytes += num(r.bytes);
      row.errors += num(r.errors);
      row.rejected += num(r.rejected);
      row.dropped += num(r.dropped);
      row.loopDropped += num(r.loopDropped);
      if (r.state !== 'idle' && (row.state === 'idle' || stateRank(r.state) > stateRank(row.state))) { row.state = r.state; row.sinceMs = num(r.sinceMs); row.detail = codedDetail(r.detailCode, r.detail); }
      if (r.lastError && (!row.lastError || num(r.lastError.ms) > num(row.lastError.ms))) row.lastError = r.lastError;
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

export const TEST_STEPS = ['config', 'driver', 'address', 'tls', 'connect'];
const TEST_CODES = new Set(['ok', 'skipped', 'config_invalid', 'driver_unavailable', 'address_unresolved', 'address_not_allowed', 'tls_invalid', 'auth_refused', 'connect_failed']);
const TEST_HINTS = new Set(['fix_configuration', 'driver_unavailable', 'fix_hosts', 'check_address', 'check_certificates', 'check_login', 'check_server']);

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
 * The server's words are tokens: they are worded here, never shown raw.
 */
export function testRows(steps, fmtDate = (ms) => String(ms)) {
  return (steps || []).map((s) => {
    const facts = stepFacts(s.detail);
    const result = s.messageCode === 'skipped' ? 'skip' : s.ok ? 'ok' : 'err';
    let text = TB(`test.msg.${TEST_CODES.has(s.messageCode) ? s.messageCode : 'unknown'}`);
    if (s.ok) {
      if (s.step === 'driver' && facts.kind) text = TB('test.ok_driver', { kind: kindLabel(facts.kind) });
      else if (s.step === 'address' && facts.hosts) text = TB('test.ok_address', { hosts: facts.hosts, h: facts.hosts, addresses: facts.addresses || '0', a: facts.addresses || '0' });
      else if (s.step === 'tls') text = facts.mode === 'off' ? TB('test.ok_tls_off') : facts.not_after_ms ? TB('test.ok_tls_until', { date: fmtDate(Number(facts.not_after_ms)) }) : TB('test.ok_tls');
      else text = TB(`test.ok.${s.step}`);
    } else if (result === 'err') {
      if (s.step === 'config' && facts.section) text = TB(`test.config_section.${['tls', 'mapping', 'driver'].includes(facts.section) ? facts.section : 'other'}`);
      if (facts.timeout) text = `${text} ${TB('test.timeout')}`;
    }
    let hint = s.hintCode && TEST_HINTS.has(s.hintCode) ? TB(`test.hint.${s.hintCode}`) : '';
    // An address the security rules refuse (loopback outside Dev, a metadata or link-local address) is not an address "the node cannot see".
    if (s.messageCode === 'address_not_allowed' && result === 'err') hint = TB(facts.reason === 'loopback_dev_only' ? 'test.loopback_dev_only' : 'test.hint.address_not_allowed');
    if (facts.sni === 'none' && result === 'err') hint = `${hint} ${TB('test.sni_none')}`.trim();
    return { step: s.step, label: TB(`test.step.${TEST_STEPS.includes(s.step) ? s.step : 'other'}`), result, ms: num(s.ms), text, hint };
  });
}

/** The tone and the title of the whole result: the first failing step names what failed. */
export function testSummary(result) {
  const steps = result?.steps || [];
  const failed = steps.find((s) => !s.ok && s.messageCode !== 'skipped');
  if (!failed) return { ok: Boolean(result?.ok), tone: result?.ok ? 'success' : 'warning', step: null };
  return { ok: false, tone: 'danger', step: failed.step };
}

// ---------------------------------------------------------------------------
// Journal
// ---------------------------------------------------------------------------

export const JOURNAL_ACTIONS = new Set(['create', 'update', 'delete', 'enable', 'disable', 'route_add', 'route_change', 'route_remove', 'connection_change', 'key_disable', 'key_enable', 'secret_set', 'secret_clear', 'key_refused', 'test', 'unencrypted_confirmed', 'state', 'delivery_failed', 'delivery_retry', 'data_gap', 'loop_dropped']);
export const JOURNAL_FACT_KEYS = new Set(['name', 'enabled', 'topic', 'direction', 'hosts_changed', 'options_changed', 'tls_changed', 'auth_changed', 'limits_changed', 'environment_changed', 'secret', 'reason', 'from', 'to', 'count', 'attempted', 'rights_removed', 'policies_removed', 'key_kept', 'ok', 'code', 'last']);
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
  from: { none: 'journal_val.none' },
  to: { none: 'journal_val.none' },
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

export const DETAIL_CODES = new Set(['topic_environment_mismatch', 'bridge_environment_mismatch', 'secret_missing']);

export const envWord = (v) => {
  const key = `settings_environment.badge_${String(v || '').toLowerCase()}`;
  const word = I18n.t(key);
  return word && word !== key ? word : String(v || '-');
};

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
    if (orphan) return dropOrphans ? [] : [{ ...g, displayLabel: orphanConsumerLabel(orphan) }];
    const hit = bridgeOfGroup(g.group, bridges);
    if (hit) return [{ ...g, displayLabel: bridgeConsumerLabel(hit) }];
    const raw = /^k:[^.]+\.br-(.+)$/.exec(String(g.group));
    return [raw ? { ...g, displayLabel: TB('integ.consumers.bridge_generic', { route: raw[1].slice(0, 8) }) } : g];
  });
}

/** The name of a consumer of a deleted route: "Odbiorca usuniętej trasy e01b9247". */
export const orphanConsumerLabel = (orphan) => TB('integ.consumers.orphan_label', { route: String(orphan.routeId).slice(0, 8) });

/** What a bridge's consumer is called: the bridge and the route it carries ("Mostek x · trasa topik → miejsce"); a route not loaded yet by its short id. */
export function bridgeConsumerLabel(hit) {
  const route = (hit.bridge.routes || []).find((r) => r.routeId === hit.routeId);
  const text = route ? `${route.topic} ${route.direction === 'in' ? '←' : '→'} ${routePlace(route)}` : hit.routeId.slice(0, 8);
  return TB('integ.consumers.label', { bridge: hit.bridge.name, route: text });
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

/** "MQTT 5" / "MQTT 3.1.1" from what a node reports for the live connection; `null` when none. */
export function protocolLabel(protocol) {
  if (!protocol) return null;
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
    if (routes.length) out.push({ bridge: b.name, bridgeId: b.bridgeId, routes: routes.map((r) => ({ direction: r.direction, line: `${r.topic} ${r.direction === 'in' ? '←' : '→'} ${routePlace(r)}` })) });
  }
  return out;
}
