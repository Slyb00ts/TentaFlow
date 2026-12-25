// =============================================================================
// Plik: codec.js
// Opis: Fasada nad wasm-bindgen glue dla tentaflow-protocol-wasm.
//       Abstrahuje init().then() w pojedyncze `codecReady` Promise i
//       eksportuje typed helpery do budowy binarych frameow WebSocket.
// Przyklad:
//   import { codecReady, encode } from '/js/protocol/codec.js';
//   await codecReady;
//   const frame = encode.meshNodeListRequest(nextCorrelationId());
//   ws.send(frame);
// =============================================================================

// Import glue generated przez wasm-bindgen (wyjscie `wasm-pack build --target web`).
// Plik `wasm_glue.js` + `wasm_glue_bg.wasm` sa produkowane przez build.rs (#32)
// i kopiowane do tego katalogu na release build.
import initWasm, * as wasm from './wasm_glue.js';
import { requests } from './requests.js';
import { initWithFallback } from '../wasm-fallback.js';

let _wasm = null;
let _messageKind = null;

/**
 * Promise rozwiazujacy sie gdy WASM codec jest zainicjalizowany.
 * WSZYSTKIE inne funkcje z tego modulu wymagaja uprzedniego `await codecReady`.
 */
export const codecReady = (async () => {
  await initWithFallback(initWasm, new URL('./wasm_glue_asm.js', import.meta.url));
  _wasm = wasm;
  _messageKind = wasm.messageKind();
  return wasm;
})();

/**
 * Wersja schematu protokolu. Klient musi wyslac ten numer w MetaSchemaVersionCheck
 * przy handshake - mismatch z serwerem = disconnect.
 */
export function schemaVersion() {
  assertReady();
  return _wasm.SCHEMA_VERSION();
}

/**
 * Stale discriminantow message_kind (patrz tentaflow_protocol::envelope::message_kind).
 */
export function messageKind() {
  assertReady();
  return _messageKind;
}

/**
 * Adresuje gotowy frame do innego wezla floty (Routing::Forward). Serwer
 * wykona request na wskazanym wezle i odpowie z tym samym correlation_id.
 * @param {Uint8Array} frame - wyjscie dowolnego `encode.*`
 * @param {string} nodeIdHex - 64-znakowy hex node id (jak w MeshNodeInfo)
 */
export function setForwardTarget(frame, nodeIdHex) {
  assertReady();
  return _wasm.envelopeSetForward(frame, nodeIdHex);
}

// =============================================================================
// Encode helpery (build binary frames)
// =============================================================================

/** Optional wire string: an absent value is `null`, never `''` - the core
 * treats `Some("")` as a filter that matches nothing. */
/** A list of names, or `undefined` (an Option the server reads as "not given") when it was omitted. */
function _optionalNames(value) {
  return value == null ? undefined : value.map(String);
}

function strOrNull(v) {
  return v === undefined || v === null || v === '' ? null : String(v);
}

/** Optional wire number: an absent or unparseable value is `null`, not 0 -
 * a coordinate of 0 is a real place, so the two must stay distinguishable. */
function numOrNull(v) {
  if (v === undefined || v === null || v === '') return null;
  const n = Number(v);
  return Number.isFinite(n) ? n : null;
}

/** A field of a request payload under its camelCase or wire snake_case name. */
function orgField(payload, camel) {
  return payload[camel] ?? payload[camel.replace(/[A-Z]/g, (c) => `_${c.toLowerCase()}`)];
}

/** The `{ kind, id }` pair the org-structure wire uses for a person or target. */
function orgRef(ref) {
  return { kind: String(ref?.kind ?? ''), id: String(ref?.id ?? '') };
}

/** Names of the fields a patch clears - the wire's way to say "set to null". */
function orgClear(payload) {
  const list = orgField(payload, 'clear');
  return Array.isArray(list) ? list.map(String) : [];
}

/** The decisions taken on a dry run: `[{ row, action }]` with the wire's snake_case actions. */
function orgResolutions(payload) {
  const list = orgField(payload, 'resolutions');
  return Array.isArray(list)
    ? list.map((r) => ({ row: Number(r?.row ?? 0), action: String(r?.action ?? ''), login: strOrNull(r?.login) }))
    : [];
}

/** The scalar fields of the file request; the file itself is a separate wasm argument. */
function orgFileRequestFields(payload) {
  return JSON.stringify({
    format: String(orgField(payload, 'format') ?? 'csv'),
    mode: String(orgField(payload, 'mode') ?? 'upsert'),
    as_of: strOrNull(orgField(payload, 'asOf')),
    resolutions: orgResolutions(payload),
  });
}

/**
 * The fields of every org-structure write request as the wire's JSON, from a
 * camelCase (or snake_case) payload. One table serves the single requests and
 * the operations of `orgBatchRequest`, so the two cannot drift apart.
 */
const ORG_WRITE_FIELDS = {
  unitTypeCreate: (payload) => ({
    name: String(orgField(payload, 'name') ?? ''),
    color: strOrNull(orgField(payload, 'color')),
    icon: strOrNull(orgField(payload, 'icon')),
  }),
  unitTypeUpdate: (payload) => ({
    id: String(orgField(payload, 'id') ?? ''),
    name: strOrNull(orgField(payload, 'name')),
    color: strOrNull(orgField(payload, 'color')),
    icon: strOrNull(orgField(payload, 'icon')),
    clear: orgClear(payload),
  }),
  unitTypeDelete: (payload) => ({
    id: String(orgField(payload, 'id') ?? ''),
  }),
  unitCreate: (payload) => ({
    name: String(orgField(payload, 'name') ?? ''),
    code: strOrNull(orgField(payload, 'code')),
    type_id: strOrNull(orgField(payload, 'typeId')),
    parent_unit_id: strOrNull(orgField(payload, 'parentUnitId')),
    color: strOrNull(orgField(payload, 'color')),
    short_name: strOrNull(orgField(payload, 'shortName')),
    valid_from: String(orgField(payload, 'validFrom') ?? ''),
    valid_to: strOrNull(orgField(payload, 'validTo')),
    confirm_backdated: Boolean(orgField(payload, 'confirmBackdated')),
  }),
  unitUpdate: (payload) => ({
    unit_id: String(orgField(payload, 'unitId') ?? ''),
    name: strOrNull(orgField(payload, 'name')),
    code: strOrNull(orgField(payload, 'code')),
    type_id: strOrNull(orgField(payload, 'typeId')),
    color: strOrNull(orgField(payload, 'color')),
    short_name: strOrNull(orgField(payload, 'shortName')),
    clear: orgClear(payload),
    from: String(orgField(payload, 'from') ?? ''),
    confirm_backdated: Boolean(orgField(payload, 'confirmBackdated')),
  }),
  unitMove: (payload) => ({
    unit_id: String(orgField(payload, 'unitId') ?? ''),
    new_parent_unit_id: strOrNull(orgField(payload, 'newParentUnitId')),
    from: String(orgField(payload, 'from') ?? ''),
    confirm_backdated: Boolean(orgField(payload, 'confirmBackdated')),
  }),
  unitEnd: (payload) => ({
    unit_id: String(orgField(payload, 'unitId') ?? ''),
    from: String(orgField(payload, 'from') ?? ''),
    confirm_backdated: Boolean(orgField(payload, 'confirmBackdated')),
  }),
  headSet: (payload) => ({
    unit_id: String(orgField(payload, 'unitId') ?? ''),
    head_position_id: strOrNull(orgField(payload, 'headPositionId')),
    from: String(orgField(payload, 'from') ?? ''),
    confirm_backdated: Boolean(orgField(payload, 'confirmBackdated')),
  }),
  deputyHeadsSet: (payload) => ({
    unit_id: String(orgField(payload, 'unitId') ?? ''),
    position_ids: (orgField(payload, 'positionIds') ?? []).map(String),
    from: String(orgField(payload, 'from') ?? ''),
    confirm_backdated: Boolean(orgField(payload, 'confirmBackdated')),
  }),
  positionCreate: (payload) => ({
    unit_id: String(orgField(payload, 'unitId') ?? ''),
    name: String(orgField(payload, 'name') ?? ''),
    code: strOrNull(orgField(payload, 'code')),
    role_id: strOrNull(orgField(payload, 'roleId')),
    is_manager: orgField(payload, 'isManager') === undefined || orgField(payload, 'isManager') === null ? null : Boolean(orgField(payload, 'isManager')),
    is_staff: Boolean(orgField(payload, 'isStaff')),
    parent_position_id: strOrNull(orgField(payload, 'parentPositionId')),
    valid_from: String(orgField(payload, 'validFrom') ?? ''),
    valid_to: strOrNull(orgField(payload, 'validTo')),
    confirm_backdated: Boolean(orgField(payload, 'confirmBackdated')),
  }),
  positionUpdate: (payload) => ({
    position_id: String(orgField(payload, 'positionId') ?? ''),
    name: strOrNull(orgField(payload, 'name')),
    code: strOrNull(orgField(payload, 'code')),
    role_id: strOrNull(orgField(payload, 'roleId')),
    is_manager: orgField(payload, 'isManager') === undefined || orgField(payload, 'isManager') === null ? null : Boolean(orgField(payload, 'isManager')),
    is_staff: orgField(payload, 'isStaff') === undefined || orgField(payload, 'isStaff') === null ? null : Boolean(orgField(payload, 'isStaff')),
    clear: orgClear(payload),
    from: String(orgField(payload, 'from') ?? ''),
    confirm_backdated: Boolean(orgField(payload, 'confirmBackdated')),
  }),
  positionMove: (payload) => ({
    position_id: String(orgField(payload, 'positionId') ?? ''),
    new_parent_position_id: strOrNull(orgField(payload, 'newParentPositionId')),
    from: String(orgField(payload, 'from') ?? ''),
    confirm_backdated: Boolean(orgField(payload, 'confirmBackdated')),
  }),
  positionEnd: (payload) => ({
    position_id: String(orgField(payload, 'positionId') ?? ''),
    from: String(orgField(payload, 'from') ?? ''),
    confirm_backdated: Boolean(orgField(payload, 'confirmBackdated')),
  }),
  // `lineKind` is the kind of the line: `primary` or `functional`.
  reportingLineSet: (payload) => ({
    position_id: String(orgField(payload, 'positionId') ?? ''),
    parent_position_id: String(orgField(payload, 'parentPositionId') ?? ''),
    kind: String(orgField(payload, 'lineKind') ?? 'primary'),
    priority: Number(orgField(payload, 'priority') ?? 0),
    valid_from: String(orgField(payload, 'validFrom') ?? ''),
    valid_to: strOrNull(orgField(payload, 'validTo')),
    confirm_backdated: Boolean(orgField(payload, 'confirmBackdated')),
  }),
  externalPersonCreate: (payload) => ({
    display_name: String(orgField(payload, 'displayName') ?? ''),
    email: strOrNull(orgField(payload, 'email')),
    note: strOrNull(orgField(payload, 'note')),
  }),
  assign: (payload) => ({
    position_id: String(orgField(payload, 'positionId') ?? ''),
    subject: orgRef(orgField(payload, 'subject')),
    assignment_type: String(orgField(payload, 'assignmentType') ?? 'permanent'),
    share: Number(orgField(payload, 'share') ?? 1),
    is_primary: orgField(payload, 'isPrimary') === undefined || orgField(payload, 'isPrimary') === null ? null : Boolean(orgField(payload, 'isPrimary')),
    valid_from: String(orgField(payload, 'validFrom') ?? ''),
    valid_to: strOrNull(orgField(payload, 'validTo')),
    confirm_backdated: Boolean(orgField(payload, 'confirmBackdated')),
  }),
  assignmentUpdate: (payload) => ({
    assignment_id: String(orgField(payload, 'assignmentId') ?? ''),
    assignment_type: strOrNull(orgField(payload, 'assignmentType')),
    share: numOrNull(orgField(payload, 'share')),
    is_primary: orgField(payload, 'isPrimary') === undefined || orgField(payload, 'isPrimary') === null ? null : Boolean(orgField(payload, 'isPrimary')),
    from: String(orgField(payload, 'from') ?? ''),
    confirm_backdated: Boolean(orgField(payload, 'confirmBackdated')),
  }),
  assignmentEnd: (payload) => ({
    assignment_id: String(orgField(payload, 'assignmentId') ?? ''),
    from: String(orgField(payload, 'from') ?? ''),
    confirm_backdated: Boolean(orgField(payload, 'confirmBackdated')),
  }),
  positionTransfer: (payload) => ({
    position_id: String(orgField(payload, 'positionId') ?? ''),
    unit_id: String(orgField(payload, 'unitId') ?? ''),
    from: String(orgField(payload, 'from') ?? ''),
    confirm_backdated: Boolean(orgField(payload, 'confirmBackdated')),
  }),
  functionalLineEnd: (payload) => ({
    position_id: String(orgField(payload, 'positionId') ?? ''),
    parent_position_id: String(orgField(payload, 'parentPositionId') ?? ''),
    from: String(orgField(payload, 'from') ?? ''),
    confirm_backdated: Boolean(orgField(payload, 'confirmBackdated')),
  }),
  // `target` is what is sorted: `unit`, `position` or `unit_type`.
  orderSet: (payload) => ({
    kind: String(orgField(payload, 'target') ?? ''),
    ids: (orgField(payload, 'ids') ?? []).map(String),
  }),
};

/**
 * The operations of a batch or of a planned reorganization as the wire's
 * `OrgWriteOp` list, from `{ kind, tempId?, ...the fields of that write }`.
 * Throws `unknown_batch_op` for a kind the wire does not know.
 */
export function orgWriteOpsToWire(list) {
  return list.map((op, index) => {
    const kind = String(op?.kind ?? '');
    const fields = ORG_WRITE_FIELDS[kind];
    if (!fields) {
      const error = new Error(`org batch operation ${index} has an unknown kind '${kind}'`);
      error.code = 'unknown_batch_op';
      throw error;
    }
    return {
      temp_id: strOrNull(orgField(op, 'tempId')),
      request: { [`${kind[0].toUpperCase()}${kind.slice(1)}Request`]: fields(op) },
    };
  });
}

/** The most operations one `orgBatchRequest` takes; the server states it as `batchMaxOps`. */
export const ORG_BATCH_MAX_OPS = 3000;

/**
 * The largest file an org-structure import takes. The dashboard socket closes
 * (1009) on a frame over 1 MiB, so the file leaves 100 KiB for the envelope
 * and the decisions. The server states the same number as
 * `importMaxFileBytes` (structure answer) and `maxFileBytes` (report); check
 * a file BEFORE sending it - an oversized frame gets no answer, only a closed
 * connection.
 */
export const ORG_IMPORT_MAX_FILE_BYTES = 900 * 1024;

/** The file of an import request as bytes: a Uint8Array as it is, an ArrayBuffer or a plain array wrapped. */
function orgFileBytes(payload) {
  const raw = payload.bytes;
  const bytes = raw instanceof Uint8Array ? raw : new Uint8Array(raw ?? []);
  if (bytes.length > ORG_IMPORT_MAX_FILE_BYTES) {
    const error = new Error(`org import file is ${bytes.length} bytes; the limit is ${ORG_IMPORT_MAX_FILE_BYTES}`);
    error.code = 'file_too_large';
    throw error;
  }
  return bytes;
}

/**
 * Typed factory dla frameow do wyslania.
 *
 * Zwracaja Uint8Array gotowy do `ws.send(bytes)`.
 */
function processField(value, camel) {
  return value?.[camel];
}

// Flow is the default and is never sent, so a Flow task keeps its original bytes.
function processServiceImplementation(implementation) {
  if (implementation == null || implementation === 'Flow') return {};
  const variants = typeof implementation === 'object' && !Array.isArray(implementation)
    ? Object.keys(implementation) : [];
  if (variants.length !== 1 || !(implementation.AddonTool || implementation.Block || implementation.Agent
      || implementation.Unbound)) {
    throw new TypeError('unsupported service implementation');
  }
  if (implementation.Unbound) {
    const unbound = implementation.Unbound;
    processKnownFields(unbound, ['origin'], 'unbound implementation');
    if (typeof unbound.origin !== 'string') throw new TypeError('unbound implementation requires an origin');
    return { implementation: { Unbound: { origin: unbound.origin } } };
  }
  if (implementation.Agent) {
    const agent = implementation.Agent;
    processKnownFields(agent, ['agentId', 'goalExpression', 'allowedTools', 'maxIterations', 'outputSchema'], 'agent');
    if (typeof agent.agentId !== 'string' || typeof agent.goalExpression !== 'string'
        || !Array.isArray(agent.allowedTools) || agent.allowedTools.some((tool) => typeof tool !== 'string')
        || !Number.isInteger(agent.maxIterations) || agent.maxIterations < 0 || agent.maxIterations > 0xFFFFFFFF) {
      throw new TypeError('agent requires an agent id, a goal, a tool list and an iteration limit');
    }
    const schema = agent.outputSchema;
    if (schema != null && (typeof schema !== 'object' || Array.isArray(schema))) {
      throw new TypeError('agent output schema must be an object');
    }
    // An agent step is saved exactly as stored; the output schema's keys are the schema's own.
    return { implementation: { Agent: {
      agent_id: agent.agentId, goal_expression: agent.goalExpression, allowed_tools: agent.allowedTools,
      max_iterations: agent.maxIterations, ...(schema == null ? {} : { output_schema: schema }) } } };
  }
  if (implementation.Block) {
    const block = implementation.Block;
    processKnownFields(block, ['nodeType', 'config'], 'block');
    if (typeof block.nodeType !== 'string' || !block.config || typeof block.config !== 'object'
        || Array.isArray(block.config)) {
      throw new TypeError('block requires a node type and a configuration object');
    }
    // The configuration is the block's own settings: its keys are sent as authored.
    return { implementation: { Block: { node_type: block.nodeType, config: block.config } } };
  }
  const tool = implementation.AddonTool;
  processKnownFields(tool, ['addonId', 'toolName'], 'addon tool');
  if (typeof tool.addonId !== 'string' || typeof tool.toolName !== 'string') {
    throw new TypeError('addon tool requires an addon id and a tool name');
  }
  return { implementation: { AddonTool: { addon_id: tool.addonId, tool_name: tool.toolName } } };
}

const PROCESS_VERIFICATION_FAILURES = ['Error', 'NeedsHuman'];

// A policy absent from the model is not sent, so a step without one keeps its original bytes.
function processRetryPolicy(retry) {
  processKnownFields(retry, ['maxAttempts', 'delaySeconds', 'backoff'], 'retry policy');
  if (!Number.isInteger(retry.maxAttempts) || !Number.isInteger(retry.delaySeconds)) {
    throw new TypeError('retry policy requires whole attempts and delay');
  }
  let backoff = retry.backoff;
  if (backoff !== 'Fixed') {
    processKnownFields(backoff, ['Exponential'], 'retry backoff');
    const grown = backoff.Exponential;
    processKnownFields(grown, ['factorPercent', 'maxDelaySeconds'], 'exponential backoff');
    if (!Number.isInteger(grown.factorPercent) || !Number.isInteger(grown.maxDelaySeconds)) {
      throw new TypeError('exponential backoff requires a whole factor and delay cap');
    }
    backoff = { Exponential: { factor_percent: grown.factorPercent, max_delay_seconds: grown.maxDelaySeconds } };
  }
  return { max_attempts: retry.maxAttempts, delay_seconds: retry.delaySeconds, backoff };
}

// Human is the default and travels as the bare variant name; the machine modes
// carry their own fields, and a rejection must say what it turns into.
function processVerification(verification) {
  if (verification == null) return 'Human';
  if (verification === 'Human') return verification;
  const variants = typeof verification === 'object' && !Array.isArray(verification)
    ? Object.keys(verification) : [];
  if (variants.length !== 1) throw new TypeError('unsupported verification mode');
  const [tag] = variants;
  const body = verification[tag];
  if (tag === 'Condition') {
    return { Condition: { expression: String(body?.expression ?? '') } };
  }
  if (tag === 'Test') {
    processKnownFields(body, ['flowId', 'onFailure'], 'test verification');
    if (typeof body.flowId !== 'string' || !PROCESS_VERIFICATION_FAILURES.includes(body.onFailure)) {
      throw new TypeError('test verification requires a flow and a failure handling');
    }
    return { Test: { flow_id: body.flowId, on_failure: body.onFailure } };
  }
  if (tag === 'Critic') {
    processKnownFields(body, ['agentId', 'criteria', 'onFailure'], 'critic verification');
    if (typeof body.agentId !== 'string' || typeof body.criteria !== 'string'
        || !PROCESS_VERIFICATION_FAILURES.includes(body.onFailure)) {
      throw new TypeError('critic verification requires an agent, criteria and a failure handling');
    }
    return { Critic: { agent_id: body.agentId, criteria: body.criteria, on_failure: body.onFailure } };
  }
  throw new TypeError('unsupported verification mode');
}

function processKnownFields(value, names, label) {
  if (!value || typeof value !== 'object' || Array.isArray(value) ||
      Object.keys(value).some((key) => !names.includes(key))) {
    throw new TypeError(`unsupported ${label} field`);
  }
}

function processWorkCalendar(calendar) {
  processKnownFields(calendar, ['name', 'weeklyWindows', 'manualDaysOff', 'holidayPolicy'], 'work calendar');
  if (!Array.isArray(calendar.weeklyWindows) || !Array.isArray(calendar.manualDaysOff) ||
      !['None', 'PolandStatutory'].includes(calendar.holidayPolicy)) {
    throw new TypeError('work calendar requires windows, closures and holiday policy');
  }
  return {
    name: String(calendar.name ?? ''),
    weekly_windows: calendar.weeklyWindows.map((window) => {
      processKnownFields(window, ['weekday', 'startMinute', 'endMinute'], 'work window');
      return { weekday: Number(window.weekday), start_minute: Number(window.startMinute), end_minute: Number(window.endMinute) };
    }),
    manual_days_off: calendar.manualDaysOff.map((day) => {
      processKnownFields(day, ['date', 'reason'], 'manual day off');
      return { date: String(day.date), reason: String(day.reason) };
    }),
    holiday_policy: calendar.holidayPolicy,
  };
}

function processCalendarPin(pin) {
  processKnownFields(pin, ['calendar', 'legalRelease', 'timezoneData', 'sha256'], 'calendar pin');
  const release = pin.legalRelease;
  const zone = pin.timezoneData;
  processKnownFields(release, ['releaseId', 'asOfDate', 'validFrom', 'validUntil', 'auditManifestSha256', 'sources', 'rules'], 'legal release');
  processKnownFields(zone, ['ianaName', 'releaseId', 'horizonStartMs', 'horizonEndMs', 'initialOffsetSeconds', 'transitions', 'sourceUrl', 'sourceSha256', 'datasetSha256'], 'timezone data');
  if (!Array.isArray(release.sources) || !Array.isArray(release.rules) || !Array.isArray(zone.transitions)) {
    throw new TypeError('calendar pin requires complete source, rule and transition lists');
  }
  return {
    calendar: processWorkCalendar(pin.calendar),
    legal_release: {
      release_id: release.releaseId, as_of_date: release.asOfDate,
      valid_from: release.validFrom, valid_until: release.validUntil,
      audit_manifest_sha256: release.auditManifestSha256,
      sources: release.sources.map((source) => {
        processKnownFields(source, ['sourceId', 'url', 'sha256', 'retrievedOn'], 'calendar source');
        return { source_id: source.sourceId, url: source.url, sha256: source.sha256, retrieved_on: source.retrievedOn };
      }),
      rules: release.rules.map((rule) => {
        processKnownFields(rule, ['ruleId', 'sourceId', 'effectiveFrom', 'effectiveUntil', 'kind'], 'holiday rule');
        processKnownFields(rule.kind, ['Fixed', 'GregorianEasterOffset', 'Weekday'], 'holiday rule kind');
        if (Object.keys(rule.kind).length !== 1) throw new TypeError('holiday rule requires one kind');
        const [tag, body] = Object.entries(rule.kind)[0];
        if (!['Fixed', 'GregorianEasterOffset', 'Weekday'].includes(tag)) throw new TypeError('unsupported holiday rule');
        processKnownFields(body, tag === 'Fixed' ? ['month', 'day'] : tag === 'Weekday' ? ['weekday'] : ['days'], 'holiday rule kind');
        return { rule_id: rule.ruleId, source_id: rule.sourceId,
          effective_from: rule.effectiveFrom,
          ...(rule.effectiveUntil == null ? {} : { effective_until: rule.effectiveUntil }),
          kind: { [tag]: body } };
      }),
    },
    timezone_data: {
      iana_name: zone.ianaName, release_id: zone.releaseId,
      horizon_start_ms: zone.horizonStartMs, horizon_end_ms: zone.horizonEndMs,
      initial_offset_seconds: zone.initialOffsetSeconds,
      transitions: zone.transitions.map((transition) => {
        processKnownFields(transition, ['atUtcMs', 'offsetSeconds'], 'timezone transition');
        return { at_utc_ms: transition.atUtcMs, offset_seconds: transition.offsetSeconds };
      }),
      source_url: zone.sourceUrl, source_sha256: zone.sourceSha256, dataset_sha256: zone.datasetSha256,
    },
    sha256: pin.sha256,
  };
}

function processTimerSpec(timer) {
  if (!timer || typeof timer !== 'object' || Array.isArray(timer)) throw new TypeError('timer rule is required');
  const entries = Object.entries(timer);
  if (entries.length !== 1) throw new TypeError('timer rule requires one kind');
  const [tag, body] = entries[0];
  if (!body || typeof body !== 'object' || Array.isArray(body)) throw new TypeError('timer rule body is required');
  const allowed = {
    Date: ['at'], Duration: ['seconds'], Cycle: ['seconds', 'totalFirings'], Daily: ['hour', 'minute', 'totalFirings'],
    WorkingDuration: ['seconds'],
  }[tag];
  if (!allowed || Object.keys(body).some((key) => !allowed.includes(key))) throw new TypeError(`unsupported timer rule ${tag}`);
  if (tag === 'Date') return { Date: { at: String(body.at ?? '') } };
  if (tag === 'Duration') return { Duration: { seconds: Number(body.seconds) } };
  if (tag === 'WorkingDuration') return { WorkingDuration: { seconds: Number(body.seconds) } };
  if (tag === 'Cycle') return { Cycle: { seconds: Number(body.seconds), total_firings: body.totalFirings == null ? null : Number(body.totalFirings) } };
  return { Daily: { hour: Number(body.hour), minute: Number(body.minute), total_firings: body.totalFirings == null ? null : Number(body.totalFirings) } };
}

function processMessageTarget(target, expressionTarget = false) {
  if (!target || typeof target !== 'object' || Array.isArray(target)) throw new TypeError('message target is required');
  const entries = Object.entries(target);
  if (entries.length !== 1) throw new TypeError('message target requires one kind');
  const [tag, body] = entries[0];
  if (!body || typeof body !== 'object' || Array.isArray(body)) throw new TypeError('message target body is required');
  if (tag === 'Start') {
    processKnownFields(body, ['definitionId', 'processId', 'startNodeId'], 'message start target');
    return { Start: { definition_id: body.definitionId,
      ...(body.processId == null ? {} : { process_id: body.processId }),
      ...(body.startNodeId == null ? {} : { start_node_id: body.startNodeId }) } };
  }
  if (tag === 'Catch') {
    const names = expressionTarget
      ? ['definitionId', 'instanceIdExpression', 'subscriptionIdExpression']
      : ['definitionId', 'instanceId', 'subscriptionId'];
    processKnownFields(body, names, 'message catch target');
    return expressionTarget
      ? { Catch: { definition_id: body.definitionId, instance_id_expression: body.instanceIdExpression ?? null,
        subscription_id_expression: body.subscriptionIdExpression ?? null } }
      : { Catch: { definition_id: body.definitionId, instance_id: body.instanceId ?? null,
        subscription_id: body.subscriptionId ?? null } };
  }
  throw new TypeError(`unsupported message target ${tag}`);
}

function processInstancePages(pages) {
  if (pages == null) return null;
  processKnownFields(pages, ['userTasks', 'incidents', 'timers', 'subscriptions', 'eventRaces',
    'outgoingMessages', 'selectedUserTaskId', 'selectedIncidentId', 'scopes', 'calls',
    'repetitionGroups', 'repetitionOccurrences', 'selectedRepetitionGroupId',
    'selectedRepetitionOccurrenceId', 'selectedRepetitionValue'], 'process detail pages');
  const mapped = {};
  for (const name of ['userTasks', 'incidents', 'timers', 'subscriptions', 'eventRaces', 'outgoingMessages', 'scopes', 'calls', 'repetitionGroups', 'repetitionOccurrences']) {
    if (pages[name] == null) continue;
    processKnownFields(pages[name], ['offset', 'limit'], 'process page');
    mapped[name.replace(/[A-Z]/g, (letter) => `_${letter.toLowerCase()}`)] = {
      offset: pages[name].offset, limit: pages[name].limit,
    };
  }
  if (pages.selectedUserTaskId != null) mapped.selected_user_task_id = pages.selectedUserTaskId;
  if (pages.selectedIncidentId != null) mapped.selected_incident_id = pages.selectedIncidentId;
  if (pages.selectedRepetitionGroupId != null) mapped.selected_repetition_group_id = pages.selectedRepetitionGroupId;
  if (pages.selectedRepetitionOccurrenceId != null) mapped.selected_repetition_occurrence_id = pages.selectedRepetitionOccurrenceId;
  if (pages.selectedRepetitionValue != null) mapped.selected_repetition_value = pages.selectedRepetitionValue;
  return mapped;
}

function processRepeatSpec(repeat) {
  if (repeat == null) return undefined;
  if (typeof repeat !== 'object' || Array.isArray(repeat) || Object.keys(repeat).length !== 1) {
    throw new TypeError('process repeat requires one variant');
  }
  if (repeat.MultiInstance) {
    const body = repeat.MultiInstance;
    processKnownFields(body, ['mode', 'input', 'outputCollectionVariable'], 'multi-instance repeat');
    const input = body.input;
    if (!input || typeof input !== 'object' || Object.keys(input).length !== 1) {
      throw new TypeError('multi-instance repeat requires one input');
    }
    let encodedInput;
    if (input.Cardinality) {
      processKnownFields(input.Cardinality, ['count'], 'repeat cardinality');
      encodedInput = { Cardinality: { count: input.Cardinality.count } };
    } else if (input.CollectionExpression) {
      processKnownFields(input.CollectionExpression, ['expression'], 'repeat collection');
      encodedInput = { CollectionExpression: { expression: input.CollectionExpression.expression } };
    } else {
      throw new TypeError('unsupported repeat input');
    }
    return { MultiInstance: { mode: body.mode, input: encodedInput,
      output_collection_variable: body.outputCollectionVariable } };
  }
  if (repeat.StructuredLoop) {
    const body = repeat.StructuredLoop;
    processKnownFields(body, ['condition', 'testBefore', 'maxIterations', 'outputCollectionVariable'], 'structured loop');
    return { StructuredLoop: { condition: body.condition, test_before: body.testBefore,
      max_iterations: body.maxIterations, output_collection_variable: body.outputCollectionVariable } };
  }
  throw new TypeError('unsupported process repeat variant');
}

function processDiagram(diagram = {}) {
  processKnownFields(diagram, ['shapes', 'edges', 'modelingShapes', 'modelingEdges'], 'process diagram');
  for (const name of ['shapes', 'edges', 'modelingShapes', 'modelingEdges']) {
    if (diagram[name] != null && !Array.isArray(diagram[name])) throw new TypeError(`process diagram ${name} must be an array`);
  }
  return {
    shapes: (diagram.shapes ?? []).map((shape) => {
      processKnownFields(shape, ['elementId', 'x', 'y', 'width', 'height'], 'process shape');
      return { element_id: String(shape.elementId), x: Number(shape.x), y: Number(shape.y),
        width: Number(shape.width), height: Number(shape.height) };
    }),
    edges: (diagram.edges ?? []).map((edge) => {
      processKnownFields(edge, ['sequenceFlowId', 'waypoints'], 'process edge');
      return { sequence_flow_id: String(edge.sequenceFlowId),
        waypoints: (edge.waypoints ?? []).map((point) => {
          processKnownFields(point, ['x', 'y'], 'process waypoint');
          return { x: Number(point.x), y: Number(point.y) };
        }) };
    }),
    ...(diagram.modelingShapes?.length ? { modeling_shapes: diagram.modelingShapes.map((shape) => {
      processKnownFields(shape, ['diId', 'elementId', 'x', 'y', 'width', 'height'], 'modeling shape');
      return { di_id: shape.diId, element_id: shape.elementId, x: shape.x, y: shape.y,
        width: shape.width, height: shape.height };
    }) } : {}),
    ...(diagram.modelingEdges?.length ? { modeling_edges: diagram.modelingEdges.map((edge) => {
      processKnownFields(edge, ['diId', 'elementId', 'waypoints'], 'modeling edge');
      return { di_id: edge.diId, element_id: edge.elementId,
        waypoints: edge.waypoints.map((point) => {
          processKnownFields(point, ['x', 'y'], 'modeling waypoint');
          return { x: point.x, y: point.y };
        }) };
    }) } : {}),
  };
}

function processBodyModeling(modeling) {
  processKnownFields(modeling, ['laneSets', 'dataObjects', 'dataObjectReferences',
    'textAnnotations', 'associations', 'dataStoreReferences'], 'body modeling');
  for (const name of ['laneSets', 'dataObjects', 'dataObjectReferences',
    'textAnnotations', 'associations', 'dataStoreReferences']) {
    if (modeling[name] != null && !Array.isArray(modeling[name])) throw new TypeError(`body modeling ${name} must be an array`);
  }
  const laneSet = (set) => {
    processKnownFields(set, ['id', 'lanes'], 'lane set');
    return { id: set.id, lanes: set.lanes.map((lane) => {
      processKnownFields(lane, ['id', 'name', 'flowNodeRefs', 'childLaneSets'], 'lane');
      if (!Array.isArray(lane.flowNodeRefs) ||
        (lane.childLaneSets != null && !Array.isArray(lane.childLaneSets))) {
        throw new TypeError('lane requires node references and child lane sets');
      }
      return { id: lane.id, ...(lane.name == null ? {} : { name: lane.name }),
        flow_node_refs: lane.flowNodeRefs,
        ...(lane.childLaneSets?.length ? { child_lane_sets: lane.childLaneSets.map(laneSet) } : {}) };
    }) };
  };
  return {
    ...(modeling.laneSets?.length ? { lane_sets: modeling.laneSets.map(laneSet) } : {}),
    ...(modeling.dataObjects?.length ? { data_objects: modeling.dataObjects.map((object) => {
      processKnownFields(object, ['id', 'name'], 'data object');
      return { id: object.id, ...(object.name == null ? {} : { name: object.name }) };
    }) } : {}),
    ...(modeling.dataObjectReferences?.length ? { data_object_references: modeling.dataObjectReferences.map((reference) => {
      processKnownFields(reference, ['id', 'name', 'dataObjectRef', 'variableBindingKey'], 'data object reference');
      return { id: reference.id, ...(reference.name == null ? {} : { name: reference.name }),
        data_object_ref: reference.dataObjectRef,
        ...(reference.variableBindingKey == null ? {} : { variable_binding_key: reference.variableBindingKey }) };
    }) } : {}),
    ...(modeling.textAnnotations?.length ? { text_annotations: modeling.textAnnotations.map((annotation) => {
      processKnownFields(annotation, ['id', 'text'], 'text annotation');
      return { id: annotation.id, text: annotation.text };
    }) } : {}),
    ...(modeling.associations?.length ? { associations: modeling.associations.map((association) => {
      processKnownFields(association, ['id', 'sourceRef', 'targetRef'], 'association');
      return { id: association.id, source_ref: association.sourceRef, target_ref: association.targetRef };
    }) } : {}),
    ...(modeling.dataStoreReferences?.length ? { data_store_references: modeling.dataStoreReferences.map((reference) => {
      processKnownFields(reference, ['id', 'name', 'dataStoreRef'], 'data store reference');
      return { id: reference.id, ...(reference.name == null ? {} : { name: reference.name }),
        data_store_ref: reference.dataStoreRef };
    }) } : {}),
  };
}

function processActivityIo(io) {
  processKnownFields(io, ['dataInputs', 'dataOutputs', 'inputSetId', 'inputSet', 'outputSetId',
    'outputSet', 'inputAssociations', 'outputAssociations', 'coordinatorOutput'], 'activity IO');
  return {
    data_inputs: io.dataInputs.map((input) => {
      processKnownFields(input, ['id', 'name'], 'data input');
      return { id: input.id, ...(input.name == null ? {} : { name: input.name }) };
    }),
    data_outputs: io.dataOutputs.map((output) => {
      processKnownFields(output, ['id', 'name', 'valueExpression'], 'data output');
      return { id: output.id, ...(output.name == null ? {} : { name: output.name }),
        value_expression: output.valueExpression };
    }),
    input_set_id: io.inputSetId, input_set: io.inputSet,
    output_set_id: io.outputSetId, output_set: io.outputSet,
    input_associations: io.inputAssociations.map((association) => {
      processKnownFields(association, ['DirectRef', 'CelAssignment'], 'input association');
      if (Object.keys(association).length !== 1) throw new TypeError('input association requires one kind');
      const [kind, value] = Object.entries(association)[0];
      if (kind === 'DirectRef') {
        processKnownFields(value, ['id', 'sourceObjectRefId', 'targetInputId'], 'direct input association');
        return { DirectRef: { id: value.id, source_object_ref_id: value.sourceObjectRefId,
          target_input_id: value.targetInputId } };
      }
      if (kind === 'CelAssignment') {
        processKnownFields(value, ['id', 'fromExpression', 'targetInputId'], 'CEL input association');
        return { CelAssignment: { id: value.id, from_expression: value.fromExpression,
          target_input_id: value.targetInputId } };
      }
      throw new TypeError('unsupported input association');
    }),
    output_associations: io.outputAssociations.map((association) => {
      processKnownFields(association, ['id', 'sourceOutputId', 'targetObjectRefId'], 'output association');
      return { id: association.id, source_output_id: association.sourceOutputId,
        target_object_ref_id: association.targetObjectRefId };
    }),
    ...(io.coordinatorOutput == null ? {} : { coordinator_output: processCoordinatorOutput(io.coordinatorOutput) }),
  };
}

function processCoordinatorOutput(output) {
  processKnownFields(output, ['dataOutputs', 'outputSetId', 'outputSet', 'outputAssociations'],
    'coordinator output');
  if (!Array.isArray(output.dataOutputs) || !Array.isArray(output.outputSet) ||
    !Array.isArray(output.outputAssociations)) {
    throw new TypeError('coordinator output requires ordered lists');
  }
  return {
    data_outputs: output.dataOutputs.map((item) => {
      processKnownFields(item, ['id', 'name', 'valueExpression'], 'coordinator data output');
      return { id: item.id, ...(item.name == null ? {} : { name: item.name }),
        value_expression: item.valueExpression };
    }),
    output_set_id: output.outputSetId,
    output_set: output.outputSet,
    output_associations: output.outputAssociations.map((association) => {
      processKnownFields(association, ['id', 'sourceOutputId', 'targetObjectRefId'],
        'coordinator output association');
      return { id: association.id, source_output_id: association.sourceOutputId,
        target_object_ref_id: association.targetObjectRefId };
    }),
  };
}

function processCollaboration(collaboration) {
  processKnownFields(collaboration, ['id', 'name', 'participants', 'messageFlows', 'diagram'], 'collaboration');
  if (!Array.isArray(collaboration.participants) ||
    (collaboration.messageFlows != null && !Array.isArray(collaboration.messageFlows))) {
    throw new TypeError('collaboration requires participant and message flow lists');
  }
  return { id: collaboration.id, ...(collaboration.name == null ? {} : { name: collaboration.name }),
    participants: collaboration.participants.map((participant) => {
      processKnownFields(participant, ['id', 'name', 'processRef'], 'participant');
      const reference = participant.processRef;
      if (reference != null) processKnownFields(reference, ['namespaceUri', 'processId'], 'participant process reference');
      return { id: participant.id, ...(participant.name == null ? {} : { name: participant.name }),
        ...(reference == null ? {} : { process_ref: { namespace_uri: reference.namespaceUri,
          process_id: reference.processId } }) };
    }),
    ...(collaboration.messageFlows?.length ? { message_flows: collaboration.messageFlows.map((flow) => {
      processKnownFields(flow, ['id', 'sourceRef', 'targetRef', 'messageRef'], 'message flow');
      return { id: flow.id, source_ref: flow.sourceRef, target_ref: flow.targetRef,
        ...(flow.messageRef == null ? {} : { message_ref: flow.messageRef }) };
    }) } : {}),
    diagram: processDiagram(collaboration.diagram),
  };
}

// Settings made only of declared fields: `fieldId` travels as `field_id`, a
// variant name (`UnitHead`) as it is and an absent choice not at all. No key in
// them is a value the user typed, and the server refuses a key it does not know.
function processTaskSettings(value) {
  if (Array.isArray(value)) return value.map(processTaskSettings);
  if (!value || typeof value !== 'object') return value;
  return Object.fromEntries(Object.entries(value)
    .filter(([, entry]) => entry != null)
    .map(([key, entry]) => [/^[A-Z]/.test(key) ? key : processFieldKey(key), processTaskSettings(entry)]));
}

function processFieldKey(name) {
  return name.replace(/[A-Z]/g, (letter) => `_${letter.toLowerCase()}`);
}

function processModel(model, bodyType = 'primary') {
  if (!model || typeof model !== 'object') throw new TypeError('process model is required');
  const nodes = (model.nodes ?? []).map((node) => {
    processKnownFields(node, ['id', 'name', 'kind', 'repeat', 'activityIo'], 'process node');
    const kind = node.kind;
    const repeat = processRepeatSpec(node.repeat);
    if (typeof kind === 'string') return { id: String(node.id), name: String(node.name ?? ''), kind,
      ...(repeat === undefined ? {} : { repeat }),
      ...(node.activityIo == null ? {} : { activity_io: processActivityIo(node.activityIo) }) };
    if (!kind || typeof kind !== 'object') throw new TypeError('process node kind is required');
    if (Object.keys(kind).length !== 1) throw new TypeError('process node kind requires one variant');
    const [tag, body] = Object.entries(kind)[0] ?? [];
    if (!tag || !body) throw new TypeError('process node kind is invalid');
    let fields;
    if (tag === 'UserTask') {
      fields = { assignee_user_id: processField(body, 'assigneeUserId') ?? null,
        output_mapping: processField(body, 'outputMapping') ?? {},
        ...(body.work == null ? {} : { work: processTaskSettings(body.work) }) };
    } else if (tag === 'ServiceTask') {
      const verified = processVerification(body.verification);
      fields = { flow_id: String(processField(body, 'flowId') ?? ''),
        input_mapping: processField(body, 'inputMapping') ?? {},
        output_mapping: processField(body, 'outputMapping') ?? {},
        verification: verified ?? 'Human',
        timeout_seconds: Number(processField(body, 'timeoutSeconds') ?? 60),
        ...(body.resultExpression == null ? {} : { result_expression: body.resultExpression }),
        ...processServiceImplementation(body.implementation),
        ...(body.retry == null ? {} : { retry: processRetryPolicy(body.retry) }) };
    } else if (tag === 'ScriptTask') {
      processKnownFields(body, ['script', 'outputMapping'], 'script task');
      if (typeof body.script !== 'string' || !body.outputMapping || typeof body.outputMapping !== 'object'
        || Array.isArray(body.outputMapping)) throw new TypeError('script task requires a body and output mapping');
      fields = { script: body.script, output_mapping: body.outputMapping };
    } else if (tag === 'ManualTask') {
      processKnownFields(body, ['assigneeUserId', 'instructions'], 'manual task');
      if (!Object.hasOwn(body, 'assigneeUserId') || !Object.hasOwn(body, 'instructions')
        || typeof body.instructions !== 'string' || (body.assigneeUserId !== null
        && typeof body.assigneeUserId !== 'string')) {
        throw new TypeError('manual task requires instructions and optional assignee');
      }
      fields = { assignee_user_id: body.assigneeUserId ?? null, instructions: body.instructions };
    } else if (tag === 'ExclusiveGateway' || tag === 'InclusiveGateway') {
      if (tag === 'InclusiveGateway') processKnownFields(body, ['defaultFlowId'], 'inclusive gateway');
      fields = { default_flow_id: processField(body, 'defaultFlowId') ?? null };
    } else if (tag === 'TimerStart' || tag === 'TimerCatch') {
      if (Object.keys(body).some((key) => key !== 'timer')) throw new TypeError(`unsupported ${tag} field`);
      fields = { timer: processTimerSpec(body.timer) };
    } else if (tag === 'BoundaryTimer') {
      if (Object.keys(body).some((key) => !['attachedToId', 'cancelActivity', 'timer'].includes(key))) {
        throw new TypeError('unsupported BoundaryTimer field');
      }
      if (typeof body.attachedToId !== 'string' || typeof body.cancelActivity !== 'boolean') {
        throw new TypeError('boundary timer requires an attachment and cancellation choice');
      }
      const timer = processTimerSpec(body.timer);
      if (!('Date' in timer) && !('Duration' in timer) && !('WorkingDuration' in timer)) {
        throw new TypeError('boundary timer supports Date, Duration or WorkingDuration only');
      }
      fields = { attached_to_id: body.attachedToId, cancel_activity: body.cancelActivity, timer };
    } else if (tag === 'MessageStart') {
      processKnownFields(body, ['messageRef', 'outputMapping'], 'message start');
      fields = { message_ref: body.messageRef, output_mapping: body.outputMapping ?? {} };
    } else if (tag === 'MessageCatch') {
      processKnownFields(body, ['messageRef', 'correlationExpression', 'outputMapping'], 'message catch');
      fields = { message_ref: body.messageRef, correlation_expression: body.correlationExpression,
        output_mapping: body.outputMapping ?? {} };
    } else if (tag === 'MessageThrow') {
      processKnownFields(body, ['messageRef', 'target', 'correlationExpression', 'payloadExpression', 'ttlSeconds'], 'message throw');
      fields = { message_ref: body.messageRef, target: processMessageTarget(body.target, true),
        correlation_expression: body.correlationExpression, payload_expression: body.payloadExpression,
        ttl_seconds: body.ttlSeconds };
    } else if (tag === 'SendTask') {
      processKnownFields(body, ['messageRef', 'target', 'correlationExpression', 'payloadExpression', 'ttlSeconds'], 'send task');
      if (typeof body.messageRef !== 'string' || typeof body.correlationExpression !== 'string'
        || typeof body.payloadExpression !== 'string' || !Number.isInteger(body.ttlSeconds)) {
        throw new TypeError('send task requires a declaration, expressions and TTL');
      }
      fields = { message_ref: body.messageRef, target: processMessageTarget(body.target, true),
        correlation_expression: body.correlationExpression, payload_expression: body.payloadExpression,
        ttl_seconds: body.ttlSeconds };
    } else if (tag === 'ReceiveTask') {
      processKnownFields(body, ['messageRef', 'correlationExpression', 'outputMapping'], 'receive task');
      if (typeof body.messageRef !== 'string' || typeof body.correlationExpression !== 'string'
        || !body.outputMapping || typeof body.outputMapping !== 'object' || Array.isArray(body.outputMapping)) {
        throw new TypeError('receive task requires a declaration, correlation and output mapping');
      }
      fields = { message_ref: body.messageRef, correlation_expression: body.correlationExpression,
        output_mapping: body.outputMapping };
    } else if (tag === 'SignalThrow') {
      processKnownFields(body, ['signalRef', 'payloadExpression', 'ttlSeconds'], 'signal throw');
      if (typeof body.signalRef !== 'string' || typeof body.payloadExpression !== 'string'
        || !Number.isInteger(body.ttlSeconds)) {
        throw new TypeError('signal throw requires a declaration, payload expression and TTL');
      }
      fields = { signal_ref: body.signalRef, payload_expression: body.payloadExpression,
        ttl_seconds: body.ttlSeconds };
    } else if (tag === 'SignalCatch') {
      processKnownFields(body, ['signalRef', 'outputMapping'], 'signal catch');
      if (typeof body.signalRef !== 'string' || !body.outputMapping
        || typeof body.outputMapping !== 'object' || Array.isArray(body.outputMapping)) {
        throw new TypeError('signal catch requires a declaration and output mapping');
      }
      fields = { signal_ref: body.signalRef, output_mapping: body.outputMapping };
    } else if (tag === 'LinkThrow' || tag === 'LinkCatch') {
      processKnownFields(body, ['definition'], 'link event');
      const definition = body.definition;
      processKnownFields(definition, ['id', 'name', 'sourceRefs', 'targetRef'], 'link definition');
      if (typeof definition.id !== 'string' || typeof definition.name !== 'string'
        || (definition.sourceRefs != null && (!Array.isArray(definition.sourceRefs)
          || definition.sourceRefs.some((ref) => typeof ref !== 'string')))
        || (definition.targetRef != null && typeof definition.targetRef !== 'string')) {
        throw new TypeError('link definition requires an ID, name and typed references');
      }
      fields = { definition: { id: definition.id, name: definition.name,
        ...(definition.sourceRefs?.length ? { source_refs: definition.sourceRefs } : {}),
        ...(definition.targetRef == null ? {} : { target_ref: definition.targetRef }),
      } };
    } else if (tag === 'BoundaryMessage') {
      processKnownFields(body, ['attachedToId', 'cancelActivity', 'messageRef', 'correlationExpression', 'outputMapping'], 'boundary message');
      fields = { attached_to_id: body.attachedToId, cancel_activity: body.cancelActivity,
        message_ref: body.messageRef, correlation_expression: body.correlationExpression,
        output_mapping: body.outputMapping ?? {} };
    } else if (tag === 'BoundaryError') {
      processKnownFields(body, ['attachedToId', 'errorRef', 'outputMapping'], 'boundary error');
      fields = { attached_to_id: body.attachedToId, error_ref: body.errorRef ?? null,
        output_mapping: body.outputMapping ?? {} };
    } else if (tag === 'BoundaryEscalation') {
      processKnownFields(body, ['attachedToId', 'escalationRef', 'cancelActivity', 'outputMapping'], 'boundary escalation');
      if (typeof body.attachedToId !== 'string' || typeof body.cancelActivity !== 'boolean') {
        throw new TypeError('boundary escalation requires an attachment and cancellation choice');
      }
      fields = { attached_to_id: body.attachedToId, escalation_ref: body.escalationRef ?? null,
        cancel_activity: body.cancelActivity, output_mapping: body.outputMapping ?? {} };
    } else if (tag === 'SubProcess') {
      processKnownFields(body, ['body', 'inputMapping', 'outputMapping'], 'subprocess');
      fields = { body: processModel(body.body, 'subprocess'), input_mapping: body.inputMapping ?? {},
        output_mapping: body.outputMapping ?? {} };
    } else if (tag === 'CallActivity') {
      processKnownFields(body, ['calledDefinitionId', 'calledVersion', 'calledElement', 'localBody',
        'inputMapping', 'outputMapping'], 'call activity');
      const local = body.localBody != null;
      const reference = local ? body.localBody : body.calledElement;
      processKnownFields(reference, ['namespaceUri', 'processId'], 'called element');
      if (typeof reference.namespaceUri !== 'string' || typeof reference.processId !== 'string'
        || (local ? (body.calledDefinitionId != null || body.calledVersion != null || body.calledElement != null)
          : (typeof body.calledDefinitionId !== 'string' || !Number.isInteger(body.calledVersion)
            || body.calledVersion < 1 || body.calledVersion > 4294967295))) {
        throw new TypeError('call activity requires one exact local or published target');
      }
      fields = { ...(local ? { local_body: { namespace_uri: reference.namespaceUri,
        process_id: reference.processId } } : { called_definition_id: body.calledDefinitionId,
        called_version: body.calledVersion, called_element: { namespace_uri: reference.namespaceUri,
          process_id: reference.processId } }),
      input_mapping: body.inputMapping ?? {}, output_mapping: body.outputMapping ?? {} };
    } else if (tag === 'ErrorEnd') {
      processKnownFields(body, ['errorRef'], 'error end');
      if (typeof body.errorRef !== 'string') throw new TypeError('error end requires a declaration');
      fields = { error_ref: body.errorRef };
    } else {
      throw new TypeError(`unsupported process node kind ${tag}`);
    }
    return { id: String(node.id), name: String(node.name ?? ''), kind: { [tag]: fields },
      ...(repeat === undefined ? {} : { repeat }),
      ...(node.activityIo == null ? {} : { activity_io: processActivityIo(node.activityIo) }) };
  });
  const graph = {
    nodes,
    sequence_flows: (processField(model, 'sequenceFlows') ?? []).map((flow) => {
      processKnownFields(flow, ['id', 'sourceId', 'targetId', 'condition', 'callStartNodeId'], 'sequence flow');
      return { id: String(flow.id), source_id: String(processField(flow, 'sourceId') ?? ''),
        target_id: String(processField(flow, 'targetId') ?? ''), condition: flow.condition ?? null,
        ...(flow.callStartNodeId == null ? {} : { call_start_node_id: flow.callStartNodeId }) };
    }),
    variables: model.variables ?? {},
    diagram: processDiagram(model.diagram ?? {}),
  };
  if (bodyType === 'subprocess') {
    processKnownFields(model, ['nodes', 'sequenceFlows', 'variables', 'diagram', 'modeling'], 'subprocess body');
    return { ...graph, ...(model.modeling == null ? {} : { modeling: processBodyModeling(model.modeling) }) };
  }
  if (bodyType === 'additional') {
    processKnownFields(model, ['processId', 'processName', 'nodes', 'sequenceFlows', 'variables', 'diagram',
      'timerTimezone', 'workCalendar', 'calendarPin', 'modeling'], 'additional process');
    return { process_id: model.processId,
      ...(model.processName == null ? {} : { process_name: model.processName }), ...graph,
      ...(model.timerTimezone == null ? {} : { timer_timezone: model.timerTimezone }),
      ...(model.workCalendar == null ? {} : { work_calendar: processWorkCalendar(model.workCalendar) }),
      ...(model.calendarPin == null ? {} : { calendar_pin: processCalendarPin(model.calendarPin) }),
      ...(model.modeling == null ? {} : { modeling: processBodyModeling(model.modeling) }) };
  }
  processKnownFields(model, ['schemaVersion', 'processId', 'nodes', 'sequenceFlows', 'variables', 'diagram',
    'timerTimezone', 'workCalendar', 'calendarPin', 'messages', 'errors', 'targetNamespace', 'escalations',
    'signals', 'processName', 'additionalProcesses', 'modeling', 'collaboration', 'dataStores', 'fields', 'application',
    'fieldRule'], 'process model');
  if ((model.additionalProcesses != null && !Array.isArray(model.additionalProcesses)) ||
    (model.dataStores != null && !Array.isArray(model.dataStores))) {
    throw new TypeError('process bodies and data stores must be arrays');
  }
  return {
    schema_version: Number(processField(model, 'schemaVersion') ?? 1),
    process_id: String(processField(model, 'processId') ?? ''),
    ...graph,
    timer_timezone: processField(model, 'timerTimezone') ?? null,
    ...(model.workCalendar == null ? {} : { work_calendar: processWorkCalendar(model.workCalendar) }),
    ...(model.calendarPin == null ? {} : { calendar_pin: processCalendarPin(model.calendarPin) }),
    // Set by publishing; a model read back from a version carries it unchanged.
    ...(model.fieldRule == null || model.fieldRule === 'Lenient' ? {} : { field_rule: String(model.fieldRule) }),
    ...(model.messages?.length ? { messages: model.messages.map((message) => {
      processKnownFields(message, ['messageId', 'name'], 'message declaration');
      return { message_id: message.messageId, name: message.name };
    }) } : {}),
    ...(model.errors?.length ? { errors: model.errors.map((error) => {
      processKnownFields(error, ['errorId', 'name', 'errorCode'], 'error declaration');
      return { error_id: error.errorId, name: error.name, error_code: error.errorCode };
    }) } : {}),
    ...(model.targetNamespace == null ? {} : { target_namespace: model.targetNamespace }),
    ...(model.escalations?.length ? { escalations: model.escalations.map((escalation) => {
      processKnownFields(escalation, ['escalationId', 'name', 'escalationCode'], 'escalation declaration');
      return { escalation_id: escalation.escalationId, name: escalation.name,
        escalation_code: escalation.escalationCode };
    }) } : {}),
    ...(model.signals?.length ? { signals: model.signals.map((signal) => {
      processKnownFields(signal, ['signalId', 'namespaceUri', 'name'], 'signal declaration');
      if (typeof signal.signalId !== 'string' || typeof signal.namespaceUri !== 'string'
        || typeof signal.name !== 'string') throw new TypeError('invalid signal declaration');
      return { signal_id: signal.signalId, namespace_uri: signal.namespaceUri, name: signal.name };
    }) } : {}),
    ...(model.processName == null ? {} : { process_name: model.processName }),
    ...(model.additionalProcesses?.length ? { additional_processes: model.additionalProcesses.map((body) =>
      processModel(body, 'additional')) } : {}),
    ...(model.modeling == null ? {} : { modeling: processBodyModeling(model.modeling) }),
    ...(model.collaboration == null ? {} : { collaboration: processCollaboration(model.collaboration) }),
    ...(model.dataStores?.length ? { data_stores: model.dataStores.map((store) => {
      processKnownFields(store, ['id', 'name', 'capacity', 'isUnlimited'], 'data store');
      if (store.capacity != null && (!Number.isSafeInteger(store.capacity) || store.capacity < 0)) {
        throw new TypeError('data store capacity must be a nonnegative safe integer');
      }
      return { id: store.id, ...(store.name == null ? {} : { name: store.name }),
        ...(store.capacity == null ? {} : { capacity: store.capacity }),
        ...(store.isUnlimited == null ? {} : { is_unlimited: store.isUnlimited }) };
    }) } : {}),
    ...(model.fields?.length ? { fields: processTaskSettings(model.fields) } : {}),
    ...(model.application == null ? {} : { application: processTaskSettings(model.application) }),
  };
}

const ACTIVITY_OUTCOMES = ['Completed', 'Error', 'NeedsHuman', 'Cancelled'];
const SIMULATION_VERDICTS = ['Approved', 'Rejected', 'Unavailable'];
const SIMULATION_SERVICE_MODES = ['Result', 'Fixture', 'RealExecution'];

function processSimulationVerdict(verdict) {
  if (!SIMULATION_VERDICTS.includes(verdict)) throw new TypeError('unsupported simulation verdict');
  return verdict;
}

// The result of a Service step as an operator or a fixture states it; the
// outputs keep their own keys.
function processActivityResult(result) {
  processKnownFields(result, ['outcome', 'code', 'summary', 'outputs', 'evidence'], 'activity result');
  if (!ACTIVITY_OUTCOMES.includes(result.outcome)) throw new TypeError('unsupported activity outcome');
  if (result.code != null && typeof result.code !== 'string') throw new TypeError('activity result code must be text');
  if (typeof result.summary !== 'string') throw new TypeError('activity result summary must be text');
  if (result.outputs == null || typeof result.outputs !== 'object') throw new TypeError('activity result outputs must be a value');
  if (!Array.isArray(result.evidence) || result.evidence.some((entry) => typeof entry !== 'string')) {
    throw new TypeError('activity result evidence must be a list of text');
  }
  return { outcome: result.outcome, code: result.code ?? null, summary: result.summary,
    outputs: result.outputs, evidence: result.evidence };
}

function processServiceFixture(fixture) {
  processKnownFields(fixture, ['nodeId', 'mode', 'result', 'verdict', 'confirmSideEffects'], 'service fixture');
  if (typeof fixture.nodeId !== 'string' || !SIMULATION_SERVICE_MODES.includes(fixture.mode)) {
    throw new TypeError('invalid service fixture');
  }
  return {
    node_id: fixture.nodeId,
    mode: fixture.mode,
    ...(fixture.result == null ? {} : { result: processActivityResult(fixture.result) }),
    ...(fixture.verdict == null ? {} : { verdict: processSimulationVerdict(fixture.verdict) }),
    confirm_side_effects: fixture.confirmSideEffects === true,
  };
}

function processRequestBody(variant, payload) {
  const fields = {};
  const fieldNames = {
    OptionsRequest: [],
    DefinitionListRequest: ['offset', 'limit'], DefinitionGetRequest: ['definitionId'],
    DefinitionSaveRequest: ['commandId', 'definitionId', 'expectedRevision', 'name', 'description', 'model'],
    DefinitionPublishRequest: ['commandId', 'definitionId', 'expectedRevision', 'repinCalendar', 'note'],
    DefinitionArchiveRequest: ['commandId', 'definitionId', 'expectedRevision', 'archived'],
    VersionListRequest: ['definitionId', 'offset', 'limit'], VersionGetRequest: ['definitionId', 'version'],
    XmlImportRequest: ['xml'], XmlExportRequest: ['definitionId', 'version'],
    InstanceStartRequest: ['commandId', 'definitionId', 'version', 'variables', 'processId', 'startNodeId'],
    InstanceListRequest: ['definitionId', 'offset', 'limit', 'version', 'status', 'hasIncident', 'scope'],
    InstanceGetRequest: ['instanceId', 'pages'],
    InstanceTokensGetRequest: ['instanceId', 'scopeId', 'ifRevision'],
    InstanceModelGetRequest: ['instanceId'],
    UserTaskGetRequest: ['instanceId', 'userTaskId'],
    UserTaskCompleteRequest: ['commandId', 'instanceId', 'userTaskId', 'expectedRevision', 'outputs', 'approved'],
    ManualTaskAcknowledgeRequest: ['commandId', 'instanceId', 'userTaskId', 'expectedRevision'],
    InstanceCancelRequest: ['commandId', 'instanceId', 'expectedRevision'],
    JobRetryRequest: ['commandId', 'instanceId', 'jobId', 'expectedRevision'],
    HistoryRequest: ['instanceId', 'afterSeq', 'limit'],
    MessageSendRequest: ['commandId', 'messageId', 'target', 'messageName', 'correlationKey', 'payload', 'ttlSeconds'],
    MessageGetRequest: ['senderUserId', 'messageId'],
    MessageListRequest: ['definitionId', 'instanceId', 'offset', 'limit'],
    MessageResolveRequest: ['commandId', 'messageId', 'expectedRevision', 'instanceId', 'subscriptionId'],
    MessageCancelRequest: ['commandId', 'messageId', 'expectedRevision'],
    ScopeGetRequest: ['instanceId', 'scopeId'],
    SimulationStartRequest: ['definitionId', 'version', 'selectedProcessId', 'startNodeId', 'variables',
      'startMs', 'horizonMs', 'tickDurationMs', 'serviceFixtures'],
    SimulationViewRequest: ['simulationId'],
    SimulationAdvanceRequest: ['simulationId'],
    SimulationUserTaskCompleteRequest: ['simulationId', 'userTaskId', 'outputs', 'approved'],
    SimulationServiceResolveRequest: ['simulationId', 'nodeId', 'result', 'verdict', 'jobId'],
    SimulationMessageSendRequest: ['simulationId', 'messageName', 'correlationKey', 'payload', 'ttlSeconds', 'subscriptionId'],
    SimulationManualTaskAcknowledgeRequest: ['simulationId', 'userTaskId'],
    SimulationReleaseRequest: ['simulationId'],
    PeopleOptionsRequest: [],
    TaskPeoplePreviewRequest: ['work', 'fields', 'variables', 'starterUserId', 'awayUserIds', 'calendar', 'timezone'],
    TaskListRequest: ['scope', 'offset', 'limit'],
    TaskTakeRequest: ['commandId', 'instanceId', 'userTaskId'],
    TaskReleaseRequest: ['commandId', 'instanceId', 'userTaskId'],
    TaskAssignRequest: ['commandId', 'instanceId', 'userTaskId', 'userId'],
  }[variant];
  if (!fieldNames) throw new TypeError(`unknown process request ${variant}`);
  for (const name of fieldNames) {
    const key = processFieldKey(name);
    const value = processField(payload, name);
    if (variant === 'TaskPeoplePreviewRequest' && value == null) {
      if (!['starterUserId', 'awayUserIds', 'calendar', 'timezone'].includes(name)) {
        throw new TypeError(`process request ${variant} requires ${name}`);
      }
      continue;
    }
    if (value === undefined && !['definitionId', 'version', 'approved', 'repinCalendar'].includes(name)
      && !(variant === 'InstanceStartRequest' && ['processId', 'startNodeId'].includes(name))
      && !(variant === 'InstanceGetRequest' && name === 'pages')
      && !(variant === 'InstanceListRequest' && ['version', 'status', 'hasIncident', 'scope'].includes(name))
      && !(variant === 'InstanceTokensGetRequest' && ['scopeId', 'ifRevision'].includes(name))
      && !(variant === 'SimulationStartRequest' && name === 'serviceFixtures')
      && !(variant === 'SimulationServiceResolveRequest' && ['verdict', 'jobId'].includes(name))
      && !(variant === 'SimulationMessageSendRequest' && ['payload', 'ttlSeconds', 'subscriptionId'].includes(name))
      && !(variant === 'MessageListRequest' && name === 'instanceId')) {
      throw new TypeError(`process request ${variant} requires ${name}`);
    }
    if (variant === 'InstanceStartRequest' && ['processId', 'startNodeId'].includes(name)
      && value == null) continue;
    // An absent filter is left off the wire: the server reads it as "no filter".
    if (variant === 'InstanceListRequest' && ['version', 'status', 'hasIncident', 'scope'].includes(name)
      && value == null) continue;
    if (variant === 'InstanceTokensGetRequest' && ['scopeId', 'ifRevision'].includes(name)
      && value == null) continue;
    // A prepared answer travels only when there is one; an absent list is the empty one.
    if (name === 'serviceFixtures') {
      fields[key] = (value ?? []).map(processServiceFixture);
      continue;
    }
    if (variant === 'SimulationServiceResolveRequest' && name === 'result') {
      fields[key] = processActivityResult(value);
      continue;
    }
    if (name === 'verdict' && value != null) processSimulationVerdict(value);
    if (variant === 'TaskPeoplePreviewRequest' && ['work', 'fields'].includes(name)) {
      fields[key] = processTaskSettings(value);
      continue;
    }
    if (name === 'calendar') {
      fields[key] = processWorkCalendar(value);
      continue;
    }
    fields[key] = name === 'model' ? processModel(value)
      : (name === 'pages' ? processInstancePages(value)
        : (name === 'target' ? processMessageTarget(value)
          : (value ?? null)));
  }
  return requests.encodeProcessRequest(variant, JSON.stringify(fields));
}

function processFrame(correlationId, sequence, variant, payload) {
  assertReady();
  const body = processRequestBody(variant, payload);
  return _wasm.encodeEnvelopeDirect(
    BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body,
  );
}

// Requests about the records of application forms (`ProcessPayload`), with the fields each one carries.
const RECORD_REQUESTS = {
  FormListRequest: ['locale'],
  FormBindingSetRequest: ['locale', 'addonId', 'formId', 'definitionId'],
  RecordListRequest: ['addonId', 'formId', 'filter', 'search', 'stage', 'offset', 'limit'],
  RecordGetRequest: ['locale', 'target', 'ifRevision'],
  RecordCreateRequest: ['commandId', 'locale', 'addonId', 'formId', 'values'],
  RecordStartRequest: ['commandId', 'locale', 'record'],
  RecordEditRequest: ['locale', 'record', 'values'],
  RecordCommentAddRequest: ['locale', 'target', 'text'],
  RecordCommentRemoveRequest: ['locale', 'target', 'commentId'],
  RecordActionRequest: ['commandId', 'locale', 'record', 'actionId', 'note'],
  RecordRemindRequest: ['locale', 'record', 'userTaskId'],
  RecordTaskCompleteRequest: ['commandId', 'locale', 'instanceId', 'userTaskId', 'outputs'],
  RecordFileAddRequest: ['uploadId', 'name'],
  RecordFileReadRequest: ['target', 'fileId', 'offset'],
  RecordLookupRequest: ['addonId', 'formId', 'fieldId', 'query'],
};
const RECORD_OPTIONAL = ['definitionId', 'stage', 'ifRevision'];

const recordRef = ({ addonId, formId, recordId }) => ({ addon_id: addonId, form_id: formId, record_id: recordId });
/** `{ record }` names the record itself, `{ instanceId, userTaskId }` the task somebody has in its case. */
const recordTarget = ({ record, instanceId, userTaskId }) => (record ? { Record: recordRef(record) } : { Task: { instance_id: instanceId, user_task_id: userTaskId } });

function recordFrame(correlationId, sequence, variant, payload) {
  assertReady();
  const fields = {};
  for (const name of RECORD_REQUESTS[variant]) {
    const value = payload[name];
    if (value === undefined || value === null) {
      if (!RECORD_OPTIONAL.includes(name)) throw new TypeError(`process request ${variant} requires ${name}`);
      continue;
    }
    fields[processFieldKey(name)] = name === 'target' ? recordTarget(value) : name === 'record' ? recordRef(value) : value;
  }
  return bodyFrame(correlationId, sequence, requests.encodeProcessRequest(variant, JSON.stringify(fields)));
}

/** The organization a read names (platform administrator only); `null` = the caller's own. */
const slaOrg = (payload) => {
  const org = payload.orgId ?? payload.org_id;
  return org == null || org === '' ? null : String(org);
};

function bodyFrame(correlationId, sequence, body) {
  return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
}

function slaFrame(correlationId, sequence, body) {
  return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
}

// Service reports of a project (`ProjectServicePayload`): the fields each request carries, with the
// value that stands for a field left out. `undefined` marks a field the caller has to give.
const SERVICE_REQUESTS = {
  ReportsListRequest: { projectId: undefined, closed: false, search: '', limit: 50, offset: 0 },
  ReportGetRequest: { projectId: undefined, reportId: undefined },
  ReportCreateRequest: {
    projectId: undefined, description: undefined, source: 'program', reporter: '', reporterEmail: '', arrivedMs: null, category: null, attachmentsJson: '',
  },
  ReportStepRequest: {
    projectId: undefined, reportId: undefined, step: undefined, text: '', element: '', category: null, attachmentsJson: '',
  },
  StartPreviewRequest: { projectId: undefined, arrivedMs: null },
  SettingsGetRequest: { projectId: undefined },
  SettingsSaveRequest: { projectId: undefined, settings: undefined },
  WatchTakeRequest: { projectId: undefined },
  ReportsExportRequest: { projectId: undefined, offset: 0 },
};

const serviceTerms = ({ unit, reaction, repair, workaround, workaroundLasts }) => (
  { unit, reaction, repair, workaround, workaround_lasts: workaroundLasts });
const serviceSettings = ({ critical, serious, low, calendar }) => (
  { critical: serviceTerms(critical), serious: serviceTerms(serious), low: serviceTerms(low), calendar: processWorkCalendar(calendar) });

function serviceFrame(correlationId, sequence, variant, payload) {
  assertReady();
  const fields = {};
  for (const [name, absent] of Object.entries(SERVICE_REQUESTS[variant])) {
    const value = payload[name] ?? absent;
    if (value === undefined) throw new TypeError(`service request ${variant} requires ${name}`);
    fields[processFieldKey(name)] = name === 'settings' ? serviceSettings(value) : value;
  }
  return bodyFrame(correlationId, sequence, requests.encodeProjectServiceRequest(variant, fields));
}

export const encode = {
  processOptionsRequest(correlationId, payload = {}, sequence = 1) {
    return processFrame(correlationId, sequence, 'OptionsRequest', payload);
  },
  processDefinitionListRequest(correlationId, payload, sequence = 1) {
    return processFrame(correlationId, sequence, 'DefinitionListRequest', payload);
  },
  processDefinitionGetRequest(correlationId, payload, sequence = 1) {
    return processFrame(correlationId, sequence, 'DefinitionGetRequest', payload);
  },
  processDefinitionSaveRequest(correlationId, payload, sequence = 1) {
    return processFrame(correlationId, sequence, 'DefinitionSaveRequest', payload);
  },
  processDefinitionPublishRequest(correlationId, payload, sequence = 1) {
    return processFrame(correlationId, sequence, 'DefinitionPublishRequest', payload);
  },
  processDefinitionArchiveRequest(correlationId, payload, sequence = 1) {
    return processFrame(correlationId, sequence, 'DefinitionArchiveRequest', payload);
  },
  processVersionListRequest(correlationId, payload, sequence = 1) {
    return processFrame(correlationId, sequence, 'VersionListRequest', payload);
  },
  processVersionGetRequest(correlationId, payload, sequence = 1) {
    return processFrame(correlationId, sequence, 'VersionGetRequest', payload);
  },
  processXmlImportRequest(correlationId, payload, sequence = 1) {
    return processFrame(correlationId, sequence, 'XmlImportRequest', payload);
  },
  processXmlExportRequest(correlationId, payload, sequence = 1) {
    return processFrame(correlationId, sequence, 'XmlExportRequest', payload);
  },
  processInstanceStartRequest(correlationId, payload, sequence = 1) {
    return processFrame(correlationId, sequence, 'InstanceStartRequest', payload);
  },
  processInstanceListRequest(correlationId, payload, sequence = 1) {
    return processFrame(correlationId, sequence, 'InstanceListRequest', payload);
  },
  processInstanceGetRequest(correlationId, payload, sequence = 1) {
    return processFrame(correlationId, sequence, 'InstanceGetRequest', payload);
  },
  /**
   * ProcessPayload::InstanceTokensGetRequest - token state of one scope for the monitor overlay.
   * payload: { instanceId, scopeId?, ifRevision? }. `ifRevision` equal to the instance revision
   * answers `notModified: true` with empty collections.
   */
  processInstanceTokensGetRequest(correlationId, payload, sequence = 1) {
    return processFrame(correlationId, sequence, 'InstanceTokensGetRequest', payload);
  },
  /**
   * ProcessPayload::InstanceModelGetRequest - the model an instance is pinned to, for its diagram.
   * payload: { instanceId }. Answers { version, model, structureOnly }: the definition owner gets
   * the model as published, every other reader a structural projection (ids, names, kinds, flows,
   * geometry; no expressions, scripts, mappings or settings).
   */
  processInstanceModelGetRequest(correlationId, payload, sequence = 1) {
    return processFrame(correlationId, sequence, 'InstanceModelGetRequest', payload);
  },
  /** ProcessPayload::PeopleOptionsRequest - units, roles, unit types and people a task rule may name. */
  processPeopleOptionsRequest(correlationId, payload = {}, sequence = 1) {
    return processFrame(correlationId, sequence, 'PeopleOptionsRequest', payload);
  },
  /**
   * ProcessPayload::TaskPeoplePreviewRequest - who would get the task now, and why.
   * payload: { work, fields, variables, starterUserId?, awayUserIds?, calendar?, timezone? }.
   */
  processTaskPeoplePreviewRequest(correlationId, payload, sequence = 1) {
    return processFrame(correlationId, sequence, 'TaskPeoplePreviewRequest', payload);
  },
  /** ProcessPayload::TaskListRequest - payload: { scope: 'Mine' | 'Unassigned', offset, limit }. */
  processTaskListRequest(correlationId, payload, sequence = 1) {
    return processFrame(correlationId, sequence, 'TaskListRequest', payload);
  },
  /** ProcessPayload::TaskTakeRequest - payload: { commandId, instanceId, userTaskId }. */
  processTaskTakeRequest(correlationId, payload, sequence = 1) {
    return processFrame(correlationId, sequence, 'TaskTakeRequest', payload);
  },
  /** ProcessPayload::TaskReleaseRequest - payload: { commandId, instanceId, userTaskId }. */
  processTaskReleaseRequest(correlationId, payload, sequence = 1) {
    return processFrame(correlationId, sequence, 'TaskReleaseRequest', payload);
  },
  /** ProcessPayload::TaskAssignRequest - payload: { commandId, instanceId, userTaskId, userId }. */
  processTaskAssignRequest(correlationId, payload, sequence = 1) {
    return processFrame(correlationId, sequence, 'TaskAssignRequest', payload);
  },
  ...Object.fromEntries(Object.keys(RECORD_REQUESTS).map((variant) => [`process${variant}`,
    (correlationId, payload, sequence = 1) => recordFrame(correlationId, sequence, variant, payload)])),
  ...Object.fromEntries(Object.keys(SERVICE_REQUESTS).map((variant) => [`projectStudioService${variant}`,
    (correlationId, payload, sequence = 1) => serviceFrame(correlationId, sequence, variant, payload)])),
  processUserTaskGetRequest(correlationId, payload, sequence = 1) {
    return processFrame(correlationId, sequence, 'UserTaskGetRequest', payload);
  },
  processUserTaskCompleteRequest(correlationId, payload, sequence = 1) {
    return processFrame(correlationId, sequence, 'UserTaskCompleteRequest', payload);
  },
  processManualTaskAcknowledgeRequest(correlationId, payload, sequence = 1) {
    return processFrame(correlationId, sequence, 'ManualTaskAcknowledgeRequest', payload);
  },
  processInstanceCancelRequest(correlationId, payload, sequence = 1) {
    return processFrame(correlationId, sequence, 'InstanceCancelRequest', payload);
  },
  processJobRetryRequest(correlationId, payload, sequence = 1) {
    return processFrame(correlationId, sequence, 'JobRetryRequest', payload);
  },
  processHistoryRequest(correlationId, payload, sequence = 1) {
    return processFrame(correlationId, sequence, 'HistoryRequest', payload);
  },
  processMessageSendRequest(correlationId, payload, sequence = 1) {
    return processFrame(correlationId, sequence, 'MessageSendRequest', payload);
  },
  processMessageGetRequest(correlationId, payload, sequence = 1) {
    return processFrame(correlationId, sequence, 'MessageGetRequest', payload);
  },
  processMessageListRequest(correlationId, payload, sequence = 1) {
    return processFrame(correlationId, sequence, 'MessageListRequest', payload);
  },
  processMessageResolveRequest(correlationId, payload, sequence = 1) {
    return processFrame(correlationId, sequence, 'MessageResolveRequest', payload);
  },
  processMessageCancelRequest(correlationId, payload, sequence = 1) {
    return processFrame(correlationId, sequence, 'MessageCancelRequest', payload);
  },
  processScopeGetRequest(correlationId, payload, sequence = 1) {
    return processFrame(correlationId, sequence, 'ScopeGetRequest', payload);
  },
  processSimulationStartRequest(correlationId, payload, sequence = 1) {
    return processFrame(correlationId, sequence, 'SimulationStartRequest', payload);
  },
  processSimulationViewRequest(correlationId, payload, sequence = 1) {
    return processFrame(correlationId, sequence, 'SimulationViewRequest', payload);
  },
  processSimulationAdvanceRequest(correlationId, payload, sequence = 1) {
    return processFrame(correlationId, sequence, 'SimulationAdvanceRequest', payload);
  },
  processSimulationUserTaskCompleteRequest(correlationId, payload, sequence = 1) {
    return processFrame(correlationId, sequence, 'SimulationUserTaskCompleteRequest', payload);
  },
  processSimulationServiceResolveRequest(correlationId, payload, sequence = 1) {
    return processFrame(correlationId, sequence, 'SimulationServiceResolveRequest', payload);
  },
  processSimulationMessageSendRequest(correlationId, payload, sequence = 1) {
    return processFrame(correlationId, sequence, 'SimulationMessageSendRequest', payload);
  },
  processSimulationManualTaskAcknowledgeRequest(correlationId, payload, sequence = 1) {
    return processFrame(correlationId, sequence, 'SimulationManualTaskAcknowledgeRequest', payload);
  },
  processSimulationReleaseRequest(correlationId, payload, sequence = 1) {
    return processFrame(correlationId, sequence, 'SimulationReleaseRequest', payload);
  },
  /** MessageBody::ModelListRequest - publiczny katalog modeli (Anonymous). */
  modelListRequest(correlationId, sequence = 1) {
    assertReady();
    const body = requests.encodeModelListRequest();
    return _wasm.encodeEnvelopeDirect(
      BigInt(correlationId),
      BigInt(sequence),
      _messageKind.META_HEARTBEAT,
      body,
    );
  },

  /** MessageBody::MetaSchemaVersionCheck - pierwszy frame po WSS upgrade. */
  metaSchemaVersionCheck(correlationId, clientVersion, sequence = 1) {
    assertReady();
    const body = requests.encodeMetaSchemaVersionCheck(clientVersion);
    return _wasm.encodeEnvelopeDirect(
      BigInt(correlationId),
      BigInt(sequence),
      _messageKind.META_SCHEMA_VERSION_CHECK,
      body,
    );
  },

  /** MessageBody::MetaHeartbeat - keepalive (liczy RTT na RTT). */
  metaHeartbeat(correlationId, sentAtEpoch, sequence = 1) {
    assertReady();
    const body = requests.encodeMetaHeartbeat(BigInt(sentAtEpoch));
    return _wasm.encodeEnvelopeDirect(
      BigInt(correlationId),
      BigInt(sequence),
      _messageKind.META_HEARTBEAT,
      body,
    );
  },

  /** MessageBody::MetaCancelStream - anulacja aktywnego streama po correlation_id. */
  metaCancelStream(correlationId, sequence = 1) {
    assertReady();
    const body = requests.encodeMetaCancelStream();
    return _wasm.encodeEnvelopeDirect(
      BigInt(correlationId),
      BigInt(sequence),
      _messageKind.META_CANCEL_STREAM,
      body,
    );
  },

  /** MessageBody::ApiKeyListRequest (unit). */
  apiKeyListRequest(correlationId, sequence = 1) {
    assertReady();
    const body = requests.encodeApiKeyListRequest();
    return _wasm.encodeEnvelopeDirect(
      BigInt(correlationId),
      BigInt(sequence),
      _messageKind.META_HEARTBEAT,
      body,
    );
  },

  /** MessageBody::ApiKeyCreateRequest { name, keyType, subjectId?, scopeResources: {resourceType,resourceId,action?}[] } */
  apiKeyCreateRequest(correlationId, { name, keyType = 'user', subjectId = null, scopeResources = [] }, sequence = 1) {
    assertReady();
    const types = scopeResources.map((r) => r.resourceType);
    const ids = scopeResources.map((r) => r.resourceId);
    const actions = scopeResources.map((r) => r.action ?? '');
    const body = requests.encodeApiKeyCreateRequest(name, keyType, subjectId ?? undefined, types, ids, actions);
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::ServiceAccountListRequest (unit). */
  serviceAccountListRequest(correlationId, sequence = 1) {
    assertReady();
    const body = requests.encodeServiceAccountListRequest();
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::ServiceAccountUsageRequest { keyUid } (Admin): active flows that read under the key. */
  serviceAccountUsageRequest(correlationId, { keyUid }, sequence = 1) {
    assertReady();
    const body = requests.encodeServiceAccountUsageRequest(keyUid);
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::ApiKeyScopeListRequest { keyUid } */
  apiKeyScopeListRequest(correlationId, { keyUid }, sequence = 1) {
    assertReady();
    const body = requests.encodeApiKeyScopeListRequest(keyUid);
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::ApiKeyScopeSetRequest { keyUid, resourceType, resourceId, accessLevel, action? } */
  apiKeyScopeSetRequest(correlationId, { keyUid, resourceType, resourceId, accessLevel, action = null }, sequence = 1) {
    assertReady();
    const body = requests.encodeApiKeyScopeSetRequest(keyUid, resourceType, resourceId, accessLevel, action ?? undefined);
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::ApiKeyScopeClearRequest { keyUid, resourceType, resourceId, action? } */
  apiKeyScopeClearRequest(correlationId, { keyUid, resourceType, resourceId, action = null }, sequence = 1) {
    assertReady();
    const body = requests.encodeApiKeyScopeClearRequest(keyUid, resourceType, resourceId, action ?? undefined);
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::ApiKeyRotateRequest { keyUid } */
  apiKeyRotateRequest(correlationId, { keyUid }, sequence = 1) {
    assertReady();
    const body = requests.encodeApiKeyRotateRequest(keyUid);
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /**
   * MessageBody::TranslateRequest { sourceText, sourceLang, targetLang, tone? }
   * Zwraca pojedynczy TranslateResponse (nie stream).
   */
  translateRequest(correlationId, { sourceText, sourceLang, targetLang, tone = null }, sequence = 1) {
    assertReady();
    const body = requests.encodeTranslateRequest(sourceText, sourceLang, targetLang, tone ?? undefined);
    return _wasm.encodeEnvelopeDirect(
      BigInt(correlationId),
      BigInt(sequence),
      _messageKind.META_HEARTBEAT,
      body,
    );
  },

  /** MessageBody::ApiKeyRevokeRequest { key_id } */
  apiKeyRevokeRequest(correlationId, { keyId }, sequence = 1) {
    assertReady();
    const body = requests.encodeApiKeyRevokeRequest(keyId);
    return _wasm.encodeEnvelopeDirect(
      BigInt(correlationId),
      BigInt(sequence),
      _messageKind.META_HEARTBEAT,
      body,
    );
  },

  /** MessageBody::AuthLoginRequest { username, password, code } */
  authLoginRequest(correlationId, { username, password, code }, sequence = 1) {
    assertReady();
    const body = requests.encodeAuthLoginRequest(username, password, code);
    return _wasm.encodeEnvelopeDirect(
      BigInt(correlationId),
      BigInt(sequence),
      _messageKind.META_HEARTBEAT,
      body,
    );
  },

  authPasswordChangeRequest(correlationId, { currentPassword, newPassword }, sequence = 1) {
    assertReady();
    const body = requests.encodeAuthPasswordChangeRequest(currentPassword, newPassword);
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::AuthMeRequest (unit). */
  authMeRequest(correlationId, sequence = 1) {
    assertReady();
    const body = requests.encodeAuthMeRequest();
    return _wasm.encodeEnvelopeDirect(
      BigInt(correlationId),
      BigInt(sequence),
      _messageKind.META_HEARTBEAT,
      body,
    );
  },

  /** MessageBody::MePreferencesGetRequest (unit). */
  mePreferencesGetRequest(correlationId, sequence = 1) {
    assertReady();
    const body = requests.encodeMePreferencesGetRequest();
    return _wasm.encodeEnvelopeDirect(
      BigInt(correlationId),
      BigInt(sequence),
      _messageKind.META_HEARTBEAT,
      body,
    );
  },

  /** MessageBody::MePreferencesUpdateRequest { language, assistant }. */
  mePreferencesUpdateRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeMePreferencesUpdateRequest(payload?.language ?? null, payload?.assistant ?? null);
    return _wasm.encodeEnvelopeDirect(
      BigInt(correlationId),
      BigInt(sequence),
      _messageKind.META_HEARTBEAT,
      body,
    );
  },

  /**
   * MessageBody::ChatStreamRequest (simplified: 1 user message, after `systemPrompt` when
   * there is one). `attachments` are the files
   * attached to it, `{ name, bytes: Uint8Array }`, checked and put into the prompt by the server.
   * `turnId` is the UUID the sender gives this execution of the question, and `repeatOf` that of
   * the one whose answer it is to replace. `picture` is the id of a picture staged with
   * `documentsUploadChunkRequest`; the server takes it over, so it works once.
   */
  chatStreamRequest(correlationId, { modelId, userMessage, systemPrompt, flowId, sessionId, attachments = [], turnId, repeatOf, picture }, sequence = 1) {
    assertReady();
    const body = requests.encodeChatStreamRequestSimple(modelId, userMessage, flowId ?? null, sessionId ?? null, attachments, turnId ?? null, repeatOf ?? null, systemPrompt, picture);
    return _wasm.encodeEnvelopeDirect(
      BigInt(correlationId),
      BigInt(sequence),
      _messageKind.META_HEARTBEAT,
      body,
    );
  },

  /**
   * MessageBody::ChatTurnsRequest - what became of the executions `turnIds` of a conversation.
   * `stop` ends those still at work first; `texts` asks for the answers themselves.
   */
  chatTurnsRequest(correlationId, { sessionId, turnIds, stop = false, texts = false }, sequence = 1) {
    assertReady();
    const body = requests.encodeChatTurnsRequest(sessionId, turnIds, stop, texts);
    return _wasm.encodeEnvelopeDirect(
      BigInt(correlationId),
      BigInt(sequence),
      _messageKind.META_HEARTBEAT,
      body,
    );
  },

  /**
   * MessageBody::FlowInvokeRequest - uniwersalny most do flow engine
   * (audio-only wariant dla chat audio). `audio` to Uint8Array WAV.
   * `graphSha256` names the saved graph a person agreed to run by hand, `turnId` an execution of
   * a question of the chat (see `chatStreamRequest`). `stepwise` stops the run before every
   * block: it reports them as `TrialStep` and goes on with `flowTrialRequest`.
   */
  flowInvokeRequest(
    correlationId,
    {
      flowId, model, serviceType, mime, sampleRate, audio, language, sessionId,
      outputAudio, sttModel, ttsModel, text, graphSha256, turnId, stepwise,
    },
    sequence = 1,
  ) {
    assertReady();
    const body = requests.encodeFlowInvoke(
      flowId != null ? String(flowId) : undefined,
      model || '',
      serviceType || 'chat',
      mime || 'audio/wav',
      sampleRate ?? undefined,
      audio,
      language ?? undefined,
      sessionId ?? undefined,
      outputAudio === true,
      sttModel ?? undefined,
      ttsModel ?? undefined,
      text ?? undefined,
      graphSha256 ?? undefined,
      turnId ?? undefined,
      stepwise === true || undefined,
    );
    return _wasm.encodeEnvelopeDirect(
      BigInt(correlationId),
      BigInt(sequence),
      _messageKind.META_HEARTBEAT,
      body,
    );
  },

  /**
   * MessageBody::FlowTrialBody(Request) - `command` of the author of a trial: `Next` lets the block
   * `nodeId` go, `Finish` runs to the end without stopping, `Stop` ends the trial.
   */
  flowTrialRequest(correlationId, { runId, command, nodeId }, sequence = 1) {
    assertReady();
    const order = command === 'Next' ? { Next: { node_id: nodeId } } : command;
    const body = requests.encodeFlowTrialRequest(runId, order);
    return _wasm.encodeEnvelopeDirect(
      BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body,
    );
  },

  /** MessageBody::MeshNodeListRequest (unit). */
  meshNodeListRequest(correlationId, sequence = 1) {
    assertReady();
    const body = requests.encodeMeshNodeListRequest();
    return _wasm.encodeEnvelopeDirect(
      BigInt(correlationId),
      BigInt(sequence),
      _messageKind.META_HEARTBEAT,
      body,
    );
  },

  /** MessageBody::MeshNodeDetailRequest { nodeId } */
  meshNodeDetailRequest(correlationId, { nodeId }, sequence = 1) {
    assertReady();
    const body = requests.encodeMeshNodeDetailRequest(nodeId);
    return _wasm.encodeEnvelopeDirect(
      BigInt(correlationId),
      BigInt(sequence),
      _messageKind.META_HEARTBEAT,
      body,
    );
  },

  /** MessageBody::MeshPendingListRequest (unit). */
  meshPendingListRequest(correlationId, sequence = 1) {
    assertReady();
    const body = requests.encodeMeshPendingListRequest();
    return _wasm.encodeEnvelopeDirect(
      BigInt(correlationId),
      BigInt(sequence),
      _messageKind.META_HEARTBEAT,
      body,
    );
  },

  /** MessageBody::MeshIdentityRequest (unit). */
  meshIdentityRequest(correlationId, sequence = 1) {
    assertReady();
    const body = requests.encodeMeshIdentityRequest();
    return _wasm.encodeEnvelopeDirect(
      BigInt(correlationId),
      BigInt(sequence),
      _messageKind.META_HEARTBEAT,
      body,
    );
  },

  /** MessageBody::MeshServicesListRequest (unit). */
  meshServicesListRequest(correlationId, sequence = 1) {
    assertReady();
    const body = requests.encodeMeshServicesListRequest();
    return _wasm.encodeEnvelopeDirect(
      BigInt(correlationId),
      BigInt(sequence),
      _messageKind.META_HEARTBEAT,
      body,
    );
  },

  /** MessageBody::MeshTrustedListRequest (unit). */
  meshTrustedListRequest(correlationId, sequence = 1) {
    assertReady();
    const body = requests.encodeMeshTrustedListRequest();
    return _wasm.encodeEnvelopeDirect(
      BigInt(correlationId),
      BigInt(sequence),
      _messageKind.META_HEARTBEAT,
      body,
    );
  },

  // ---- Mesh write ops (FAZA 1b) ----

  /** MeshPairingStartRequest { remoteAddress, remoteAddresses, remoteRelayUrl } */
  meshPairingStartRequest(correlationId, {
    remoteAddress,
    pin,
    pinHint,
    remotePublicKey,
    remoteAddresses,
    remoteRelayUrl,
    remoteHostname,
  }, sequence = 1) {
    assertReady();
    const hint = pinHint || pin || '';
    const body = requests.encodeMeshPairingStartRequest(
      remoteAddress,
      hint,
      remotePublicKey || '',
      Array.isArray(remoteAddresses) ? remoteAddresses : [],
      remoteRelayUrl || '',
      remoteHostname || '',
    );
    return _wasm.encodeEnvelopeDirect(
      BigInt(correlationId),
      BigInt(sequence),
      _messageKind.META_HEARTBEAT,
      body,
    );
  },

  /** MeshPairingConfirmRequest { pairId, pin } */
  meshPairingConfirmRequest(correlationId, { pairId, pin }, sequence = 1) {
    assertReady();
    const body = requests.encodeMeshPairingConfirmRequest(pairId, pin);
    return _wasm.encodeEnvelopeDirect(
      BigInt(correlationId),
      BigInt(sequence),
      _messageKind.META_HEARTBEAT,
      body,
    );
  },

  /** MeshPairingRejectRequest { pairId } */
  meshPairingRejectRequest(correlationId, { pairId }, sequence = 1) {
    assertReady();
    const body = requests.encodeMeshPairingRejectRequest(pairId);
    return _wasm.encodeEnvelopeDirect(
      BigInt(correlationId),
      BigInt(sequence),
      _messageKind.META_HEARTBEAT,
      body,
    );
  },

  /** MeshTrustRevokeRequest { nodeId } */
  meshTrustRevokeRequest(correlationId, { nodeId }, sequence = 1) {
    assertReady();
    const body = requests.encodeMeshTrustRevokeRequest(nodeId);
    return _wasm.encodeEnvelopeDirect(
      BigInt(correlationId),
      BigInt(sequence),
      _messageKind.META_HEARTBEAT,
      body,
    );
  },

  /**
   * MeshNodeProfileSetRequest { nodeId, nodeKind, operator }
   *
   * `nodeKind` omitted (or empty) and `operator` omitted both mean "leave that
   * field alone" - the screen sends only the control the admin actually moved,
   * so an untouched field never travels as an authority statement.
   */
  meshNodeProfileSetRequest(correlationId, { nodeId, nodeKind, operator }, sequence = 1) {
    assertReady();
    const body = requests.encodeMeshNodeProfileSetRequest(
      nodeId,
      nodeKind || '',
      typeof operator === 'boolean' ? operator : undefined,
    );
    return _wasm.encodeEnvelopeDirect(
      BigInt(correlationId),
      BigInt(sequence),
      _messageKind.META_HEARTBEAT,
      body,
    );
  },

  /** MeshTrustRetrustRequest { nodeId } */
  meshTrustRetrustRequest(correlationId, { nodeId }, sequence = 1) {
    assertReady();
    const body = requests.encodeMeshTrustRetrustRequest(nodeId);
    return _wasm.encodeEnvelopeDirect(
      BigInt(correlationId),
      BigInt(sequence),
      _messageKind.META_HEARTBEAT,
      body,
    );
  },

  // ---- Sync baseline-adopt admin (FAZA C krok 3) ----

  /** MessageBody::BaselineDonorListRequest (unit) - kandydaci na dawce. */
  baselineDonorListRequest(correlationId, sequence = 1) {
    assertReady();
    const body = requests.encodeBaselineDonorListRequest();
    return _wasm.encodeEnvelopeDirect(
      BigInt(correlationId),
      BigInt(sequence),
      _messageKind.META_HEARTBEAT,
      body,
    );
  },

  /** MessageBody::BaselineAdoptStartRequest { donorNodeId } */
  baselineAdoptStartRequest(correlationId, { donorNodeId }, sequence = 1) {
    assertReady();
    const body = requests.encodeBaselineAdoptStartRequest(String(donorNodeId || ''));
    return _wasm.encodeEnvelopeDirect(
      BigInt(correlationId),
      BigInt(sequence),
      _messageKind.META_HEARTBEAT,
      body,
    );
  },

  /** MessageBody::BaselineAdoptStatusRequest (unit) - faza + raport. */
  baselineAdoptStatusRequest(correlationId, sequence = 1) {
    assertReady();
    const body = requests.encodeBaselineAdoptStatusRequest();
    return _wasm.encodeEnvelopeDirect(
      BigInt(correlationId),
      BigInt(sequence),
      _messageKind.META_HEARTBEAT,
      body,
    );
  },

  /** MessageBody::BaselineAdoptClearRequest (unit) - odblokuj zawieszony stan. */
  baselineAdoptClearRequest(correlationId, sequence = 1) {
    assertReady();
    const body = requests.encodeBaselineAdoptClearRequest();
    return _wasm.encodeEnvelopeDirect(
      BigInt(correlationId),
      BigInt(sequence),
      _messageKind.META_HEARTBEAT,
      body,
    );
  },

  /** MeshConnectRequest { address } */
  meshConnectRequest(correlationId, { address }, sequence = 1) {
    assertReady();
    const body = requests.encodeMeshConnectRequest(address);
    return _wasm.encodeEnvelopeDirect(
      BigInt(correlationId),
      BigInt(sequence),
      _messageKind.META_HEARTBEAT,
      body,
    );
  },

  /** MeshNodeCommandRequest { nodeId, command, args } */
  meshNodeCommandRequest(correlationId, { nodeId, command, args = [] }, sequence = 1) {
    assertReady();
    const body = requests.encodeMeshNodeCommandRequest(nodeId, command, args);
    return _wasm.encodeEnvelopeDirect(
      BigInt(correlationId),
      BigInt(sequence),
      _messageKind.META_HEARTBEAT,
      body,
    );
  },

  /** MeshNodeNetworkConfigRequest { nodeId, interfaceName, configJson } */
  meshNodeNetworkConfigRequest(correlationId, { nodeId, interfaceName, configJson }, sequence = 1) {
    assertReady();
    const body = requests.encodeMeshNodeNetworkConfigRequest(nodeId, interfaceName, configJson);
    return _wasm.encodeEnvelopeDirect(
      BigInt(correlationId),
      BigInt(sequence),
      _messageKind.META_HEARTBEAT,
      body,
    );
  },

  /** MessageBody::ClusterListRequest (unit). */
  clusterListRequest(correlationId, sequence = 1) {
    assertReady();
    const body = requests.encodeClusterListRequest();
    return _wasm.encodeEnvelopeDirect(
      BigInt(correlationId),
      BigInt(sequence),
      _messageKind.META_HEARTBEAT,
      body,
    );
  },

  /** MessageBody::ClusterDetailRequest { clusterId } */
  clusterDetailRequest(correlationId, { clusterId }, sequence = 1) {
    assertReady();
    const body = requests.encodeClusterDetailRequest(clusterId);
    return _wasm.encodeEnvelopeDirect(
      BigInt(correlationId),
      BigInt(sequence),
      _messageKind.META_HEARTBEAT,
      body,
    );
  },

  /** MessageBody::ClusterCreateRequest. */
  clusterCreateRequest(correlationId, payload, sequence = 1) {
    assertReady();
    const body = requests.encodeClusterCreateRequest(
      payload.name,
      payload.description ?? null,
      payload.strategy ?? 'distributed',
      !!payload.failoverEnabled,
      payload.failoverTarget ?? null,
      (payload.healthCheckIntervalMs ?? 5000) >>> 0,
      (payload.timeoutMs ?? 10000) >>> 0,
    );
    return _wasm.encodeEnvelopeDirect(
      BigInt(correlationId),
      BigInt(sequence),
      _messageKind.META_HEARTBEAT,
      body,
    );
  },

  /** MessageBody::ClusterDeleteRequest { clusterId } */
  clusterDeleteRequest(correlationId, { clusterId }, sequence = 1) {
    assertReady();
    const body = requests.encodeClusterDeleteRequest(clusterId);
    return _wasm.encodeEnvelopeDirect(
      BigInt(correlationId),
      BigInt(sequence),
      _messageKind.META_HEARTBEAT,
      body,
    );
  },

  /** MessageBody::ClusterAddMemberRequest. */
  clusterAddMemberRequest(correlationId, payload, sequence = 1) {
    assertReady();
    const body = requests.encodeClusterAddMemberRequest(
      payload.clusterId,
      payload.nodeId,
      payload.interfaceType ?? null,
      payload.interfaceSpeedMbps ?? null,
      payload.interfaceName ?? null,
      payload.interfaceIp ?? null,
    );
    return _wasm.encodeEnvelopeDirect(
      BigInt(correlationId),
      BigInt(sequence),
      _messageKind.META_HEARTBEAT,
      body,
    );
  },

  /** MessageBody::ClusterRemoveMemberRequest { clusterId, nodeId } */
  clusterRemoveMemberRequest(correlationId, { clusterId, nodeId }, sequence = 1) {
    assertReady();
    const body = requests.encodeClusterRemoveMemberRequest(clusterId, nodeId);
    return _wasm.encodeEnvelopeDirect(
      BigInt(correlationId),
      BigInt(sequence),
      _messageKind.META_HEARTBEAT,
      body,
    );
  },

  /** MessageBody::ClusterProbeStreamRequest { nodeIds: string[] } */
  clusterProbeStreamRequest(correlationId, { nodeIds }, sequence = 1) {
    assertReady();
    const body = requests.encodeClusterProbeStreamRequest(nodeIds);
    return _wasm.encodeEnvelopeDirect(
      BigInt(correlationId),
      BigInt(sequence),
      _messageKind.META_HEARTBEAT,
      body,
    );
  },

  /** MessageBody::ClusterRdmaConfigureRequest { clusterId, sudoPassword, mtu? } */
  clusterRdmaConfigureRequest(correlationId, { clusterId, sudoPassword, mtu }, sequence = 1) {
    assertReady();
    const body = requests.encodeClusterRdmaConfigureRequest(
      clusterId,
      sudoPassword,
      mtu ?? null,
    );
    return _wasm.encodeEnvelopeDirect(
      BigInt(correlationId),
      BigInt(sequence),
      _messageKind.META_HEARTBEAT,
      body,
    );
  },

  /**
   * MessageBody::ClusterDeployRequest - deploy one model split across the whole
   * cluster (vLLM tensor-parallel). Optional fields fall back to backend defaults.
   */
  clusterDeployRequest(correlationId, payload, sequence = 1) {
    assertReady();
    const body = requests.encodeClusterDeployRequest(
      payload.clusterId,
      payload.engineId,
      payload.modelRepo ?? null,
      payload.modelPresetId ?? null,
      payload.servedModelName ?? null,
      payload.gpuMemoryUtilization ?? null,
      payload.maxModelLen ?? null,
      payload.port ?? null,
      payload.gpusPerNode ?? null,
      payload.configJson ?? null,
      payload.gcsTimeoutSecs ?? null,
      payload.readyTimeoutSecs ?? null,
      payload.buildTimeoutSecs ?? null,
      payload.promptPer1k ?? null,
      payload.completionPer1k ?? null,
      payload.audioPerMin ?? null,
      payload.imageEach ?? null,
    );
    return _wasm.encodeEnvelopeDirect(
      BigInt(correlationId),
      BigInt(sequence),
      _messageKind.META_HEARTBEAT,
      body,
    );
  },

  /** MessageBody::ClusterDeployStopRequest { clusterId, deploymentClusterId } */
  clusterDeployStopRequest(correlationId, { clusterId, deploymentClusterId }, sequence = 1) {
    assertReady();
    const body = requests.encodeClusterDeployStopRequest(clusterId, deploymentClusterId);
    return _wasm.encodeEnvelopeDirect(
      BigInt(correlationId),
      BigInt(sequence),
      _messageKind.META_HEARTBEAT,
      body,
    );
  },

  /** MessageBody::ClusterUpdateRequest - wszystkie pola opcjonalne. */
  clusterUpdateRequest(correlationId, opts, sequence = 1) {
    assertReady();
    const {
      clusterId,
      name,
      description,
      strategy,
      failoverEnabled,
      failoverTarget,
      healthCheckIntervalMs,
      timeoutMs,
    } = opts;
    const body = requests.encodeClusterUpdateRequest(
      clusterId,
      name ?? null,
      description ?? null,
      strategy ?? null,
      failoverEnabled ?? null,
      failoverTarget ?? null,
      healthCheckIntervalMs ?? null,
      timeoutMs ?? null,
    );
    return _wasm.encodeEnvelopeDirect(
      BigInt(correlationId),
      BigInt(sequence),
      _messageKind.META_HEARTBEAT,
      body,
    );
  },

  // -------------------------------------------------------------------------
  // Dashboard
  // -------------------------------------------------------------------------

  /** MessageBody::DashboardMetricsRequest (unit). */
  dashboardMetricsRequest(correlationId, sequence = 1) {
    assertReady();
    const body = requests.encodeDashboardMetricsRequest();
    return _wasm.encodeEnvelopeDirect(
      BigInt(correlationId),
      BigInt(sequence),
      _messageKind.META_HEARTBEAT,
      body,
    );
  },

  // -------------------------------------------------------------------------
  // Mesh
  // -------------------------------------------------------------------------

  /** MessageBody::MeshPeersListRequest (unit). */
  meshPeersListRequest(correlationId, sequence = 1) {
    assertReady();
    const body = requests.encodeMeshPeersListRequest();
    return _wasm.encodeEnvelopeDirect(
      BigInt(correlationId),
      BigInt(sequence),
      _messageKind.META_HEARTBEAT,
      body,
    );
  },

  /** MessageBody::MeshPairInitRequest { nodeId: Uint8Array(32), pin } */
  meshPairInitRequest(correlationId, { nodeId, pin }, sequence = 1) {
    assertReady();
    const body = requests.encodeMeshPairInitRequest(nodeId, pin);
    return _wasm.encodeEnvelopeDirect(
      BigInt(correlationId),
      BigInt(sequence),
      _messageKind.META_HEARTBEAT,
      body,
    );
  },

  // -------------------------------------------------------------------------
  // Models
  // -------------------------------------------------------------------------

  /** MessageBody::ModelDetailRequest { modelId } */
  modelDetailRequest(correlationId, { modelId }, sequence = 1) {
    assertReady();
    const body = requests.encodeModelDetailRequest(modelId);
    return _wasm.encodeEnvelopeDirect(
      BigInt(correlationId),
      BigInt(sequence),
      _messageKind.META_HEARTBEAT,
      body,
    );
  },

  /**
   * MessageBody::CatalogListRequest - unified catalog (service models +
   * published flows + aliases) used by `/v1/models`, mesh `catalog.list`,
   * and the GUI. Pass `surfaceFilter` to narrow by service surface
   * ("chat" | "stt" | …); set `includeBlockingDiagnostics` only when an
   * admin view needs to see hidden RemoteShadowed / LocalOverride entries.
   */
  catalogListRequest(correlationId, sequence = 1, opts = {}) {
    assertReady();
    const surfaceFilter =
      typeof opts.surfaceFilter === 'string' ? opts.surfaceFilter : undefined;
    const includeBlocking = !!opts.includeBlockingDiagnostics;
    const body = requests.encodeCatalogListRequest(surfaceFilter, includeBlocking);
    return _wasm.encodeEnvelopeDirect(
      BigInt(correlationId),
      BigInt(sequence),
      _messageKind.META_HEARTBEAT,
      body,
    );
  },

  /** MessageBody::ModelAliasListRequest - lista aliasow modeli. */
  modelAliasListRequest(correlationId, sequence = 1) {
    assertReady();
    const body = requests.encodeModelAliasListRequest();
    return _wasm.encodeEnvelopeDirect(
      BigInt(correlationId),
      BigInt(sequence),
      _messageKind.META_HEARTBEAT,
      body,
    );
  },

  /** MessageBody::ModelAliasCreateRequest { alias, targetModel, strategy?, fallbackTargets? } */
  modelAliasCreateRequest(correlationId, payload, sequence = 1) {
    assertReady();
    const body = requests.encodeModelAliasCreateRequest(
      payload.alias,
      payload.targetModel,
      payload.strategy ?? null,
      payload.fallbackTargets ?? null,
    );
    return _wasm.encodeEnvelopeDirect(
      BigInt(correlationId),
      BigInt(sequence),
      _messageKind.META_HEARTBEAT,
      body,
    );
  },

  /** MessageBody::ModelAliasUpdateRequest { id, alias, targetModel, isActive?, strategy?, fallbackTargets? } */
  modelAliasUpdateRequest(correlationId, payload, sequence = 1) {
    assertReady();
    const body = requests.encodeModelAliasUpdateRequest(
      Number(payload.id),
      payload.alias,
      payload.targetModel,
      payload.isActive ?? null,
      payload.strategy ?? null,
      payload.fallbackTargets ?? null,
    );
    return _wasm.encodeEnvelopeDirect(
      BigInt(correlationId),
      BigInt(sequence),
      _messageKind.META_HEARTBEAT,
      body,
    );
  },

  /** MessageBody::ModelAliasDeleteRequest { id } */
  modelAliasDeleteRequest(correlationId, { id }, sequence = 1) {
    assertReady();
    const body = requests.encodeModelAliasDeleteRequest(Number(id));
    return _wasm.encodeEnvelopeDirect(
      BigInt(correlationId),
      BigInt(sequence),
      _messageKind.META_HEARTBEAT,
      body,
    );
  },

  /** MessageBody::AliasConsumerListRequest { aliasId } */
  aliasConsumerListRequest(correlationId, { aliasId }, sequence = 1) {
    assertReady();
    const body = requests.encodeAliasConsumerListRequest(Number(aliasId));
    return _wasm.encodeEnvelopeDirect(
      BigInt(correlationId),
      BigInt(sequence),
      _messageKind.META_HEARTBEAT,
      body,
    );
  },

  /** MessageBody::AliasConsumerGrantRequest { aliasId, addonId } */
  aliasConsumerGrantRequest(correlationId, { aliasId, addonId }, sequence = 1) {
    assertReady();
    const body = requests.encodeAliasConsumerGrantRequest(Number(aliasId), addonId);
    return _wasm.encodeEnvelopeDirect(
      BigInt(correlationId),
      BigInt(sequence),
      _messageKind.META_HEARTBEAT,
      body,
    );
  },

  /** MessageBody::AliasConsumerRevokeRequest { aliasId, addonId } */
  aliasConsumerRevokeRequest(correlationId, { aliasId, addonId }, sequence = 1) {
    assertReady();
    const body = requests.encodeAliasConsumerRevokeRequest(Number(aliasId), addonId);
    return _wasm.encodeEnvelopeDirect(
      BigInt(correlationId),
      BigInt(sequence),
      _messageKind.META_HEARTBEAT,
      body,
    );
  },

  /** MessageBody::AliasVisibilitySetRequest { aliasId, visibility } */
  aliasVisibilitySetRequest(correlationId, { aliasId, visibility }, sequence = 1) {
    assertReady();
    const body = requests.encodeAliasVisibilitySetRequest(Number(aliasId), visibility);
    return _wasm.encodeEnvelopeDirect(
      BigInt(correlationId),
      BigInt(sequence),
      _messageKind.META_HEARTBEAT,
      body,
    );
  },

  /** MessageBody::ModelVisibilityListRequest - all models with their visibility. */
  modelVisibilityListRequest(correlationId, sequence = 1) {
    assertReady();
    const body = requests.encodeModelVisibilityListRequest();
    return _wasm.encodeEnvelopeDirect(
      BigInt(correlationId),
      BigInt(sequence),
      _messageKind.META_HEARTBEAT,
      body,
    );
  },

  /** MessageBody::ModelVisibilitySetRequest { modelId, visibility } */
  modelVisibilitySetRequest(correlationId, { modelId, visibility }, sequence = 1) {
    assertReady();
    const body = requests.encodeModelVisibilitySetRequest(modelId, visibility);
    return _wasm.encodeEnvelopeDirect(
      BigInt(correlationId),
      BigInt(sequence),
      _messageKind.META_HEARTBEAT,
      body,
    );
  },

  /** MessageBody::ModelConsumerListRequest { modelId } */
  modelConsumerListRequest(correlationId, { modelId }, sequence = 1) {
    assertReady();
    const body = requests.encodeModelConsumerListRequest(modelId);
    return _wasm.encodeEnvelopeDirect(
      BigInt(correlationId),
      BigInt(sequence),
      _messageKind.META_HEARTBEAT,
      body,
    );
  },

  /** MessageBody::ModelConsumerGrantRequest { modelId, addonId } */
  modelConsumerGrantRequest(correlationId, { modelId, addonId }, sequence = 1) {
    assertReady();
    const body = requests.encodeModelConsumerGrantRequest(modelId, addonId);
    return _wasm.encodeEnvelopeDirect(
      BigInt(correlationId),
      BigInt(sequence),
      _messageKind.META_HEARTBEAT,
      body,
    );
  },

  /** MessageBody::ModelConsumerRevokeRequest { modelId, addonId } */
  modelConsumerRevokeRequest(correlationId, { modelId, addonId }, sequence = 1) {
    assertReady();
    const body = requests.encodeModelConsumerRevokeRequest(modelId, addonId);
    return _wasm.encodeEnvelopeDirect(
      BigInt(correlationId),
      BigInt(sequence),
      _messageKind.META_HEARTBEAT,
      body,
    );
  },

  /** MessageBody::AddonAccessListRequest { addonId } */
  addonAccessListRequest(correlationId, { addonId }, sequence = 1) {
    assertReady();
    const body = requests.encodeAddonAccessListRequest(addonId);
    return _wasm.encodeEnvelopeDirect(
      BigInt(correlationId),
      BigInt(sequence),
      _messageKind.META_HEARTBEAT,
      body,
    );
  },

  /** MessageBody::AddonAccessDecisionRequest { addonId, kind, target, decision } */
  addonAccessDecisionRequest(correlationId, { addonId, kind, target, decision }, sequence = 1) {
    assertReady();
    const body = requests.encodeAddonAccessDecisionRequest(addonId, kind, target, decision);
    return _wasm.encodeEnvelopeDirect(
      BigInt(correlationId),
      BigInt(sequence),
      _messageKind.META_HEARTBEAT,
      body,
    );
  },

  /** MessageBody::ModelInstallRequest { modelId, sourceRepo } */
  modelInstallRequest(correlationId, { modelId, sourceRepo }, sequence = 1) {
    assertReady();
    const body = requests.encodeModelInstallRequest(modelId, sourceRepo);
    return _wasm.encodeEnvelopeDirect(
      BigInt(correlationId),
      BigInt(sequence),
      _messageKind.META_HEARTBEAT,
      body,
    );
  },

  /** MessageBody::ModelDeleteRequest { modelId } */
  modelDeleteRequest(correlationId, { modelId }, sequence = 1) {
    assertReady();
    const body = requests.encodeModelDeleteRequest(modelId);
    return _wasm.encodeEnvelopeDirect(
      BigInt(correlationId),
      BigInt(sequence),
      _messageKind.META_HEARTBEAT,
      body,
    );
  },

  // -------------------------------------------------------------------------
  // Camera admin (F2 P7.a-bis) - ONVIF wizard
  // -------------------------------------------------------------------------

  /** MessageBody::CameraAdminBody(DiscoverRequest) - start ONVIF WS-Discovery. */
  cameraDiscoverRequest(correlationId, sequence = 1) {
    assertReady();
    const body = requests.encodeCameraDiscoverRequest();
    return _wasm.encodeEnvelopeDirect(
      BigInt(correlationId),
      BigInt(sequence),
      _messageKind.META_HEARTBEAT,
      body,
    );
  },

  /**
   * MessageBody::CameraAdminBody(AddOnvifRequest) - bind a discovered ONVIF
   * device as a managed camera session.
   * payload: { displayName, deviceServiceUrl, username, password,
   *            profileToken?, targetFps? }
   */
  cameraAddOnvifRequest(correlationId, payload, sequence = 1) {
    assertReady();
    const body = requests.encodeCameraAddOnvifRequest(
      payload.displayName,
      payload.deviceServiceUrl,
      payload.username,
      payload.password,
      payload.profileToken ?? null,
      payload.targetFps != null ? Number(payload.targetFps) : null,
    );
    return _wasm.encodeEnvelopeDirect(
      BigInt(correlationId),
      BigInt(sequence),
      _messageKind.META_HEARTBEAT,
      body,
    );
  },

  /**
   * MessageBody::CameraAdminBody(FrameUrlRequest) - live-preview tile URL.
   * payload: { cameraId, ttlSecs }
   */
  cameraFrameUrlRequest(correlationId, payload, sequence = 1) {
    assertReady();
    const body = requests.encodeCameraFrameUrlRequest(
      payload.cameraId,
      Number(payload.ttlSecs),
    );
    return _wasm.encodeEnvelopeDirect(
      BigInt(correlationId),
      BigInt(sequence),
      _messageKind.META_HEARTBEAT,
      body,
    );
  },

  /**
   * MessageBody::CameraAdminBody(DetectionsSubscribeRequest) - open a per-camera
   * detection overlay stream. The server replies with a long-lived stream of
   * CameraDetectionsFrame chunks (IS_STREAM_CHUNK) on the same correlation id
   * until MetaCancelStream or disconnect.
   * payload: { cameraId }
   */
  cameraDetectionsSubscribeRequest(correlationId, payload, sequence = 1) {
    assertReady();
    const body = requests.encodeCameraDetectionsSubscribeRequest(payload.cameraId);
    return _wasm.encodeEnvelopeDirect(
      BigInt(correlationId),
      BigInt(sequence),
      _messageKind.META_HEARTBEAT,
      body,
    );
  },

  // -------------------------------------------------------------------------
  // Robots core app (MessageBody::RobotsBody)
  // -------------------------------------------------------------------------

  /** MessageBody::RobotsBody(ListRequest) - org-scoped robot list (unit). */
  robotsListRequest(correlationId, sequence = 1) {
    assertReady();
    const body = requests.encodeRobotsListRequest();
    return _wasm.encodeEnvelopeDirect(
      BigInt(correlationId),
      BigInt(sequence),
      _messageKind.META_HEARTBEAT,
      body,
    );
  },

  /**
   * MessageBody::RobotsBody(ControlRequest) - route a typed, allowlisted action
   * to a robot (local or over the mesh). `kind` is one of the closed allowlist
   * (move/stop/estop/reset_estop/recovery_stand/stand_up/stand_down/sit/hello/
   * stretch/status); vx/vy/vyaw are normalized -1..1 and only used for "move".
   * payload: { robotId, kind, vx, vy, vyaw, p1, p2, p3, p4 }
   * p1..p4 are generic params keyed by kind (euler → roll/pitch/yaw;
   * body_height/foot_raise_height → p1=height; speed_level → p1=level;
   * pose → roll/pitch/yaw/height). The owner clamps every numeric param.
   */
  robotControlRequest(correlationId, payload, sequence = 1) {
    assertReady();
    const body = requests.encodeRobotControlRequest(
      payload.robotId,
      payload.kind,
      Number(payload.vx ?? 0),
      Number(payload.vy ?? 0),
      Number(payload.vyaw ?? 0),
      Number(payload.p1 ?? 0),
      Number(payload.p2 ?? 0),
      Number(payload.p3 ?? 0),
      Number(payload.p4 ?? 0),
    );
    return _wasm.encodeEnvelopeDirect(
      BigInt(correlationId),
      BigInt(sequence),
      _messageKind.META_HEARTBEAT,
      body,
    );
  },

  /**
   * MessageBody::RobotsBody(CameraShareRequest) - expose a robot's camera to
   * TentaVision (local: persists a cross-addon read grant; remote: view-only).
   * payload: { robotId, cameraId }
   */
  robotCameraShareRequest(correlationId, payload, sequence = 1) {
    assertReady();
    const body = requests.encodeRobotCameraShareRequest(
      payload.robotId,
      payload.cameraId,
    );
    return _wasm.encodeEnvelopeDirect(
      BigInt(correlationId),
      BigInt(sequence),
      _messageKind.META_HEARTBEAT,
      body,
    );
  },

  /**
   * MessageBody::RobotsBody(GeoAnchorSetRequest) - pin/clear the robot's scene
   * origin in the real world. payload: { robotId, lat, lon, alt, heading } (all
   * present = set; all null/undefined = clear).
   */
  robotGeoAnchorSetRequest(correlationId, payload, sequence = 1) {
    assertReady();
    const num = (v) => (v == null ? undefined : Number(v));
    const body = requests.encodeRobotGeoAnchorSetRequest(
      payload.robotId,
      num(payload.lat),
      num(payload.lon),
      num(payload.alt),
      num(payload.heading),
    );
    return _wasm.encodeEnvelopeDirect(
      BigInt(correlationId),
      BigInt(sequence),
      _messageKind.META_HEARTBEAT,
      body,
    );
  },

  /**
   * MessageBody::RobotsBody(GeoAnchorGetRequest) - read the robot's geo anchor +
   * live real-world position. payload: { robotId }
   */
  robotGeoAnchorGetRequest(correlationId, payload, sequence = 1) {
    assertReady();
    const body = requests.encodeRobotGeoAnchorGetRequest(payload.robotId);
    return _wasm.encodeEnvelopeDirect(
      BigInt(correlationId),
      BigInt(sequence),
      _messageKind.META_HEARTBEAT,
      body,
    );
  },

  // -------------------------------------------------------------------------
  // Hub
  // -------------------------------------------------------------------------

  /** MessageBody::HubEngineListRequest (unit). */
  hubEngineListRequest(correlationId, sequence = 1) {
    assertReady();
    const body = requests.encodeHubEngineListRequest();
    return _wasm.encodeEnvelopeDirect(
      BigInt(correlationId),
      BigInt(sequence),
      _messageKind.META_HEARTBEAT,
      body,
    );
  },

  /** MessageBody::HubModelSearchRequest { query } */
  hubModelSearchRequest(correlationId, { query }, sequence = 1) {
    assertReady();
    const body = requests.encodeHubModelSearchRequest(query);
    return _wasm.encodeEnvelopeDirect(
      BigInt(correlationId),
      BigInt(sequence),
      _messageKind.META_HEARTBEAT,
      body,
    );
  },

  // -------------------------------------------------------------------------
  // Flows
  // -------------------------------------------------------------------------

  /** MessageBody::FlowListRequest (unit). */
  flowListRequest(correlationId, sequence = 1) {
    assertReady();
    const body = requests.encodeFlowListRequest();
    return _wasm.encodeEnvelopeDirect(
      BigInt(correlationId),
      BigInt(sequence),
      _messageKind.META_HEARTBEAT,
      body,
    );
  },

  /** MessageBody::FlowDetailRequest { flowId } */
  flowDetailRequest(correlationId, { flowId }, sequence = 1) {
    assertReady();
    const body = requests.encodeFlowDetailRequest(String(flowId));
    return _wasm.encodeEnvelopeDirect(
      BigInt(correlationId),
      BigInt(sequence),
      _messageKind.META_HEARTBEAT,
      body,
    );
  },

  /**
   * MessageBody::FlowCreateRequest { name, description, graphJson,
   * publishedModelName? }. `publishedModelName` advertises the flow on
   * `/v1/models` once the catalog rebuilds; the handler rejects names
   * that collide with active aliases or other published flows.
   */
  flowCreateRequest(
    correlationId,
    { name, description, graphJson, publishedModelName },
    sequence = 1,
  ) {
    assertReady();
    const body = requests.encodeFlowCreateRequest(
      name,
      description ?? null,
      graphJson,
      publishedModelName ?? null,
    );
    return _wasm.encodeEnvelopeDirect(
      BigInt(correlationId),
      BigInt(sequence),
      _messageKind.META_HEARTBEAT,
      body,
    );
  },

  /** MessageBody::FlowDeleteRequest { flowId } */
  flowDeleteRequest(correlationId, { flowId }, sequence = 1) {
    assertReady();
    const body = requests.encodeFlowDeleteRequest(String(flowId));
    return _wasm.encodeEnvelopeDirect(
      BigInt(correlationId),
      BigInt(sequence),
      _messageKind.META_HEARTBEAT,
      body,
    );
  },

  /** MessageBody::FlowExecutionsListRequest { flowId } */
  flowExecutionsListRequest(correlationId, { flowId }, sequence = 1) {
    assertReady();
    const body = requests.encodeFlowExecutionsListRequest(String(flowId));
    return _wasm.encodeEnvelopeDirect(
      BigInt(correlationId),
      BigInt(sequence),
      _messageKind.META_HEARTBEAT,
      body,
    );
  },

  /**
   * MessageBody::FlowUpdateRequest - partial update flow.
   * Pass `publishedModelName: "..."` to publish, `publishedModelName: null`
   * to un-publish. Omit the key (or pass `undefined`) to keep the existing
   * value untouched - `publishSet` is auto-derived from key presence.
   */
  flowUpdateRequest(correlationId, payload, sequence = 1) {
    assertReady();
    const publishSet = Object.prototype.hasOwnProperty.call(
      payload,
      'publishedModelName',
    );
    const body = requests.encodeFlowUpdateRequest(
      String(payload.flowId),
      payload.name ?? null,
      payload.description ?? null,
      payload.flowJson ?? null,
      payload.status ?? null,
      publishSet,
      publishSet ? payload.publishedModelName ?? null : null,
    );
    return _wasm.encodeEnvelopeDirect(
      BigInt(correlationId),
      BigInt(sequence),
      _messageKind.META_HEARTBEAT,
      body,
    );
  },

  /** MessageBody::FlowNodeTemplatesListRequest (unit). */
  flowNodeTemplatesListRequest(correlationId, sequence = 1) {
    assertReady();
    const body = requests.encodeFlowNodeTemplatesListRequest();
    return _wasm.encodeEnvelopeDirect(
      BigInt(correlationId),
      BigInt(sequence),
      _messageKind.META_HEARTBEAT,
      body,
    );
  },

  /** MessageBody::FlowVersionListRequest { flowId } */
  flowVersionListRequest(correlationId, { flowId }, sequence = 1) {
    assertReady();
    const body = requests.encodeFlowVersionListRequest(String(flowId));
    return _wasm.encodeEnvelopeDirect(
      BigInt(correlationId),
      BigInt(sequence),
      _messageKind.META_HEARTBEAT,
      body,
    );
  },

  /** MessageBody::FlowVersionGetRequest { flowId, versionId } */
  flowVersionGetRequest(correlationId, { flowId, versionId }, sequence = 1) {
    assertReady();
    const body = requests.encodeFlowVersionGetRequest(String(flowId), String(versionId));
    return _wasm.encodeEnvelopeDirect(
      BigInt(correlationId),
      BigInt(sequence),
      _messageKind.META_HEARTBEAT,
      body,
    );
  },

  /** MessageBody::FlowVersionRestoreRequest { flowId, versionId } */
  flowVersionRestoreRequest(correlationId, { flowId, versionId }, sequence = 1) {
    assertReady();
    const body = requests.encodeFlowVersionRestoreRequest(String(flowId), String(versionId));
    return _wasm.encodeEnvelopeDirect(
      BigInt(correlationId),
      BigInt(sequence),
      _messageKind.META_HEARTBEAT,
      body,
    );
  },

  /** MessageBody::FlowFactoryRestoreRequest { flowId } */
  flowFactoryRestoreRequest(correlationId, { flowId }, sequence = 1) {
    assertReady();
    const body = requests.encodeFlowFactoryRestoreRequest(String(flowId));
    return _wasm.encodeEnvelopeDirect(
      BigInt(correlationId),
      BigInt(sequence),
      _messageKind.META_HEARTBEAT,
      body,
    );
  },

  // -------------------------------------------------------------------------
  // Services
  // -------------------------------------------------------------------------

  /** MessageBody::DeploymentBody(ReqRedeploy { serviceId }) */
  serviceRedeployRequest(correlationId, { serviceId }, sequence = 1) {
    assertReady();
    const body = requests.encodeServiceRedeployRequest(Number(serviceId));
    return _wasm.encodeEnvelopeDirect(
      BigInt(correlationId),
      BigInt(sequence),
      _messageKind.META_HEARTBEAT,
      body,
    );
  },

  /**
   * MessageBody::ServiceBody(ServicePayload::ReqUpdate) - edycja serwisu
   * po deploy. Payload to JSON-encoded ServiceUpdateRequest (13 pól
   * opcjonalnych - łatwiej tak niż 13 args wasm-bindgen).
   */
  serviceConfigUpdateRequest(correlationId, payload, sequence = 1) {
    assertReady();
    const body = requests.encodeServiceConfigUpdateRequest(JSON.stringify(camelToSnakePayload(payload)));
    return _wasm.encodeEnvelopeDirect(
      BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body,
    );
  },

  /** MessageBody::ServiceBody(ServicePayload::ReqVramHint) */
  serviceVramHintRequest(correlationId, { gpuIndex, nodeId, excludeServiceId } = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeServiceVramHintRequest(
      gpuIndex == null ? undefined : Number(gpuIndex),
      nodeId ?? undefined,
      excludeServiceId == null ? undefined : Number(excludeServiceId),
    );
    return _wasm.encodeEnvelopeDirect(
      BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body,
    );
  },

  /** MessageBody::ServiceBody(ServicePayload::ReqEnginePresets) */
  serviceEnginePresetsRequest(correlationId, { engineId } = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeServiceEnginePresetsRequest(String(engineId || ''));
    return _wasm.encodeEnvelopeDirect(
      BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body,
    );
  },

  /** MessageBody::ServiceBody(ServicePayload::ReqModelCatalog) */
  serviceModelCatalogRequest(correlationId, payload, sequence = 1) {
    assertReady();
    const body = requests.encodeServiceModelCatalogRequest(JSON.stringify(camelToSnakePayload(payload)));
    return _wasm.encodeEnvelopeDirect(
      BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body,
    );
  },

  /** MessageBody::ServiceBody(ServicePayload::ReqModelSelection) */
  serviceModelSelectionRequest(correlationId, payload, sequence = 1) {
    assertReady();
    const body = requests.encodeServiceModelSelectionRequest(JSON.stringify(camelToSnakePayload(payload)));
    return _wasm.encodeEnvelopeDirect(
      BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body,
    );
  },

  /** MessageBody::ServiceBody(ServicePayload::ReqOauthStart) */
  serviceOauthStartRequest(correlationId, payload, sequence = 1) {
    assertReady();
    const body = requests.encodeServiceOauthStartRequest(JSON.stringify(camelToSnakePayload(payload)));
    return _wasm.encodeEnvelopeDirect(
      BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body,
    );
  },

  /** MessageBody::ServiceBody(ServicePayload::ReqOauthPoll) */
  serviceOauthPollRequest(correlationId, payload, sequence = 1) {
    assertReady();
    const body = requests.encodeServiceOauthPollRequest(JSON.stringify(camelToSnakePayload(payload)));
    return _wasm.encodeEnvelopeDirect(
      BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body,
    );
  },

  // -------------------------------------------------------------------------
  // Register of models
  // -------------------------------------------------------------------------

  /** ModelRegisterBody::ListRequest */
  modelRegisterListRequest(correlationId, _payload = {}, sequence = 1) {
    assertReady();
    return bodyFrame(correlationId, sequence, requests.encodeModelRegisterListRequest());
  },

  /** ModelRegisterBody::GetRequest - one model with everything that happened to it. */
  modelRegisterGetRequest(correlationId, { id }, sequence = 1) {
    assertReady();
    return bodyFrame(correlationId, sequence, requests.encodeModelRegisterGetRequest(id));
  },

  // -------------------------------------------------------------------------
  // A model of one's own in the deploy wizard
  // -------------------------------------------------------------------------

  /** LocalModelBody::CheckRequest - whether the engine can load what lies at a path of the server. */
  localModelCheckRequest(correlationId, { engineId, path }, sequence = 1) {
    assertReady();
    return bodyFrame(correlationId, sequence, requests.encodeLocalModelCheckRequest(engineId, path));
  },

  /** LocalModelBody::UploadStartRequest - `files` as `{path, size}`, paths inside the model's folder. */
  localModelUploadStartRequest(correlationId, { engineId, name, files }, sequence = 1) {
    assertReady();
    const sent = files.map(({ path, size }) => ({ path, size_bytes: size }));
    return bodyFrame(correlationId, sequence, requests.encodeLocalModelUploadStartRequest(engineId, name, sent));
  },

  /** LocalModelBody::UploadChunkRequest - `file` is the file's number in the list of the start. */
  localModelUploadChunkRequest(correlationId, { uploadId, file, offset, bytes }, sequence = 1) {
    assertReady();
    return bodyFrame(correlationId, sequence, requests.encodeLocalModelUploadChunkRequest(uploadId, file, offset, bytes));
  },

  /** LocalModelBody::UploadFinishRequest */
  localModelUploadFinishRequest(correlationId, { uploadId }, sequence = 1) {
    assertReady();
    return bodyFrame(correlationId, sequence, requests.encodeLocalModelUploadFinishRequest(uploadId));
  },

  /** LocalModelBody::UploadCancelRequest */
  localModelUploadCancelRequest(correlationId, { uploadId }, sequence = 1) {
    assertReady();
    return bodyFrame(correlationId, sequence, requests.encodeLocalModelUploadCancelRequest(uploadId));
  },

  // -------------------------------------------------------------------------
  // Prompts
  // -------------------------------------------------------------------------

  /** PromptsBody::ListRequest */
  promptsListRequest(correlationId, _payload = {}, sequence = 1) {
    assertReady();
    return bodyFrame(correlationId, sequence, requests.encodePromptsListRequest());
  },

  /** PromptsBody::GetRequest - the newest text, the history and the places that use the prompt. */
  promptsGetRequest(correlationId, { id }, sequence = 1) {
    assertReady();
    return bodyFrame(correlationId, sequence, requests.encodePromptsGetRequest(id));
  },

  /** PromptsBody::VersionRequest - the text of one version. */
  promptsVersionRequest(correlationId, { id, versionId }, sequence = 1) {
    assertReady();
    return bodyFrame(correlationId, sequence, requests.encodePromptsVersionRequest(id, versionId));
  },

  /** PromptsBody::SaveRequest - no `id` creates; `baseVersionId` is the version the text was edited from. */
  promptsSaveRequest(correlationId, { id = null, baseVersionId = null, name, description = '', content, note = '' }, sequence = 1) {
    assertReady();
    return bodyFrame(correlationId, sequence, requests.encodePromptsSaveRequest(id, baseVersionId, name, description, content, note));
  },

  /** PromptsBody::RestoreRequest - an older version saved again as the newest one. */
  promptsRestoreRequest(correlationId, { id, versionId, baseVersionId }, sequence = 1) {
    assertReady();
    return bodyFrame(correlationId, sequence, requests.encodePromptsRestoreRequest(id, versionId, baseVersionId));
  },

  /** PromptsBody::DeleteRequest - refused, with the places, while something uses the prompt. */
  promptsDeleteRequest(correlationId, { id }, sequence = 1) {
    assertReady();
    return bodyFrame(correlationId, sequence, requests.encodePromptsDeleteRequest(id));
  },

  // -------------------------------------------------------------------------
  // Applications that answer about a picture
  // -------------------------------------------------------------------------

  /** ImageAppsBody::ModelsRequest - whether a question with a picture gets an answer, and who else gives one. */
  imageAppsModelsRequest(correlationId, { flowId = null, modelId = null } = {}, sequence = 1) {
    assertReady();
    return bodyFrame(correlationId, sequence, requests.encodeImageAppsModelsRequest(flowId, modelId));
  },

  /** ImageAppsBody::GetRequest - one application; its setup only for a person who may change it. */
  imageAppsGetRequest(correlationId, { id }, sequence = 1) {
    assertReady();
    return bodyFrame(correlationId, sequence, requests.encodeImageAppsGetRequest(id));
  },

  /** ImageAppsBody::GroupsRequest - the groups an application can be published for. */
  imageAppsGroupsRequest(correlationId, _payload = {}, sequence = 1) {
    assertReady();
    return bodyFrame(correlationId, sequence, requests.encodeImageAppsGroupsRequest());
  },

  /** ImageAppsBody::SaveRequest - no `id` publishes a new one; `version` is the one a change was made from. */
  imageAppsSaveRequest(correlationId, { id = null, version = null, name, description = '', instruction, model, groups = [] }, sequence = 1) {
    assertReady();
    return bodyFrame(correlationId, sequence, requests.encodeImageAppsSaveRequest(id, version, name, description, instruction, model, groups));
  },

  // -------------------------------------------------------------------------
  // Applications with a form
  // -------------------------------------------------------------------------

  /** FlowAppsBody::GetRequest - the fields of one, and what the person sent before. */
  flowAppsGetRequest(correlationId, { id }, sequence = 1) {
    assertReady();
    return bodyFrame(correlationId, sequence, requests.encodeFlowAppsGetRequest(id));
  },

  /** FlowAppsBody::StartRequest - `values` is an object, a file is `{ field, uploadId, name, mime }`. */
  flowAppsStartRequest(correlationId, { id, values, files = [] }, sequence = 1) {
    assertReady();
    const sent = files.map(({ field, uploadId, name, mime }) => ({ field, upload_id: uploadId, name, mime }));
    return bodyFrame(correlationId, sequence, requests.encodeFlowAppsStartRequest(id, JSON.stringify(values), sent));
  },

  /** FlowAppsBody::RunsRequest - what the person sent, and how far it is. */
  flowAppsRunsRequest(correlationId, { id }, sequence = 1) {
    assertReady();
    return bodyFrame(correlationId, sequence, requests.encodeFlowAppsRunsRequest(id));
  },

  /** FlowAppsBody::ResultRequest - a part of a result from `offset` on. */
  flowAppsResultRequest(correlationId, { id, runId, offset = 0 }, sequence = 1) {
    assertReady();
    return bodyFrame(correlationId, sequence, requests.encodeFlowAppsResultRequest(id, runId, offset));
  },

  /** FlowAppsBody::StopRequest - stops what has not ended, deletes what has. */
  flowAppsStopRequest(correlationId, { id, runId }, sequence = 1) {
    assertReady();
    return bodyFrame(correlationId, sequence, requests.encodeFlowAppsStopRequest(id, runId));
  },

  // -------------------------------------------------------------------------
  // Meeting Bot
  // -------------------------------------------------------------------------

  // Deployment status/list polling.
  deploymentStatusRequest(correlationId, { deployId }, sequence = 1) {
    assertReady();
    const body = requests.encodeDeploymentStatusRequest(String(deployId || ''));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  deploymentListRequest(correlationId, { engineId = '', status = '', onlyMine = true, limit = 0 } = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeDeploymentListRequest(String(engineId), String(status), !!onlyMine, Number(limit));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** Subscribe streaming log/progress - wywołuj przez ApiBinary.subscribe(...) */
  deploymentLogStreamRequest(correlationId, { deployId, replayTail = true }, sequence = 1) {
    assertReady();
    const body = requests.encodeDeploymentLogStreamRequest(String(deployId || ''), !!replayTail);
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** Subscribe - otwiera tunel RFB dla sesji meeting, chunki to RFB bytes z kontenera. */
  vncTunnelOpenRequest(correlationId, { sessionId }, sequence = 1) {
    assertReady();
    const body = requests.encodeVncTunnelOpenRequest(Number(sessionId));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** One-shot - wysyła RFB input (keyboard/mouse) z przeglądarki do kontenera. */
  vncTunnelSendRequest(correlationId, { tunnelId, bytes }, sequence = 1) {
    assertReady();
    const body = requests.encodeVncTunnelSendRequest(String(tunnelId), bytes);
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** One-shot - zamyka tunel RFB i zwalnia zasoby po stronie backendu. */
  vncTunnelCloseRequest(correlationId, { tunnelId }, sequence = 1) {
    assertReady();
    const body = requests.encodeVncTunnelCloseRequest(String(tunnelId));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** One-shot - capture screenshot (PNG) or DOM (HTML) from the bot's Chromium page. */
  browserCaptureRequest(correlationId, { sessionId, kind, fullPage = false }, sequence = 1) {
    assertReady();
    const body = requests.encodeBrowserCaptureRequest(Number(sessionId), String(kind), !!fullPage);
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  meetingSessionStartRequest(correlationId, { meetingUrl, title, platform, botName, sttAlias, ttsAlias, llmAlias }, sequence = 1) {
    assertReady();
    const body = requests.encodeMeetingSessionStartRequest(
      meetingUrl ?? '',
      title ?? '',
      platform ?? 'teams',
      botName ?? '',
      sttAlias ?? '',
      ttsAlias ?? '',
      llmAlias ?? '',
    );
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  meetingSessionLeaveRequest(correlationId, { sessionId }, sequence = 1) {
    assertReady();
    const body = requests.encodeMeetingSessionLeaveRequest(Number(sessionId));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  meetingSessionListRequest(correlationId, { onlyMine } = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeMeetingSessionListRequest(!!onlyMine);
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  meetingSessionDetailRequest(correlationId, { sessionId, includeTranscripts }, sequence = 1) {
    assertReady();
    const body = requests.encodeMeetingSessionDetailRequest(Number(sessionId), !!includeTranscripts);
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  meetingTranscriptsListRequest(correlationId, { sessionId, sinceMs = 0 }, sequence = 1) {
    assertReady();
    const body = requests.encodeMeetingTranscriptsListRequest(Number(sessionId), Number(sinceMs));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  meetingActiveSessionRequest(correlationId, _args, sequence = 1) {
    assertReady();
    const body = requests.encodeMeetingActiveSessionRequest();
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  meetingSettingsGetRequest(correlationId, _args, sequence = 1) {
    assertReady();
    const body = requests.encodeMeetingSettingsGetRequest();
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** settings: Record<string,string> or Array<[key,value]> */
  meetingSettingsUpdateRequest(correlationId, { settings }, sequence = 1) {
    assertReady();
    const pairs = Array.isArray(settings) ? settings : Object.entries(settings ?? {});
    const body = requests.encodeMeetingSettingsUpdateRequest(pairs);
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MeetingSummariesListRequest { meeting_key, limit? } - lista najnowszych podsumowan. */
  meetingSummariesListRequest(correlationId, { meetingKey, limit } = {}, sequence = 1) {
    assertReady();
    const lim = limit == null ? undefined : Number(limit);
    const body = requests.encodeMeetingSummariesListRequest(String(meetingKey ?? ''), lim);
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MeetingActionItemsListRequest { meeting_key, status_filter? } */
  meetingActionItemsListRequest(correlationId, { meetingKey, statusFilter } = {}, sequence = 1) {
    assertReady();
    const sf = statusFilter == null || statusFilter === '' ? undefined : String(statusFilter);
    const body = requests.encodeMeetingActionItemsListRequest(String(meetingKey ?? ''), sf);
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MeetingActionItemStatusUpdateRequest { item_id, status } */
  meetingActionItemStatusUpdateRequest(correlationId, { itemId, status } = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeMeetingActionItemStatusUpdateRequest(Number(itemId), String(status ?? ''));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MeetingTranscriptExportRequest { meeting_key } - zwraca plain text w polu content. */
  meetingTranscriptExportRequest(correlationId, { meetingKey } = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeMeetingTranscriptExportRequest(String(meetingKey ?? ''));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  // -------------------------------------------------------------------------
  // Registries
  // -------------------------------------------------------------------------

  /** MessageBody::RegistryListRequest (unit). */
  registryListRequest(correlationId, sequence = 1) {
    assertReady();
    const body = requests.encodeRegistryListRequest();
    return _wasm.encodeEnvelopeDirect(
      BigInt(correlationId),
      BigInt(sequence),
      _messageKind.META_HEARTBEAT,
      body,
    );
  },

  // -------------------------------------------------------------------------
  // Rules screen (STT corrections, TTS reading rules, PII masking)
  // -------------------------------------------------------------------------

  /** RulesBody::ListRequest - every rule of the three sets. */
  rulesListRequest(correlationId, _payload = {}, sequence = 1) {
    assertReady();
    return bodyFrame(correlationId, sequence, requests.encodeRulesListRequest());
  },

  /** RulesBody::SaveRequest - `set` is Stt | Tts | Pii, `rule` in wire (snake_case) form; empty id creates. */
  rulesSaveRequest(correlationId, { set, rule }, sequence = 1) {
    assertReady();
    return bodyFrame(correlationId, sequence, requests.encodeRulesSaveRequest(set, rule));
  },

  /** RulesBody::DeleteRequest */
  rulesDeleteRequest(correlationId, { set, id }, sequence = 1) {
    assertReady();
    return bodyFrame(correlationId, sequence, requests.encodeRulesDeleteRequest(set, String(id)));
  },

  /** RulesBody::PreviewRequest - rewrites `text` with the active rules, `draft` (wire form) in place of its stored rule. */
  rulesPreviewRequest(correlationId, { set, text, language = null, draft = null }, sequence = 1) {
    assertReady();
    return bodyFrame(correlationId, sequence, requests.encodeRulesPreviewRequest(set, text, language, draft));
  },

  /** RulesBody::SttTestRequest - raw transcription of `audio` beside the corrected one. */
  rulesSttTestRequest(correlationId, { audio, filename = 'audio.wav', model, language = null }, sequence = 1) {
    assertReady();
    return bodyFrame(correlationId, sequence, requests.encodeRulesSttTestRequest(audio, filename, model, language));
  },

  /** RulesBody::SpeakRequest - synthesizes `text` with the reading rules applied. */
  rulesSpeakRequest(correlationId, { text, model, voice = '' }, sequence = 1) {
    assertReady();
    return bodyFrame(correlationId, sequence, requests.encodeRulesSpeakRequest(text, model, voice));
  },

  // -------------------------------------------------------------------------
  // Documents screen (purposes, templates, brand kit, generated files)
  // -------------------------------------------------------------------------

  /** DocumentsBody::PurposesListRequest - Purposes (all for an admin, usable ones for a user) and groups. */
  documentsPurposesListRequest(correlationId, _payload = {}, sequence = 1) {
    assertReady();
    return bodyFrame(correlationId, sequence, requests.encodeDocumentsPurposesListRequest());
  },

  /** DocumentsBody::PurposeSaveRequest - `purpose` in wire (snake_case) form; empty id creates. */
  documentsPurposeSaveRequest(correlationId, { purpose }, sequence = 1) {
    assertReady();
    return bodyFrame(correlationId, sequence, requests.encodeDocumentsPurposeSaveRequest(purpose));
  },

  /** DocumentsBody::PurposeDeleteRequest - Deletes a purpose and its templates. */
  documentsPurposeDeleteRequest(correlationId, { id }, sequence = 1) {
    assertReady();
    return bodyFrame(correlationId, sequence, requests.encodeDocumentsPurposeDeleteRequest(String(id)));
  },

  /** DocumentsBody::TemplatesListRequest - Every template version of a purpose. */
  documentsTemplatesListRequest(correlationId, { purposeId }, sequence = 1) {
    assertReady();
    return bodyFrame(correlationId, sequence, requests.encodeDocumentsTemplatesListRequest(String(purposeId)));
  },

  /** DocumentsBody::UploadChunkRequest - One chunk (Uint8Array) of a staged upload. */
  documentsUploadChunkRequest(correlationId, { uploadId, seq, totalChunks, bytes }, sequence = 1) {
    assertReady();
    return bodyFrame(correlationId, sequence, requests.encodeDocumentsUploadChunkRequest(uploadId, seq, totalChunks, bytes));
  },

  /** DocumentsBody::UploadDiscardRequest - Forgets a staged upload nobody is going to use. */
  documentsUploadDiscardRequest(correlationId, { uploadId }, sequence = 1) {
    assertReady();
    return bodyFrame(correlationId, sequence, requests.encodeDocumentsUploadDiscardRequest(uploadId));
  },

  /** DocumentsBody::TemplateCommitRequest - Stores a completed upload as a new template version. */
  documentsTemplateCommitRequest(correlationId, { uploadId, purposeId, format, fileName }, sequence = 1) {
    assertReady();
    return bodyFrame(correlationId, sequence, requests.encodeDocumentsTemplateCommitRequest(uploadId, purposeId, format, fileName));
  },

  /** DocumentsBody::TemplateInspectRequest - Compatibility report of a stored template. */
  documentsTemplateInspectRequest(correlationId, { templateId }, sequence = 1) {
    assertReady();
    return bodyFrame(correlationId, sequence, requests.encodeDocumentsTemplateInspectRequest(String(templateId)));
  },

  /** DocumentsBody::TemplateLayoutSaveRequest - PPTX role -> layout part map. */
  documentsTemplateLayoutSaveRequest(correlationId, { templateId, layoutMap }, sequence = 1) {
    assertReady();
    return bodyFrame(correlationId, sequence, requests.encodeDocumentsTemplateLayoutSaveRequest(String(templateId), layoutMap));
  },

  /** DocumentsBody::TemplateDeleteRequest - Removes one template version. */
  documentsTemplateDeleteRequest(correlationId, { templateId }, sequence = 1) {
    assertReady();
    return bodyFrame(correlationId, sequence, requests.encodeDocumentsTemplateDeleteRequest(String(templateId)));
  },

  /** DocumentsBody::BrandAssetCommitRequest - Stores a completed upload as a font or logo (`kind` Font | Logo). */
  documentsBrandAssetCommitRequest(correlationId, { uploadId, kind, fileName }, sequence = 1) {
    assertReady();
    return bodyFrame(correlationId, sequence, requests.encodeDocumentsBrandAssetCommitRequest(uploadId, kind, fileName));
  },

  /** DocumentsBody::BrandKitGetRequest - The organization's brand kit. */
  documentsBrandKitGetRequest(correlationId, _payload = {}, sequence = 1) {
    assertReady();
    return bodyFrame(correlationId, sequence, requests.encodeDocumentsBrandKitGetRequest());
  },

  /** DocumentsBody::BrandKitSaveRequest - `kit` in wire (snake_case) form; the reply lists issues, empty = saved. */
  documentsBrandKitSaveRequest(correlationId, { kit }, sequence = 1) {
    assertReady();
    return bodyFrame(correlationId, sequence, requests.encodeDocumentsBrandKitSaveRequest(kit));
  },

  /** DocumentsBody::BrandPreviewRequest - PNG of the first page of a sample PDF in `kit` (may be unsaved). */
  documentsBrandPreviewRequest(correlationId, { kit, purposeId = null }, sequence = 1) {
    assertReady();
    return bodyFrame(correlationId, sequence, requests.encodeDocumentsBrandPreviewRequest(kit, purposeId));
  },

  /** DocumentsBody::SampleRequest - Generates the sample document of a purpose in `format`. */
  documentsSampleRequest(correlationId, { purposeId, format }, sequence = 1) {
    assertReady();
    return bodyFrame(correlationId, sequence, requests.encodeDocumentsSampleRequest(String(purposeId), format));
  },

  /** DocumentsBody::GeneratedListRequest - History of generated files; `all` = everyone's (admin). */
  documentsGeneratedListRequest(correlationId, { all = false, offset = 0, limit = 50 }, sequence = 1) {
    assertReady();
    return bodyFrame(correlationId, sequence, requests.encodeDocumentsGeneratedListRequest(!!all, offset, limit));
  },

  /** DocumentsBody::GeneratedReadRequest - A byte range (max 512 KiB) of a generated file. */
  documentsGeneratedReadRequest(correlationId, { id, offset = 0, length = 524288 }, sequence = 1) {
    assertReady();
    return bodyFrame(correlationId, sequence, requests.encodeDocumentsGeneratedReadRequest(String(id), offset, length));
  },

  /** DocumentsBody::GeneratedDeleteRequest - Deletes a generated file. */
  documentsGeneratedDeleteRequest(correlationId, { id }, sequence = 1) {
    assertReady();
    return bodyFrame(correlationId, sequence, requests.encodeDocumentsGeneratedDeleteRequest(String(id)));
  },

  /**
   * MessageBody::VisionBody(InferRequest). Dwa formaty obrazka:
   *   - encoded JPEG/PNG/WEBP: podajesz tylko `image` (Uint8Array), bez width/height.
   *   - raw RGB row-major: podajesz `image` + `width` + `height`.
   *
   * @param {string} correlationId
   * @param {{ serviceName: string, image: Uint8Array, width?: number, height?: number }} args
   * @param {number} sequence
   */
  visionInferRequest(correlationId, { serviceName, image, width, height }, sequence = 1) {
    assertReady();
    const body = requests.encodeVisionInferRequest(
      serviceName,
      image,
      typeof width === 'number' ? width : undefined,
      typeof height === 'number' ? height : undefined,
    );
    return _wasm.encodeEnvelopeDirect(
      BigInt(correlationId),
      BigInt(sequence),
      _messageKind.META_HEARTBEAT,
      body,
    );
  },

  /**
   * MessageBody::RerankBody(Request). Natywny rerank (Tier 1) - odpowiednik
   * REST /v1/rerank. `topN` opcjonalne (pomiń = wszystkie dokumenty).
   *
   * @param {string} correlationId
   * @param {{ model: string, query: string, documents: string[], topN?: number, returnDocuments?: boolean }} args
   * @param {number} sequence
   */
  rerankRequest(correlationId, { model, query, documents, topN, returnDocuments }, sequence = 1) {
    assertReady();
    const body = requests.encodeRerankRequest(
      model,
      query,
      documents,
      typeof topN === 'number' ? topN : undefined,
      returnDocuments === true,
    );
    return _wasm.encodeEnvelopeDirect(
      BigInt(correlationId),
      BigInt(sequence),
      _messageKind.META_HEARTBEAT,
      body,
    );
  },

  // -------------------------------------------------------------------------
  // Settings
  // -------------------------------------------------------------------------

  /** MessageBody::SettingsListRequest (unit). */
  settingsListRequest(correlationId, sequence = 1) {
    assertReady();
    const body = requests.encodeSettingsListRequest();
    return _wasm.encodeEnvelopeDirect(
      BigInt(correlationId),
      BigInt(sequence),
      _messageKind.META_HEARTBEAT,
      body,
    );
  },

  /**
   * MessageBody::SettingsUpdateRequest { entries: [{key, value, isSecret}] }
   * Przekazywane jako trzy rownolegle tablice do WASM (no serde-wasm-bindgen).
   */
  settingsUpdateRequest(correlationId, { entries }, sequence = 1) {
    assertReady();
    const keys = entries.map((e) => String(e.key));
    const values = entries.map((e) => String(e.value));
    const isSecrets = new Uint8Array(entries.map((e) => (e.isSecret ? 1 : 0)));
    const body = requests.encodeSettingsUpdateBatch(keys, values, isSecrets);
    return _wasm.encodeEnvelopeDirect(
      BigInt(correlationId),
      BigInt(sequence),
      _messageKind.META_HEARTBEAT,
      body,
    );
  },

  // -------------------------------------------------------------------------
  // Storage admin (Ustawienia → Magazyn danych)
  // -------------------------------------------------------------------------

  /** MessageBody::StorageAdminBody(OverviewRequest) - unit. */
  storageOverviewRequest(correlationId, sequence = 1) {
    assertReady();
    const body = requests.encodeStorageOverviewRequest();
    return _wasm.encodeEnvelopeDirect(
      BigInt(correlationId),
      BigInt(sequence),
      _messageKind.META_HEARTBEAT,
      body,
    );
  },

  /** MessageBody::StorageAdminBody(BrowseRequest { path }). */
  storageBrowseRequest(correlationId, { path }, sequence = 1) {
    assertReady();
    const body = requests.encodeStorageBrowseRequest(String(path ?? ''));
    return _wasm.encodeEnvelopeDirect(
      BigInt(correlationId),
      BigInt(sequence),
      _messageKind.META_HEARTBEAT,
      body,
    );
  },

  /** MessageBody::StorageAdminBody(CreateDirRequest { parent, name }). */
  storageCreateDirRequest(correlationId, { parent, name }, sequence = 1) {
    assertReady();
    const body = requests.encodeStorageCreateDirRequest(String(parent), String(name));
    return _wasm.encodeEnvelopeDirect(
      BigInt(correlationId),
      BigInt(sequence),
      _messageKind.META_HEARTBEAT,
      body,
    );
  },

  /** MessageBody::StorageAdminBody(MigrateRequest { key, newPath, moveData }). */
  storageMigrateRequest(correlationId, { key, newPath, moveData }, sequence = 1) {
    assertReady();
    const body = requests.encodeStorageMigrateRequest(String(key), String(newPath), moveData === true);
    return _wasm.encodeEnvelopeDirect(
      BigInt(correlationId),
      BigInt(sequence),
      _messageKind.META_HEARTBEAT,
      body,
    );
  },

  // -------------------------------------------------------------------------
  governanceRequest(correlationId, { orgId, action, fields }, sequence = 1) {
    assertReady();
    const data = fields === undefined ? action : { [action]: camelToSnakePayload(fields) };
    const body = requests.encodeGovernanceRequest(orgId, data);
    return _wasm.encodeEnvelopeDirect(
      BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body,
    );
  },

  /** MessageBody::ExternalServiceBody(<action>Request { fields }) - the services flows may call. */
  externalServiceRequest(correlationId, { action, fields = {} }, sequence = 1) {
    assertReady();
    const body = requests.encodeExternalServiceRequest(action, camelToSnakePayload(fields));
    return _wasm.encodeEnvelopeDirect(
      BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body,
    );
  },

  eventsTreeRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeEventsTreeRequest(eventsFilter(payload), payload.parentRunId ?? null, payload.conversationRunId ?? null);
    return _wasm.encodeEnvelopeDirect(
      BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body,
    );
  },

  // Zdarzenia (Zarzadzanie -> Zdarzenia) - MessageBody::EventsBody
  // -------------------------------------------------------------------------

  /**
   * MessageBody::EventsBody(BrowseRequest) - a page of events across runs.
   *
   * The filter crosses into wasm as JSON in the wire's own snake_case, so the
   * `null`s below are load-bearing rather than cosmetic: `origins: null` is NO
   * origin constraint while `origins: []` matches nothing, and the server keeps
   * the two apart. `cursor` is echoed back from `next_cursor` of the previous
   * page, read through both spellings because that is how the decoder emits it.
   */
  eventsBrowseRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const filter = eventsFilter(payload);
    const body = requests.encodeEventsBrowseRequest(JSON.stringify(filter));
    return _wasm.encodeEnvelopeDirect(
      BigInt(correlationId),
      BigInt(sequence),
      _messageKind.META_HEARTBEAT,
      body,
    );
  },

  /** MessageBody::EventsBody(RunRequest { runId, afterSeq, limit }) - one run's timeline. */
  eventsRunRequest(correlationId, { runId, afterSeq, limit } = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeEventsRunRequest(
      String(runId ?? ''),
      Number(afterSeq ?? 0),
      Number(limit ?? 0),
    );
    return _wasm.encodeEnvelopeDirect(
      BigInt(correlationId),
      BigInt(sequence),
      _messageKind.META_HEARTBEAT,
      body,
    );
  },

  /** MessageBody::EventsBody(StepIoRequest { runId, seq }) - the content behind one step_io row. */
  eventsStepIoRequest(correlationId, { runId, seq } = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeEventsStepIoRequest(String(runId ?? ''), Number(seq ?? 0));
    return _wasm.encodeEnvelopeDirect(
      BigInt(correlationId),
      BigInt(sequence),
      _messageKind.META_HEARTBEAT,
      body,
    );
  },

  // -------------------------------------------------------------------------
  // TF→ONNX model conversion (deploy wizard step, ROADMAP Z11) -
  // MessageBody::ModelConversionBody
  // -------------------------------------------------------------------------

  /**
   * MessageBody::ModelConversionBody(StartRequest) - starts an async TF→ONNX
   * conversion for an existing `services` row (`serviceId`). `sourceFormat`
   * is 'tensorflow_savedmodel' | 'tensorflow_h5', `precision` is
   * 'fp32' | 'fp16'. `tolerance` is the max acceptable numeric drift the
   * converter's compatibility check measures against. `testInputPath` is an
   * OPTIONAL path to a real `.npy` sample input - omitted, the conversion may
   * still finish, but the wizard must show it as unvalidated (`validated:
   * false` on the status response), never a silent pass.
   */
  modelConversionStartRequest(
    correlationId,
    { serviceId, sourcePath, sourceFormat, precision, tolerance, testInputPath } = {},
    sequence = 1,
  ) {
    assertReady();
    const body = requests.encodeModelConversionStartRequest(
      Number(serviceId ?? 0),
      String(sourcePath ?? ''),
      String(sourceFormat ?? ''),
      String(precision ?? 'fp32'),
      Number(tolerance ?? 0),
      testInputPath ?? null,
    );
    return _wasm.encodeEnvelopeDirect(
      BigInt(correlationId),
      BigInt(sequence),
      _messageKind.META_HEARTBEAT,
      body,
    );
  },

  /** MessageBody::ModelConversionBody(StatusRequest { serviceId }) - polls the conversion state. */
  modelConversionStatusRequest(correlationId, { serviceId } = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeModelConversionStatusRequest(Number(serviceId ?? 0));
    return _wasm.encodeEnvelopeDirect(
      BigInt(correlationId),
      BigInt(sequence),
      _messageKind.META_HEARTBEAT,
      body,
    );
  },

  // -------------------------------------------------------------------------
  // Network (interfejsy hosta + konfiguracja bind/filter mesh)
  // -------------------------------------------------------------------------

  /** MessageBody::NetworkBody(NetworkPayload::ReqInterfacesList) - unit. */
  networkInterfacesListRequest(correlationId, sequence = 1) {
    assertReady();
    const body = requests.encodeNetworkInterfacesListRequest();
    return _wasm.encodeEnvelopeDirect(
      BigInt(correlationId),
      BigInt(sequence),
      _messageKind.META_HEARTBEAT,
      body,
    );
  },

  /** MessageBody::NetworkBody(NetworkPayload::ReqConfigGet) - unit. */
  networkConfigGetRequest(correlationId, sequence = 1) {
    assertReady();
    const body = requests.encodeNetworkConfigGetRequest();
    return _wasm.encodeEnvelopeDirect(
      BigInt(correlationId),
      BigInt(sequence),
      _messageKind.META_HEARTBEAT,
      body,
    );
  },

  /** MessageBody::NetworkBody(NetworkPayload::ReqRelayStatus) - unit. */
  networkRelayStatusRequest(correlationId, sequence = 1) {
    assertReady();
    const body = requests.encodeNetworkRelayStatusRequest();
    return _wasm.encodeEnvelopeDirect(
      BigInt(correlationId),
      BigInt(sequence),
      _messageKind.META_HEARTBEAT,
      body,
    );
  },

  /**
   * MessageBody::NetworkBody(NetworkPayload::ReqConfigUpdate(NetworkConfig)).
   * `payload` akceptuje pola w camelCase lub snake_case (alias), co upraszcza
   * integracje z istniejacym kodem GUI.
   */
  networkConfigUpdateRequest(correlationId, payload, sequence = 1) {
    assertReady();
    const bindMode = String(payload.bindMode ?? payload.bind_mode ?? 'auto');
    const bindIpv4 = String(payload.bindIpv4 ?? payload.bind_ipv4 ?? '');
    const hideDocker = !!(payload.hideDocker ?? payload.hide_docker);
    const hideLinkLocal = !!(payload.hideLinkLocal ?? payload.hide_link_local);
    const hideLoopback = !!(payload.hideLoopback ?? payload.hide_loopback);
    const hideCgnat = !!(payload.hideCgnat ?? payload.hide_cgnat);
    const preferSameSubnet = !!(payload.preferSameSubnet ?? payload.prefer_same_subnet);
    const irohRelayUrl = String(payload.irohRelayUrl ?? payload.iroh_relay_url ?? '');
    const excludedRaw = payload.excludedInterfaces ?? payload.excluded_interfaces ?? [];
    const excludedInterfaces = Array.isArray(excludedRaw) ? excludedRaw.map(String) : [];
    const body = requests.encodeNetworkConfigUpdateRequest(
      bindMode,
      bindIpv4,
      hideDocker,
      hideLinkLocal,
      hideLoopback,
      hideCgnat,
      preferSameSubnet,
      irohRelayUrl,
      excludedInterfaces,
    );
    return _wasm.encodeEnvelopeDirect(
      BigInt(correlationId),
      BigInt(sequence),
      _messageKind.META_HEARTBEAT,
      body,
    );
  },

  // -------------------------------------------------------------------------
  // Multi-source profiling - ProfilingPayload w MessageBody::ProfilingBody.
  // `scope` musi byc obiektem zgodnym z ProfileScope:
  //   { sources: u32, gpuTargets: 'all'|'none'|{indices:[..]}|{byVendor:'nvidia'},
  //     cpuSamplingHz: u32, target: 'system_wide'|'own_process'|{pid:u32},
  //     durationSeconds: u32, label: string }
  // -------------------------------------------------------------------------

  /** MessageBody::ProfilingBody(ProfilingPayload::StartRequest). */
  profilingStartRequest(
    correlationId,
    { nodeId, scope, label, elevationPassword, restartService },
    sequence = 1,
  ) {
    assertReady();
    const body = requests.encodeProfilingStartRequest(
      String(nodeId),
      scope,
      String(label ?? ''),
      elevationPassword == null ? undefined : String(elevationPassword),
      restartService == null ? null : Number(restartService),
    );
    return _wasm.encodeEnvelopeDirect(
      BigInt(correlationId),
      BigInt(sequence),
      _messageKind.META_HEARTBEAT,
      body,
    );
  },

  /** ProfilingPayload::InstallRequest: programs by their ids; the password is used once, never logged. */
  profilingInstallRequest(correlationId, { nodeId, programs, elevationPassword }, sequence = 1) {
    assertReady();
    const body = requests.encodeProfilingInstallRequest(String(nodeId ?? ''), programs.map(String), String(elevationPassword ?? ''));
    return _wasm.encodeEnvelopeDirect(
      BigInt(correlationId),
      BigInt(sequence),
      _messageKind.META_HEARTBEAT,
      body,
    );
  },

  /** MessageBody::ProfilingBody(ProfilingPayload::StopRequest). */
  profilingStopRequest(correlationId, { nodeId, sessionId }, sequence = 1) {
    assertReady();
    const body = requests.encodeProfilingStopRequest(String(nodeId), String(sessionId));
    return _wasm.encodeEnvelopeDirect(
      BigInt(correlationId),
      BigInt(sequence),
      _messageKind.META_HEARTBEAT,
      body,
    );
  },

  /** MessageBody::ProfilingBody(ProfilingPayload::SessionsRequest). */
  profilingSessionsRequest(correlationId, { nodeId }, sequence = 1) {
    assertReady();
    const body = requests.encodeProfilingSessionsRequest(String(nodeId));
    return _wasm.encodeEnvelopeDirect(
      BigInt(correlationId),
      BigInt(sequence),
      _messageKind.META_HEARTBEAT,
      body,
    );
  },

  /** MessageBody::ProfilingBody(ProfilingPayload::ReportRequest). */
  profilingReportRequest(correlationId, { nodeId, sessionId }, sequence = 1) {
    assertReady();
    const body = requests.encodeProfilingReportRequest(String(nodeId), String(sessionId));
    return _wasm.encodeEnvelopeDirect(
      BigInt(correlationId),
      BigInt(sequence),
      _messageKind.META_HEARTBEAT,
      body,
    );
  },

  /** MessageBody::ProfilingBody(ProfilingPayload::DeleteRequest). */
  profilingDeleteRequest(correlationId, { nodeId, sessionId }, sequence = 1) {
    assertReady();
    const body = requests.encodeProfilingDeleteRequest(String(nodeId), String(sessionId));
    return _wasm.encodeEnvelopeDirect(
      BigInt(correlationId),
      BigInt(sequence),
      _messageKind.META_HEARTBEAT,
      body,
    );
  },

  /** MessageBody::ProfilingBody(ProfilingPayload::DownloadRequest). */
  profilingDownloadRequest(correlationId, { nodeId, sessionId }, sequence = 1) {
    assertReady();
    const body = requests.encodeProfilingDownloadRequest(String(nodeId), String(sessionId));
    return _wasm.encodeEnvelopeDirect(
      BigInt(correlationId),
      BigInt(sequence),
      _messageKind.META_HEARTBEAT,
      body,
    );
  },

  /** MessageBody::ProfilingBody(ProfilingPayload::ActiveInfoRequest). */
  profilingActiveInfoRequest(correlationId, { nodeId }, sequence = 1) {
    assertReady();
    const body = requests.encodeProfilingActiveInfoRequest(String(nodeId));
    return _wasm.encodeEnvelopeDirect(
      BigInt(correlationId),
      BigInt(sequence),
      _messageKind.META_HEARTBEAT,
      body,
    );
  },

  /** ProfilingPayload::ValidateSudoRequest - sudo password (used once, never logged). */
  profilingValidateSudoRequest(correlationId, { nodeId, password }, sequence = 1) {
    assertReady();
    const body = requests.encodeProfilingValidateSudoRequest(
      String(nodeId ?? ''),
      String(password ?? ''),
    );
    return _wasm.encodeEnvelopeDirect(
      BigInt(correlationId),
      BigInt(sequence),
      _messageKind.META_HEARTBEAT,
      body,
    );
  },

  /** ProfilingPayload::CollectorsStatusRequest - list collectors + binary paths. */
  profilingCollectorsStatusRequest(correlationId, { nodeId }, sequence = 1) {
    assertReady();
    const body = requests.encodeProfilingCollectorsStatusRequest(String(nodeId ?? ''));
    return _wasm.encodeEnvelopeDirect(
      BigInt(correlationId),
      BigInt(sequence),
      _messageKind.META_HEARTBEAT,
      body,
    );
  },

  // -------------------------------------------------------------------------
  // SSO / TLS / NGC (FAZA 4)
  // -------------------------------------------------------------------------

  /** MessageBody::SsoProvidersListRequest (unit). */
  ssoProvidersListRequest(correlationId, sequence = 1) {
    assertReady();
    const body = requests.encodeSsoProvidersListRequest();
    return _wasm.encodeEnvelopeDirect(
      BigInt(correlationId),
      BigInt(sequence),
      _messageKind.META_HEARTBEAT,
      body,
    );
  },

  /** MessageBody::SsoProviderCreateRequest - pelne dane providera. */
  ssoProviderCreateRequest(correlationId, payload, sequence = 1) {
    assertReady();
    const body = requests.encodeSsoProviderCreateRequest(
      String(payload.name ?? ''),
      String(payload.providerType ?? ''),
      String(payload.clientId ?? ''),
      String(payload.clientSecret ?? ''),
      String(payload.discoveryUrl ?? ''),
      !!payload.autoCreateUsers,
      payload.defaultGroupId == null ? undefined : String(payload.defaultGroupId),
    );
    return _wasm.encodeEnvelopeDirect(
      BigInt(correlationId),
      BigInt(sequence),
      _messageKind.META_HEARTBEAT,
      body,
    );
  },

  /** MessageBody::SsoProviderDeleteRequest { id }. */
  ssoProviderDeleteRequest(correlationId, payload, sequence = 1) {
    assertReady();
    const body = requests.encodeSsoProviderDeleteRequest(Number(payload.id));
    return _wasm.encodeEnvelopeDirect(
      BigInt(correlationId),
      BigInt(sequence),
      _messageKind.META_HEARTBEAT,
      body,
    );
  },

  /** MessageBody::TlsStatusRequest (unit). */
  tlsStatusRequest(correlationId, sequence = 1) {
    assertReady();
    const body = requests.encodeTlsStatusRequest();
    return _wasm.encodeEnvelopeDirect(
      BigInt(correlationId),
      BigInt(sequence),
      _messageKind.META_HEARTBEAT,
      body,
    );
  },

  /** MessageBody::TlsCertificateSetRequest { certPem, keyPem }. */
  tlsCertificateSetRequest(correlationId, payload, sequence = 1) {
    assertReady();
    const body = requests.encodeTlsCertificateSetRequest(String(payload.certPem), String(payload.keyPem));
    return _wasm.encodeEnvelopeDirect(
      BigInt(correlationId),
      BigInt(sequence),
      _messageKind.META_HEARTBEAT,
      body,
    );
  },

  /** MessageBody::TlsCertificateResetRequest (unit). */
  tlsCertificateResetRequest(correlationId, sequence = 1) {
    assertReady();
    const body = requests.encodeTlsCertificateResetRequest();
    return _wasm.encodeEnvelopeDirect(
      BigInt(correlationId),
      BigInt(sequence),
      _messageKind.META_HEARTBEAT,
      body,
    );
  },

  /** MessageBody::NgcStatusRequest (unit). */
  ngcStatusRequest(correlationId, sequence = 1) {
    assertReady();
    const body = requests.encodeNgcStatusRequest();
    return _wasm.encodeEnvelopeDirect(
      BigInt(correlationId),
      BigInt(sequence),
      _messageKind.META_HEARTBEAT,
      body,
    );
  },

  // -------------------------------------------------------------------------
  // Katalog: NIM + manifest deploy (FAZA 5)
  // -------------------------------------------------------------------------

  /** MessageBody::NimCatalogListRequest (unit). */
  nimCatalogListRequest(correlationId, sequence = 1) {
    assertReady();
    const body = requests.encodeNimCatalogListRequest();
    return _wasm.encodeEnvelopeDirect(
      BigInt(correlationId),
      BigInt(sequence),
      _messageKind.META_HEARTBEAT,
      body,
    );
  },

  /**
   * MessageBody::ServiceManifestDeployRequest { engineId, deployMethod, nodeId, configJson }.
   * `configJson` jest stringify'owanym JSON-em z wizarda (model preset, port itp.).
   */
  serviceManifestDeployRequest(correlationId, payload, sequence = 1) {
    assertReady();
    const body = requests.encodeServiceManifestDeployRequest(
      String(payload.engineId ?? ''),
      String(payload.deployMethod ?? ''),
      String(payload.nodeId ?? ''),
      String(payload.configJson ?? ''),
    );
    return _wasm.encodeEnvelopeDirect(
      BigInt(correlationId),
      BigInt(sequence),
      _messageKind.META_HEARTBEAT,
      body,
    );
  },

  /** MessageBody::AddonsListRequest (unit) - lista zainstalowanych addonow. */
  addonsListRequest(correlationId, sequence = 1) {
    assertReady();
    const body = requests.encodeAddonsListRequest();
    return _wasm.encodeEnvelopeDirect(
      BigInt(correlationId),
      BigInt(sequence),
      _messageKind.META_HEARTBEAT,
      body,
    );
  },

  /** MessageBody::AddonUiBody(ReqAppsList) - zunifikowana, serwerowo
   *  przefiltrowana lista aplikacji (native + WASM) dla launchera i sidebara. */
  appsListRequest(correlationId, sequence = 1) {
    assertReady();
    const body = requests.encodeAppsListRequest();
    return _wasm.encodeEnvelopeDirect(
      BigInt(correlationId),
      BigInt(sequence),
      _messageKind.META_HEARTBEAT,
      body,
    );
  },

  /** MessageBody::AddonInstanceBody(ReqCatalogList) - lista pakietow w katalogu. */
  addonCatalogListRequest(correlationId, sequence = 1) {
    assertReady();
    const body = requests.encodeAddonCatalogListRequest();
    return _wasm.encodeEnvelopeDirect(
      BigInt(correlationId),
      BigInt(sequence),
      _messageKind.META_HEARTBEAT,
      body,
    );
  },

  /** MessageBody::AddonInstanceBody(ReqInstall) - instalacja instancji z katalogu. */
  addonInstanceInstallRequest(
    correlationId,
    { packageId, version, displayName, config = [] },
    sequence = 1,
  ) {
    assertReady();
    const body = requests.encodeAddonInstanceInstallRequest(packageId, version, displayName, config);
    return _wasm.encodeEnvelopeDirect(
      BigInt(correlationId),
      BigInt(sequence),
      _messageKind.META_HEARTBEAT,
      body,
    );
  },

  /** MessageBody::AddonInstanceBody(ReqDuplicate) - duplikacja instancji. */
  addonInstanceDuplicateRequest(
    correlationId,
    { sourceAddonId, newDisplayName },
    sequence = 1,
  ) {
    assertReady();
    const body = requests.encodeAddonInstanceDuplicateRequest(sourceAddonId, newDisplayName);
    return _wasm.encodeEnvelopeDirect(
      BigInt(correlationId),
      BigInt(sequence),
      _messageKind.META_HEARTBEAT,
      body,
    );
  },

  /** MessageBody::AddonInstanceBody(ReqInstallStep) - one app step of an installed
   *  instance; `values` is an Array<[fieldId, value]>. */
  addonInstanceInstallStepRequest(
    correlationId,
    { addonId, stepId, values = [] },
    sequence = 1,
  ) {
    assertReady();
    const body = requests.encodeAddonInstanceInstallStepRequest(addonId, stepId, values);
    return _wasm.encodeEnvelopeDirect(
      BigInt(correlationId),
      BigInt(sequence),
      _messageKind.META_HEARTBEAT,
      body,
    );
  },

  /** MessageBody::AddonInstanceBody(ReqVersions) - wersje dostepne dla instancji. */
  addonInstanceVersionsRequest(correlationId, { addonId }, sequence = 1) {
    assertReady();
    const body = requests.encodeAddonInstanceVersionsRequest(addonId);
    return _wasm.encodeEnvelopeDirect(
      BigInt(correlationId),
      BigInt(sequence),
      _messageKind.META_HEARTBEAT,
      body,
    );
  },

  /** MessageBody::AddonInstanceBody(ReqUpdate) - hot-update instancji do wersji. */
  addonInstanceUpdateRequest(correlationId, { addonId, targetVersion }, sequence = 1) {
    assertReady();
    const body = requests.encodeAddonInstanceUpdateRequest(addonId, targetVersion);
    return _wasm.encodeEnvelopeDirect(
      BigInt(correlationId),
      BigInt(sequence),
      _messageKind.META_HEARTBEAT,
      body,
    );
  },

  /** MessageBody::AddonStorageBody(StatsRequest) - statystyki storage addona. */
  addonStorageStatsRequest(correlationId, { addonId }, sequence = 1) {
    assertReady();
    const body = requests.encodeAddonStorageStatsRequest(addonId);
    return _wasm.encodeEnvelopeDirect(
      BigInt(correlationId),
      BigInt(sequence),
      _messageKind.META_HEARTBEAT,
      body,
    );
  },

  /** MessageBody::AddonVectorBody(GetConfigRequest) - config vector backendu. */
  addonVectorGetConfigRequest(correlationId, { addonId }, sequence = 1) {
    assertReady();
    const body = requests.encodeAddonVectorGetConfigRequest(addonId);
    return _wasm.encodeEnvelopeDirect(
      BigInt(correlationId),
      BigInt(sequence),
      _messageKind.META_HEARTBEAT,
      body,
    );
  },

  /** MessageBody::AddonVectorBody(SetConfigRequest) - zapis config vector backendu. */
  addonVectorSetConfigRequest(
    correlationId,
    {
      addonId,
      backend,
      milvusSource,
      serviceNodeId,
      serviceId,
      manualUri,
      collectionOverride,
      milvusUser,
      milvusPassword,
    },
    sequence = 1,
  ) {
    assertReady();
    const body = requests.encodeAddonVectorSetConfigRequest(
      addonId,
      backend,
      milvusSource ?? undefined,
      serviceNodeId ?? undefined,
      serviceId ?? undefined,
      manualUri ?? undefined,
      collectionOverride ?? undefined,
      milvusUser ?? undefined,
      milvusPassword ?? undefined,
    );
    return _wasm.encodeEnvelopeDirect(
      BigInt(correlationId),
      BigInt(sequence),
      _messageKind.META_HEARTBEAT,
      body,
    );
  },


  /** MessageBody::UsersListRequest (unit, Admin) - lista uzytkownikow. */
  usersListRequest(correlationId, sequence = 1) {
    assertReady();
    const body = requests.encodeUsersListRequest();
    return _wasm.encodeEnvelopeDirect(
      BigInt(correlationId),
      BigInt(sequence),
      _messageKind.META_HEARTBEAT,
      body,
    );
  },

  /**
   * MessageBody::AuditLogListRequest - Admin. Lista logow audytowych z
   * filtrami + paginacja. Wszystkie pola filter sa optional.
   * payload: { person?, kind?, severity?, userId?, addonId?, action?, fromDate?, toDate?, search?, offset?, limit? }
   */
  auditLogListRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeAuditLogListRequest(
      payload,
      Number(payload.offset ?? 0),
      Number(payload.limit ?? 100) >>> 0,
    );
    return _wasm.encodeEnvelopeDirect(
      BigInt(correlationId),
      BigInt(sequence),
      _messageKind.META_HEARTBEAT,
      body,
    );
  },

  schedulerJobsListRequest(correlationId, sequence = 1) {
    assertReady();
    const body = requests.encodeSchedulerJobsListRequest();
    return _wasm.encodeEnvelopeDirect(
      BigInt(correlationId),
      BigInt(sequence),
      _messageKind.META_HEARTBEAT,
      body,
    );
  },

  schedulerActionsListRequest(correlationId, sequence = 1) {
    assertReady();
    const body = requests.encodeSchedulerActionsListRequest();
    return _wasm.encodeEnvelopeDirect(
      BigInt(correlationId),
      BigInt(sequence),
      _messageKind.META_HEARTBEAT,
      body,
    );
  },

  schedulerRunsListRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeSchedulerRunsListRequest(
      String(payload.jobId ?? payload.job_id ?? ''),
      Number(payload.limit ?? 20) >>> 0,
    );
    return _wasm.encodeEnvelopeDirect(
      BigInt(correlationId),
      BigInt(sequence),
      _messageKind.META_HEARTBEAT,
      body,
    );
  },

  schedulerJobUpsertRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeSchedulerJobUpsertRequest(
      typeof payload.jobJson === 'string' ? payload.jobJson : JSON.stringify(payload.job ?? payload),
    );
    return _wasm.encodeEnvelopeDirect(
      BigInt(correlationId),
      BigInt(sequence),
      _messageKind.META_HEARTBEAT,
      body,
    );
  },

  schedulerJobDeleteRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeSchedulerJobDeleteRequest(String(payload.jobId ?? payload.job_id ?? ''));
    return _wasm.encodeEnvelopeDirect(
      BigInt(correlationId),
      BigInt(sequence),
      _messageKind.META_HEARTBEAT,
      body,
    );
  },

  schedulerJobRunNowRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeSchedulerJobRunNowRequest(String(payload.jobId ?? payload.job_id ?? ''));
    return _wasm.encodeEnvelopeDirect(
      BigInt(correlationId),
      BigInt(sequence),
      _messageKind.META_HEARTBEAT,
      body,
    );
  },

  schedulerPreviewRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeSchedulerPreviewRequest({
      schedule_kind: payload.scheduleKind, schedule_expr: payload.scheduleExpr, timezone: payload.timezone,
    });
    return _wasm.encodeEnvelopeDirect(
      BigInt(correlationId),
      BigInt(sequence),
      _messageKind.META_HEARTBEAT,
      body,
    );
  },

  /** MessageBody::TokenUsageBody(UsageSummaryRequest) - agregat zuzycia tokenow. */
  tokenUsageSummaryRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeTokenUsageSummaryRequest(
      String(payload.period ?? 'daily'),
      String(payload.periodKey ?? payload.period_key ?? ''),
      String(payload.groupBy ?? payload.group_by ?? 'user'),
    );
    return _wasm.encodeEnvelopeDirect(
      BigInt(correlationId),
      BigInt(sequence),
      _messageKind.META_HEARTBEAT,
      body,
    );
  },

  /** MessageBody::TokenUsageBody(ListQuotasRequest) - lista limitow org. */
  tokenListQuotasRequest(correlationId, sequence = 1) {
    assertReady();
    const body = requests.encodeTokenListQuotasRequest();
    return _wasm.encodeEnvelopeDirect(
      BigInt(correlationId),
      BigInt(sequence),
      _messageKind.META_HEARTBEAT,
      body,
    );
  },

  /** MessageBody::TokenUsageBody(UpsertQuotaRequest) - utworz/aktualizuj limit. */
  tokenUpsertQuotaRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const quota = payload.quota ?? payload;
    const body = requests.encodeTokenUpsertQuotaRequest(
      quota.id ?? null,
      String(quota.scopeType ?? quota.scope_type ?? ''),
      quota.subjectId ?? quota.subject_id ?? null,
      quota.modelId ?? quota.model_id ?? null,
      String(quota.period ?? 'daily'),
      BigInt(quota.maxTotalTokens ?? quota.max_total_tokens ?? 0),
      Boolean(quota.isActive ?? quota.is_active ?? true),
    );
    return _wasm.encodeEnvelopeDirect(
      BigInt(correlationId),
      BigInt(sequence),
      _messageKind.META_HEARTBEAT,
      body,
    );
  },

  /** MessageBody::TokenUsageBody(DeleteQuotaRequest) - usun limit po id. */
  tokenDeleteQuotaRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeTokenDeleteQuotaRequest(String(payload.id ?? ''));
    return _wasm.encodeEnvelopeDirect(
      BigInt(correlationId),
      BigInt(sequence),
      _messageKind.META_HEARTBEAT,
      body,
    );
  },

  /** MessageBody::TokenUsageBody(CoordinatorStatusRequest) - status koordynatora. */
  tokenCoordinatorStatusRequest(correlationId, sequence = 1) {
    assertReady();
    const body = requests.encodeTokenCoordinatorStatusRequest();
    return _wasm.encodeEnvelopeDirect(
      BigInt(correlationId),
      BigInt(sequence),
      _messageKind.META_HEARTBEAT,
      body,
    );
  },

  /** MessageBody::ModelMetricsBody(SummaryRequest) - mesh-wide rollup agregacji. */
  modelMetricsSummaryRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const nz = (v) => {
      const s = v == null ? '' : String(v);
      return s === '' ? undefined : s;
    };
    const body = requests.encodeModelMetricsSummaryRequest(
      String(payload.period ?? 'daily'),
      String(payload.periodKey ?? payload.period_key ?? ''),
      String(payload.groupBy ?? payload.group_by ?? 'user'),
      nz(payload.filterModel ?? payload.filter_model ?? payload.model),
      nz(payload.filterNode ?? payload.filter_node ?? payload.node),
      nz(payload.filterService ?? payload.filter_service ?? payload.service),
      nz(payload.filterBackend ?? payload.filter_backend ?? payload.backend),
      nz(payload.filterModality ?? payload.filter_modality ?? payload.modality),
      nz(payload.filterUser ?? payload.filter_user),
      nz(payload.filterGroup ?? payload.filter_group),
      nz(payload.filterAccount ?? payload.filter_account),
    );
    return _wasm.encodeEnvelopeDirect(
      BigInt(correlationId),
      BigInt(sequence),
      _messageKind.META_HEARTBEAT,
      body,
    );
  },

  /** MessageBody::ModelMetricsBody(NodeServiceRequest) - przekrój węzeł×serwis. */
  modelMetricsNodeServiceRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeModelMetricsNodeServiceRequest(
      String(payload.period ?? 'daily'),
      String(payload.periodKey ?? payload.period_key ?? ''),
    );
    return _wasm.encodeEnvelopeDirect(
      BigInt(correlationId),
      BigInt(sequence),
      _messageKind.META_HEARTBEAT,
      body,
    );
  },

  /** MessageBody::ModelMetricsBody(PricingGet) - odczyt cennika per-model. */
  modelMetricsPricingGet(correlationId, sequence = 1) {
    assertReady();
    const body = requests.encodeModelMetricsPricingGet();
    return _wasm.encodeEnvelopeDirect(
      BigInt(correlationId),
      BigInt(sequence),
      _messageKind.META_HEARTBEAT,
      body,
    );
  },

  /** MessageBody::ModelMetricsBody(PricingSet) - zapis cennika jednego modelu. */
  modelMetricsPricingSet(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeModelMetricsPricingSet(
      String(payload.modelId ?? payload.model_id ?? ''),
      Number(payload.promptPer1k ?? payload.prompt_per_1k ?? 0),
      Number(payload.completionPer1k ?? payload.completion_per_1k ?? 0),
      Number(payload.audioPerMin ?? payload.audio_per_min ?? 0),
      Number(payload.imageEach ?? payload.image_each ?? 0),
      Number(payload.embeddingPer1k ?? payload.embedding_per_1k ?? 0),
    );
    return _wasm.encodeEnvelopeDirect(
      BigInt(correlationId),
      BigInt(sequence),
      _messageKind.META_HEARTBEAT,
      body,
    );
  },

  /** MessageBody::BenchmarkBody(ListRequest) - Benchmark Studio overview. */
  benchmarkListRequest(correlationId, sequence = 1) {
    assertReady();
    const body = requests.encodeBenchmarkListRequest();
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::BenchmarkBody(GetRequest) - full definition for the editor. payload: { id }. */
  benchmarkGetRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeBenchmarkGetRequest(String(payload.id ?? ''));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::BenchmarkBody(SaveRequest). payload: { id?, name, configJson, targets:[] }. */
  benchmarkSaveRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const id = payload.id == null || payload.id === '' ? undefined : String(payload.id);
    const targets = Array.isArray(payload.targets) ? payload.targets : [];
    const body = requests.encodeBenchmarkSaveRequest(
      id,
      String(payload.name ?? ''),
      String(payload.configJson ?? payload.config_json ?? '{}'),
      JSON.stringify(targets),
    );
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::BenchmarkBody(DeleteRequest). payload: { id }. */
  benchmarkDeleteRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeBenchmarkDeleteRequest(String(payload.id ?? ''));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::BenchmarkBody(StartRunRequest) - non-blocking, returns runId. payload: { benchmarkId }. */
  benchmarkStartRunRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeBenchmarkStartRunRequest(String(payload.benchmarkId ?? payload.benchmark_id ?? ''));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::BenchmarkBody(RunStatusRequest). payload: { runId }. */
  benchmarkRunStatusRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeBenchmarkRunStatusRequest(String(payload.runId ?? payload.run_id ?? ''));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::BenchmarkBody(RunResultsRequest). payload: { runId }. */
  benchmarkRunResultsRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeBenchmarkRunResultsRequest(String(payload.runId ?? payload.run_id ?? ''));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::BenchmarkBody(ListRunsRequest) - run history for one benchmark. payload: { benchmarkId }. */
  benchmarkListRunsRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeBenchmarkListRunsRequest(String(payload.benchmarkId ?? payload.benchmark_id ?? ''));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::BenchmarkBody(RecentRunsRequest) - newest runs across all benchmarks. */
  benchmarkRecentRunsRequest(correlationId, sequence = 1) {
    assertReady();
    const body = requests.encodeBenchmarkRecentRunsRequest();
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::BenchmarkBody(CancelRunRequest). payload: { runId }. */
  benchmarkCancelRunRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeBenchmarkCancelRunRequest(String(payload.runId ?? payload.run_id ?? ''));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** Subscribe - live run progress. payload: { runId }. Chunks = BenchmarkRunStreamChunk. */
  benchmarkRunStreamRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeBenchmarkRunStreamRequest(String(payload.runId ?? payload.run_id ?? ''));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  // ===========================================================================
  // TentaBus (SUM/tentabus/PLAN.md §6.2) - MessageBody::BusBody(BusEnvelope)
  //
  // W7 (SUM/tentabus/PLAN-APP-PLATFORM.md §3.1/§9i) wrapped every
  // `BusPayload` in a `BusEnvelope { instance_id, payload }` and every
  // `encodeBus*Request` wasm export below gained a LEADING `instance_id:
  // String` parameter. `payload.instanceId` is REQUIRED on every request in
  // this section - there is no "current instance" default once instances
  // exist (see `BusEnvelope`'s own doc, `tentaflow-protocol/src/bus.rs`), so
  // a caller that forgets it fails loudly here instead of the server
  // guessing which bus the request meant.
  // ===========================================================================

  /**
   * Reads and validates `payload.instanceId` (a `BusInstanceId`, e.g.
   * `tentabus-1a2b3c4d`) - shared by every `busXxxRequest` below.
   */
  _busInstanceId(payload) {
    const id = payload?.instanceId ?? payload?.instance_id;
    if (typeof id !== 'string' || id === '') {
      throw new Error('bus request requires a non-empty payload.instanceId');
    }
    return id;
  },

  /**
   * BusPayload::TopicListRequest - topic list with KPI-ready summaries (M01).
   * Response rows (`BusTopicSummaryWire`, decoded by `_wasm.decodeEnvelope`)
   * carry `durability`/`durabilityClass`/`durabilityExplicit` since v148
   * (`SUM/tentabus/KRYTYK-M1-R5.md` R5-1) - see `busTopicUpdateRequest`'s
   * doc for what each means; previously M01 had no durability information
   * per row at all. payload: { instanceId }.
   */
  busTopicListRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeBusTopicListRequest(encode._busInstanceId(payload));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /**
   * BusPayload::TopicCreateRequest. payload: { name, options: {...BusTopicOptionsWire} }
   * (the topic creator, `buildTopicCreateRequest` in
   * `modules/tentabus/topic-creator.js`, sends camelCase keys).
   * `camelToSnakePayload` turns every camelCase key (`durabilityClass`,
   * `retentionMs`, …) into the snake_case one
   * `serde_json::from_str::<BusTopicOptionsWire>` expects; an already-
   * snake_case key round-trips unchanged.
   *
   * `options.durability` accepts one more value on TOP of the concrete
   * policy strings ('os' | 'fsync_batch' | 'fsync_batch_full' |
   * 'fsync_interval:<ms>'): the sentinel string `'auto'` (v148). On
   * `busTopicCreateRequest` it is a no-op (nothing to clear yet, falls
   * back to `durability_class`, default 'standard'); see
   * `busTopicUpdateRequest`'s own doc for what it does there.
   */
  busTopicCreateRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeBusTopicCreateRequest(
      encode._busInstanceId(payload),
      String(payload.name ?? ''),
      JSON.stringify(camelToSnakePayload(payload.options ?? {})),
    );
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /**
   * BusPayload::TopicUpdateRequest. payload: { name, options: {...BusTopicOptionsWire} }.
   * Same `durabilityClass` -> `durability_class` (and any other camelCase key)
   * normalization as `busTopicCreateRequest` above.
   *
   * v148 durability update semantics (`SUM/tentabus/KRYTYK-M1-R5.md`
   * R5-1/R5-2/R5-7 - owner decision B follow-up):
   *   - `options.durability` set to a CONCRETE policy string ('os' |
   *     'fsync_batch' | 'fsync_batch_full' | 'fsync_interval:<ms>') is an
   *     EXPLICIT override: it wins outright and the topic's
   *     `durabilityExplicit` response field becomes `true`.
   *   - `options.durability_class` set ('standard' | 'critical') with NO
   *     `options.durability` in the SAME call switches the topic back to
   *     class-derived policy: the server resolves that class against the
   *     topic's own node environment and REPLACES the current policy -
   *     this is what actually fixes the "Critical -> Standard downgrade
   *     silently no-ops" bug (R5-2): sending only `durability_class` is
   *     the correct, sufficient way to change class, the advanced
   *     `durability` field must be left OUT of the request entirely for
   *     this to take effect, never prefilled with the topic's current
   *     resolved policy string.
   *   - `options.durability` set to the sentinel string `'auto'` clears an
   *     explicit override and re-resolves from `options.durability_class`
   *     if ALSO given in the same call, otherwise from the topic's
   *     current effective class. This string is never itself a stored
   *     policy and never comes back out of a response.
   *   - Omitting both `durability` and `durability_class` is a true no-op
   *     for durability (existing "unset means unchanged" convention).
   *
   * Response `BusTopicConfigWire`/`BusTopicSummaryWire` fields (decoded by
   * `_wasm.decodeEnvelope`, not built in this file): `durability` (resolved
   * policy string), `durabilityClass` (`durability_class`, 'standard' |
   * 'critical' - stored class if one is persisted, else derived from
   * `durability`'s policy family), `durabilityExplicit`
   * (`durability_explicit`, boolean - `true` iff no class is currently
   * stored, i.e. `durability` is a genuine explicit override; this is the
   * only reliable way to tell "class-derived" apart from "explicit
   * override" for a "(polityka jawna)"-style UI label, `durabilityClass`
   * alone cannot do it since it always has SOME value).
   */
  busTopicUpdateRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeBusTopicUpdateRequest(
      encode._busInstanceId(payload),
      String(payload.name ?? ''),
      JSON.stringify(camelToSnakePayload(payload.options ?? {})),
    );
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** BusPayload::TopicDeleteRequest. payload: { instanceId, name, generation? } - the topic of that name the administrator saw. */
  busTopicDeleteRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const generation = payload.generation ? String(payload.generation) : null;
    const body = requests.encodeBusTopicDeleteRequest(encode._busInstanceId(payload), String(payload.name ?? ''), generation);
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** BusPayload::TopicDetailRequest - config + partitions + group lag summary (M03). payload: { instanceId, name }. */
  busTopicDetailRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeBusTopicDetailRequest(encode._busInstanceId(payload), String(payload.name ?? ''));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** BusPayload::GroupListRequest - consumer groups list (M04). payload: { instanceId }. */
  busGroupListRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeBusGroupListRequest(encode._busInstanceId(payload));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** BusPayload::GroupDetailRequest - per-partition committed/lag (M04). payload: { instanceId, group, topic }. */
  busGroupDetailRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeBusGroupDetailRequest(encode._busInstanceId(payload), String(payload.group ?? ''), String(payload.topic ?? ''));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** BusPayload::GroupPauseRequest. payload: { instanceId, group, topic }. */
  busGroupPauseRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeBusGroupPauseRequest(encode._busInstanceId(payload), String(payload.group ?? ''), String(payload.topic ?? ''));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** BusPayload::GroupResumeRequest. payload: { instanceId, group, topic }. */
  busGroupResumeRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeBusGroupResumeRequest(encode._busInstanceId(payload), String(payload.group ?? ''), String(payload.topic ?? ''));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /**
   * BusPayload::OffsetResetRequest (#[policy(Admin)], audited `bus.offset.reset`).
   * payload: { group, topic, partition, mode: 'earliest'|'latest'|'explicit'|'timestamp',
   * offset?, tsMs? }. `tsMs` is required (and only used) for mode 'timestamp' (follow-up
   * toru P task 4 - resolves to the first offset whose record timestamp is >= tsMs).
   */
  busOffsetResetRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const offset = payload.offset == null ? undefined : BigInt(payload.offset);
    const tsMs = (payload.tsMs ?? payload.ts_ms) == null ? undefined : BigInt(payload.tsMs ?? payload.ts_ms);
    const body = requests.encodeBusOffsetResetRequest(
      encode._busInstanceId(payload),
      String(payload.group ?? ''),
      String(payload.topic ?? ''),
      Number(payload.partition ?? 0),
      String(payload.mode ?? 'earliest'),
      offset,
      tsMs,
    );
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /**
   * BusPayload::OffsetForTimestampRequest (bus.read + Consume on the topic, read-only):
   * the first offset of `partition` whose record timestamp is >= tsMs (the high watermark
   * when none) - lets the reset dialog state how many messages a "from a chosen time"
   * move would re-read or skip before the admin confirms. payload: { instanceId, topic,
   * partition, tsMs }. Answers BusOffsetForTimestampResponse { offset }.
   */
  busOffsetForTimestampRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeBusOffsetForTimestampRequest(
      encode._busInstanceId(payload),
      String(payload.topic ?? ''),
      Number(payload.partition ?? 0),
      BigInt(payload.tsMs ?? payload.ts_ms ?? 0),
    );
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /**
   * BusPayload::MessagesBrowseRequest (M08 - audited `bus.messages.browse`, <=100
   * records / <=1 MiB, redacted preview, never a real consumer; uses `BusService::peek`,
   * follow-up toru P task 1 - no ephemeral consumer group/`bus_groups` row anymore).
   * payload: { topic, fromOffset?, fromOffsets?: [{ partition, offset }], limit, partition?, correlationId? }.
   * `fromOffsets` (per-partition) wins over the legacy scalar `fromOffset` when non-empty.
   * `correlationId` (TB-02) keeps only the records stamped with that id: a bounded scan, so a page
   * can be short or empty before the partition ends - each partition's `nextOffset` in the response
   * says how far it got.
   * `partition` (R3-2 follow-up, `KRYTYK-M1-R3.md`): number = server-side filter restricting
   * the peek to that single partition; `null`/`undefined`/absent = every partition (unchanged).
   */
  busMessagesBrowseRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const fromOffset = payload.fromOffset ?? payload.from_offset;
    const fromOffsets = payload.fromOffsets ?? payload.from_offsets;
    const filterId = payload.correlationId ?? payload.correlation_id;
    const body = requests.encodeBusMessagesBrowseRequest(
      encode._busInstanceId(payload),
      String(payload.topic ?? ''),
      fromOffset == null ? undefined : BigInt(fromOffset),
      Number(payload.limit ?? 100),
      fromOffsets == null ? undefined : JSON.stringify(fromOffsets),
      payload.partition == null ? undefined : Number(payload.partition),
      filterId == null || filterId === '' ? undefined : String(filterId),
    );
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /**
   * BusPayload::DlqListRequest (M05; uses `BusService::peek`, follow-up toru P task 1).
   * payload: { sourceTopic, fromOffset?, fromOffsets?: [{ partition, offset }], limit, partition?,
   * newestFirst? }.
   * `partition`: see `busMessagesBrowseRequest`'s doc - same semantics, applied to the
   * derived `__dlq.<sourceTopic>` topic. `newestFirst: true` pages backwards from the newest
   * record: each `fromOffsets` entry is then an EXCLUSIVE upper bound and each partition's
   * `nextOffset` in the response is the bound of the next, older page.
   */
  busDlqListRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const fromOffset = payload.fromOffset ?? payload.from_offset;
    const fromOffsets = payload.fromOffsets ?? payload.from_offsets;
    const newestFirst = payload.newestFirst ?? payload.newest_first;
    const body = requests.encodeBusDlqListRequest(
      encode._busInstanceId(payload),
      String(payload.sourceTopic ?? payload.source_topic ?? ''),
      fromOffset == null ? undefined : BigInt(fromOffset),
      Number(payload.limit ?? 100),
      fromOffsets == null ? undefined : JSON.stringify(fromOffsets),
      payload.partition == null ? undefined : Number(payload.partition),
      newestFirst == null ? undefined : Boolean(newestFirst),
    );
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** BusPayload::DlqRetryRequest ("Ponów", M05). payload: { sourceTopic, partition, offset }. */
  busDlqRetryRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeBusDlqRetryRequest(
      encode._busInstanceId(payload),
      String(payload.sourceTopic ?? payload.source_topic ?? ''),
      Number(payload.partition ?? 0),
      BigInt(payload.offset ?? 0),
    );
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** BusPayload::DlqDiscardRequest ("Odrzuć", M05). payload: { sourceTopic, partition, offset }. */
  busDlqDiscardRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeBusDlqDiscardRequest(
      encode._busInstanceId(payload),
      String(payload.sourceTopic ?? payload.source_topic ?? ''),
      Number(payload.partition ?? 0),
      BigInt(payload.offset ?? 0),
    );
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** BusPayload::DlqRetryAllRequest ("Ponów wszystkie", M05, bounded batch). payload: { sourceTopic, maxRecords }. */
  busDlqRetryAllRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeBusDlqRetryAllRequest(
      encode._busInstanceId(payload),
      String(payload.sourceTopic ?? payload.source_topic ?? ''),
      Number(payload.maxRecords ?? payload.max_records ?? 100),
    );
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** BusPayload::AclListRequest (a topic's Dostęp section). payload: { instanceId, topic }. */
  busAclListRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeBusAclListRequest(encode._busInstanceId(payload), String(payload.topic ?? ''));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /**
   * BusPayload::AclSetRequest. payload: { topic, subjectType: 'user'|'group'|'addon'|'api_key',
   * subjectId, accessLevel: 'allow'|'deny'|'clear', action: 'read'|'write'|'admin'|'*' }.
   * One row per subject AND action (migration 168): 'clear' removes only that action's row.
   */
  busAclSetRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeBusAclSetRequest(
      encode._busInstanceId(payload),
      String(payload.topic ?? ''),
      String(payload.subjectType ?? payload.subject_type ?? 'user'),
      String(payload.subjectId ?? payload.subject_id ?? ''),
      String(payload.accessLevel ?? payload.access_level ?? 'allow'),
      // '*' is what the core assumes for a caller that names no action, so an
      // omitted action here means exactly what it meant before actions existed.
      String(payload.action ?? '*'),
    );
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /**
   * BusPayload::StatsSnapshotRequest - polling snapshot (M01/M06 KPI strip). NOT a live
   * push subscription: PLAN §6.2's `StatsSubscribe`/`StatsEvent` push path was not wired
   * for M1 (see `dispatch/bus.rs`'s doc) - the UI must poll this on its own interval.
   */
  busStatsSnapshotRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeBusStatsSnapshotRequest(encode._busInstanceId(payload));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /**
   * BusPayload::LagHistoryRequest - persisted per-minute lag / DLQ-depth history of this
   * node (24 h). payload: { instanceId, topic?, group?, sinceMs? } - every filter optional.
   */
  busLagHistoryRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const sinceMs = payload.sinceMs ?? payload.since_ms;
    const body = requests.encodeBusLagHistoryRequest(
      encode._busInstanceId(payload),
      payload.topic == null ? undefined : String(payload.topic),
      payload.group == null ? undefined : String(payload.group),
      sinceMs == null ? undefined : BigInt(sinceMs),
    );
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** BusPayload::QuotaGetRequest (Admin, per org). payload: { instanceId }. */
  busQuotaGetRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeBusQuotaGetRequest(encode._busInstanceId(payload));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /**
   * BusPayload::QuotaSetRequest (Admin, per org - full replace, no partial merge; see
   * `dispatch/bus.rs`'s doc for why). payload: { maxTopics, maxPartitions, maxBytesTotal,
   * produceMsgsPerSec, produceBytesPerSec, maxGroups? }. `maxGroups` omitted/null leaves
   * the org's group ceiling unchanged (follow-up toru P task 6/7).
   */
  busQuotaSetRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const maxGroups = payload.maxGroups ?? payload.max_groups;
    const body = requests.encodeBusQuotaSetRequest(
      encode._busInstanceId(payload),
      Number(payload.maxTopics ?? payload.max_topics ?? 100),
      Number(payload.maxPartitions ?? payload.max_partitions ?? 1024),
      BigInt(payload.maxBytesTotal ?? payload.max_bytes_total ?? 0),
      Number(payload.produceMsgsPerSec ?? payload.produce_msgs_per_sec ?? 0),
      BigInt(payload.produceBytesPerSec ?? payload.produce_bytes_per_sec ?? 0),
      maxGroups == null ? undefined : Number(maxGroups),
    );
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /**
   * BusPayload::CapabilitiesRequest (follow-up toru P task 5) - one round trip on module
   * mount for { canRead, canWrite, canAdmin, isSiteAdmin }, computed server-side with the
   * same PermissionMatrix/BusAuthorizer the mutating handlers already enforce.
   */
  busCapabilitiesRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeBusCapabilitiesRequest(encode._busInstanceId(payload));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /**
   * BusPayload::ReplicaListRequest (M06 "Partycje i repliki" - node cards, role matrix,
   * failover history; PLAN-M2 §1f). payload: { topic? }. `topic` omitted/null lists every
   * topic in the caller's org; a topic name narrows the per-partition role matrix (and,
   * with no `ReplicationCoordinator` installed on a single node, the node card's role
   * counts too) to that one topic.
   */
  busReplicaListRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeBusReplicaListRequest(
      encode._busInstanceId(payload),
      payload.topic == null ? undefined : String(payload.topic),
    );
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /**
   * BusPayload::ReassignRequest (Admin - "Uzupełnij kopie"). payload: { topic, partition,
   * replicas, expectedLeaderEpoch }: the new replica set of one partition, sent to its leading
   * node (only it may add members), and the leader epoch the plan was made against (the node
   * refuses a plan made before the copies changed, and any that drops a copy).
   */
  busReassignRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeBusReassignRequest(
      encode._busInstanceId(payload),
      String(payload.topic ?? ''),
      payload.partition == null ? undefined : Number(payload.partition),
      (payload.replicas || []).map(String),
      payload.expectedLeaderEpoch == null ? undefined : Number(payload.expectedLeaderEpoch),
    );
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /**
   * BusPayload::LeaderTransferRequest (Admin - M03/M06 "Przenieś lidera"). payload:
   * { topic, partition, targetNodeId }.
   */
  busLeaderTransferRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeBusLeaderTransferRequest(
      encode._busInstanceId(payload),
      String(payload.topic ?? ''),
      Number(payload.partition ?? 0),
      String(payload.targetNodeId ?? payload.target_node_id ?? ''),
    );
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /**
   * BusPayload::LeaderBalancePlanRequest (Admin - "Rozłóż prowadzenie", the preview). payload:
   * { instanceId, topic? }. `topic` omitted plans the whole organisation.
   */
  busLeaderBalancePlanRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeBusLeaderBalancePlanRequest(
      encode._busInstanceId(payload),
      payload.topic == null ? undefined : String(payload.topic),
    );
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /**
   * BusPayload::LeaderBalanceApplyRequest (Admin). payload: { instanceId, moves: [{ topic,
   * partitions, fromNodeId, toNodeId, returnsToPreferred }] } - the moves of a plan answer, as shown.
   */
  busLeaderBalanceApplyRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeBusLeaderBalanceApplyRequest(encode._busInstanceId(payload), payload.moves || []);
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  // ----- Field policies (SUM/tentabus/POLITYKI-POL.md - F0; JS-codec) -----

  /** BusPayload::FieldPolicyListRequest - every field policy configured on `topic`. payload: { instanceId, topic }. */
  busFieldPolicyListRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeBusFieldPolicyListRequest(encode._busInstanceId(payload), String(payload.topic ?? ''));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /**
   * BusPayload::FieldPolicySetRequest. payload: { topic, subjectType, subjectId, direction:
   * 'write'|'read', fields: string[], requiredFields: string[], maskedFields?: string[],
   * hashedFields?: string[], expectedUpdatedAtMs?: number, expectAbsent?: boolean }.
   * `fields` is every field the rule shows (as it is, masked or hashed). `requiredFields`,
   * `maskedFields` and `hashedFields` must be subsets of `fields`, the last two disjoint and
   * only on a 'read' rule, never on a binary topic (all validated server-side). OMITTED (not
   * `[]`), a list tells the server to KEEP the stored rule's masks / hashes (what an editor
   * that does not know them must mean); `[]` removes them. Send both lists whenever the
   * editor knows them. `expectedUpdatedAtMs` is the `updatedAtMs` of the rule being changed and
   * `expectAbsent` marks an add; the server refuses with `bus.field_policy_changed` when the
   * stored rule is no longer that. Neither set writes unconditionally.
   */
  busFieldPolicySetRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeBusFieldPolicySetRequest(
      encode._busInstanceId(payload),
      String(payload.topic ?? ''),
      String(payload.subjectType ?? payload.subject_type ?? 'user'),
      String(payload.subjectId ?? payload.subject_id ?? ''),
      String(payload.direction ?? 'write'),
      (payload.fields ?? []).map(String),
      (payload.requiredFields ?? payload.required_fields ?? []).map(String),
      _optionalNames(payload.maskedFields ?? payload.masked_fields),
      _optionalNames(payload.hashedFields ?? payload.hashed_fields),
      payload.expectedUpdatedAtMs == null ? undefined : BigInt(payload.expectedUpdatedAtMs),
      payload.expectAbsent === true,
    );
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** BusPayload::FieldPolicyDeleteRequest. payload: { topic, subjectType, subjectId, direction: 'write'|'read', expectedUpdatedAtMs? } (the rule's updated_at_ms the delete is based on). */
  busFieldPolicyDeleteRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeBusFieldPolicyDeleteRequest(
      encode._busInstanceId(payload),
      String(payload.topic ?? ''),
      String(payload.subjectType ?? payload.subject_type ?? 'user'),
      String(payload.subjectId ?? payload.subject_id ?? ''),
      String(payload.direction ?? 'write'),
      payload.expectedUpdatedAtMs == null ? undefined : BigInt(payload.expectedUpdatedAtMs),
    );
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /**
   * BusPayload::SubjectDirectoryRequest (admin tier) - users, groups or addons of the
   * caller's organization to name in a topic's access list or data-hiding rules.
   * payload: { instanceId, kind: 'user'|'group'|'addon', query? }. Answers
   * BusSubjectDirectoryResponse { entries: [{ subjectType, subjectId, label, memberCount }],
   * truncated } - at most 50 entries, ordered by label.
   */
  busSubjectDirectoryRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeBusSubjectDirectoryRequest(
      encode._busInstanceId(payload),
      String(payload.kind ?? 'user'),
      String(payload.query ?? ''),
    );
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /**
   * BusPayload::FieldPolicyPreviewRequest (admin tier + admin on the topic) - the record at
   * (topic, partition, offset) as the subject would read it, never more than the caller
   * may read. payload: { instanceId, topic, partition, offset, subjectType:
   * 'user'|'group'|'addon'|'any', subjectId ('*' for 'any') }. Answers
   * BusFieldPolicyPreviewResponse { record, applied: [{ field, action: 'show'|'hide'|'mask'|'hash' }],
   * limitedByCaller }.
   */
  busFieldPolicyPreviewRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeBusFieldPolicyPreviewRequest(
      encode._busInstanceId(payload),
      String(payload.topic ?? ''),
      Number(payload.partition ?? 0),
      BigInt(payload.offset ?? 0),
      String(payload.subjectType ?? payload.subject_type ?? 'any'),
      String(payload.subjectId ?? payload.subject_id ?? '*'),
    );
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /**
   * BusPayload::FieldHashKeyInfoRequest (admin tier: bus.admin + organization Admin) - the
   * organization's key of hashed fields, without the key. payload: { instanceId }. Answers
   * BusFieldHashKeyInfoResponse { key: { exists, keyVersion, createdAtMs, rotatedAtMs,
   * hashingRules, hashingTopics, hashingInstances } } - the counters are what THIS node
   * knows; instances hosted on other nodes of the mesh are not counted.
   */
  busFieldHashKeyInfoRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeBusFieldHashKeyInfoRequest(encode._busInstanceId(payload));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /**
   * BusPayload::FieldHashKeyRotateRequest (admin tier: bus.admin + organization Admin; audit
   * bus.field_policy.hash_key.rotate) - replaces the organization's hash key: every hash made
   * before stops matching, in EVERY instance of the organization. payload: { instanceId,
   * expectedKeyVersion } - the `keyVersion` the confirmation window showed; another version
   * (or none) is refused with bus.field_hash_key_changed and rotates nothing. Without a key:
   * bus.field_hash_key_not_found. Answers BusFieldHashKeyRotateResponse { key } (same shape as
   * the info answer, the new version).
   */
  busFieldHashKeyRotateRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeBusFieldHashKeyRotateRequest(
      encode._busInstanceId(payload),
      Number(payload.expectedKeyVersion ?? payload.expected_key_version ?? 0),
    );
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /**
   * BusPayload::SchemaForRecordGetRequest (read tier + the topic's own read right) - the schema
   * to decode a record of a binary topic (Avro/Protobuf/Thrift) with, AS THE CALLER READS IT.
   * payload: { instanceId, topic, schemaRefId } - `topic` is the topic read (or its `__dlq.`
   * topic), `schemaRefId` the `schemaRefId` of the record preview. A caller whose read rule
   * hides fields is served the sub-schema of what it sees (`derived: true`), never the full
   * pattern; the id of a rule changed since answers bus.schema_not_found. Answers
   * BusSchemaForRecordGetResponse { schema: { subject, schemaType, version, schemaRefId,
   * derived, schemaText } }.
   */
  busSchemaForRecordGetRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeBusSchemaForRecordGetRequest(
      encode._busInstanceId(payload),
      String(payload.topic ?? ''),
      Number(payload.schemaRefId ?? payload.schema_ref_id ?? 0),
    );
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /**
   * BusPayload::SchemaFieldsGetRequest (read tier) - the top-level field names of a binary
   * pattern (what a data-hiding rule on a topic checked with it may name). payload:
   * { instanceId, subject, version? } - `version` omitted/null = the version the topic
   * validates with. Answers BusSchemaFieldsGetResponse { subject, schemaType, version, fields }.
   */
  busSchemaFieldsGetRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeBusSchemaFieldsGetRequest(
      encode._busInstanceId(payload),
      String(payload.subject ?? ''),
      payload.version == null ? undefined : Number(payload.version),
    );
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  // ----- Schema registry (SUM/tentabus/PLAN-F3.md §6; JS-codec) -----

  /** BusPayload::SchemaSubjectListRequest - every schema subject registered in the caller's org. payload: { instanceId }. */
  busSchemaSubjectListRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeBusSchemaSubjectListRequest(encode._busInstanceId(payload));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** BusPayload::SchemaVersionListRequest - every immutable version registered under `subject`. payload: { instanceId, subject }. */
  busSchemaVersionListRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeBusSchemaVersionListRequest(encode._busInstanceId(payload), String(payload.subject ?? ''));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** BusPayload::SchemaGetRequest. payload: { subject, version? }. `version` omitted/null resolves to `subject`'s latest version. */
  busSchemaGetRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeBusSchemaGetRequest(
      encode._busInstanceId(payload),
      String(payload.subject ?? ''),
      payload.version == null ? undefined : Number(payload.version),
    );
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /**
   * BusPayload::SchemaDerivedGetRequest - derives a read-projected sub-schema from a stored
   * field policy (PLAN-F3 §5.4). payload: { subject, version?, topic, subjectType, subjectId,
   * direction: 'write'|'read' }. `version` omitted/null resolves to `subject`'s latest version.
   */
  busSchemaDerivedGetRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeBusSchemaDerivedGetRequest(
      encode._busInstanceId(payload),
      String(payload.subject ?? ''),
      payload.version == null ? undefined : Number(payload.version),
      String(payload.topic ?? ''),
      String(payload.subjectType ?? payload.subject_type ?? 'user'),
      String(payload.subjectId ?? payload.subject_id ?? ''),
      String(payload.direction ?? 'write'),
    );
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /**
   * BusPayload::SchemaRegisterRequest. payload: { subject, schemaType: 'json_schema'|'avro'|
   * 'protobuf'|'thrift', schemaText, compatibility?: 'none'|'backward'|'forward'|'full' }.
   * `compatibility` omitted/null leaves/defaults to the subject's existing (or 'none' on
   * first registration) compatibility mode.
   */
  busSchemaRegisterRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const compatibility = payload.compatibility;
    const body = requests.encodeBusSchemaRegisterRequest(
      encode._busInstanceId(payload),
      String(payload.subject ?? ''),
      String(payload.schemaType ?? payload.schema_type ?? 'json_schema'),
      String(payload.schemaText ?? payload.schema_text ?? ''),
      compatibility == null ? undefined : String(compatibility),
    );
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** BusPayload::SchemaCompatibilitySetRequest. payload: { subject, compatibility: 'none'|'backward'|'forward'|'full' }. */
  busSchemaCompatibilitySetRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeBusSchemaCompatibilitySetRequest(
      encode._busInstanceId(payload),
      String(payload.subject ?? ''),
      String(payload.compatibility ?? 'none'),
    );
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /**
   * BusPayload::SchemaDeleteRequest. payload: { subject, version?, deprecateOnly }. `version`
   * omitted/null addresses the whole subject, a number one version; `deprecateOnly` marks
   * it deprecated instead of a hard delete.
   */
  busSchemaDeleteRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeBusSchemaDeleteRequest(
      encode._busInstanceId(payload),
      String(payload.subject ?? ''),
      payload.version == null ? undefined : Number(payload.version),
      Boolean(payload.deprecateOnly ?? payload.deprecate_only ?? false),
    );
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::MlStudioBody(ProjectsListRequest) - ML Studio projects list. */
  mlStudioProjectsListRequest(correlationId, sequence = 1) {
    assertReady();
    const body = requests.encodeMlStudioProjectsListRequest();
    return _wasm.encodeEnvelopeDirect(
      BigInt(correlationId),
      BigInt(sequence),
      _messageKind.META_HEARTBEAT,
      body,
    );
  },

  /** MessageBody::MlStudioBody(ProjectTypesListRequest) - six fixed project types. */
  mlStudioProjectTypesListRequest(correlationId, sequence = 1) {
    assertReady();
    const body = requests.encodeMlStudioProjectTypesListRequest();
    return _wasm.encodeEnvelopeDirect(
      BigInt(correlationId),
      BigInt(sequence),
      _messageKind.META_HEARTBEAT,
      body,
    );
  },

  /** MessageBody::MlStudioBody(ProjectCreateRequest). payload: { name, description, projectType }. */
  mlStudioProjectCreateRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeMlStudioProjectCreateRequest(
      String(payload.name ?? ''),
      String(payload.description ?? ''),
      String(payload.projectType ?? payload.project_type ?? ''),
    );
    return _wasm.encodeEnvelopeDirect(
      BigInt(correlationId),
      BigInt(sequence),
      _messageKind.META_HEARTBEAT,
      body,
    );
  },

  /** MessageBody::MlStudioBody(ProjectDetailRequest). payload: { projectId }. */
  mlStudioProjectDetailRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeMlStudioProjectDetailRequest(
      String(payload.projectId ?? payload.project_id ?? ''),
    );
    return _wasm.encodeEnvelopeDirect(
      BigInt(correlationId),
      BigInt(sequence),
      _messageKind.META_HEARTBEAT,
      body,
    );
  },

  /** MessageBody::MlStudioBody(ProjectMembersListRequest). payload: { projectId }. */
  mlStudioProjectMembersListRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeMlStudioProjectMembersListRequest(
      String(payload.projectId ?? payload.project_id ?? ''),
    );
    return _wasm.encodeEnvelopeDirect(
      BigInt(correlationId),
      BigInt(sequence),
      _messageKind.META_HEARTBEAT,
      body,
    );
  },

  /** MessageBody::MlStudioBody(ProjectInviteRequest). payload: { projectId, inviteeUserId, role }. */
  mlStudioProjectInviteRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeMlStudioProjectInviteRequest(
      String(payload.projectId ?? payload.project_id ?? ''),
      String(payload.inviteeUserId ?? payload.invitee_user_id ?? ''),
      String(payload.role ?? ''),
    );
    return _wasm.encodeEnvelopeDirect(
      BigInt(correlationId),
      BigInt(sequence),
      _messageKind.META_HEARTBEAT,
      body,
    );
  },

  /** MessageBody::MlStudioBody(ProjectMemberRemoveRequest). payload: { projectId, userId }. */
  mlStudioProjectMemberRemoveRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeMlStudioProjectMemberRemoveRequest(
      String(payload.projectId ?? payload.project_id ?? ''),
      String(payload.userId ?? payload.user_id ?? ''),
    );
    return _wasm.encodeEnvelopeDirect(
      BigInt(correlationId),
      BigInt(sequence),
      _messageKind.META_HEARTBEAT,
      body,
    );
  },

  /** MessageBody::MlStudioBody(ProjectMemberRoleSetRequest). payload: { projectId, userId, role }. */
  mlStudioProjectMemberRoleSetRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeMlStudioProjectMemberRoleSetRequest(
      String(payload.projectId ?? payload.project_id ?? ''),
      String(payload.userId ?? payload.user_id ?? ''),
      String(payload.role ?? ''),
    );
    return _wasm.encodeEnvelopeDirect(
      BigInt(correlationId),
      BigInt(sequence),
      _messageKind.META_HEARTBEAT,
      body,
    );
  },

  /**
   * MessageBody::MlStudioBody(DatasetUploadRequest). Uploads a tabular file
   * (CSV/XLSX) into a project for profiling. `bytes` must be a Uint8Array of the
   * raw file content - carried inline in the CBOR body (no multipart).
   * payload: { projectId, name, filename, bytes }
   */
  mlStudioDatasetUploadRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const raw = payload.bytes;
    const bytes = raw instanceof Uint8Array ? raw : new Uint8Array(raw ?? []);
    const body = requests.encodeMlStudioDatasetUploadRequest(
      String(payload.projectId ?? payload.project_id ?? ''),
      String(payload.name ?? ''),
      String(payload.filename ?? ''),
      bytes,
    );
    return _wasm.encodeEnvelopeDirect(
      BigInt(correlationId),
      BigInt(sequence),
      _messageKind.META_HEARTBEAT,
      body,
    );
  },

  /**
   * MessageBody::MlStudioBody(DatasetUploadChunkRequest). Jeden fragment dużego
   * pliku - klient dzieli plik na części o numerach seq (0..totalChunks) i wysyła
   * je sekwencyjnie pod wspólnym uploadId. Serwer tworzy dataset po ostatnim
   * fragmencie. payload: { projectId, name, filename, uploadId, seq, totalChunks, bytes }
   */
  mlStudioDatasetUploadChunkRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const raw = payload.bytes;
    const bytes = raw instanceof Uint8Array ? raw : new Uint8Array(raw ?? []);
    const body = requests.encodeMlStudioDatasetUploadChunkRequest(
      String(payload.projectId ?? payload.project_id ?? ''),
      String(payload.name ?? ''),
      String(payload.filename ?? ''),
      String(payload.uploadId ?? payload.upload_id ?? ''),
      Number(payload.seq ?? 0),
      Number(payload.totalChunks ?? payload.total_chunks ?? 0),
      bytes,
    );
    return _wasm.encodeEnvelopeDirect(
      BigInt(correlationId),
      BigInt(sequence),
      _messageKind.META_HEARTBEAT,
      body,
    );
  },

  /**
   * MessageBody::AddonDocumentUploadChunkRequestBody. Jeden fragment pliku
   * wgrywanego z panelu UI addona do JEGO document store. Klient dzieli plik na
   * części `seq` (0..totalChunks) pod wspólnym `uploadId`; serwer zwraca `docRef`
   * po ostatnim fragmencie. `org` bierze z sesji - NIE jest polem requestu.
   * `fileStore` sends the upload to that `[[file_store]]` of the addon; the
   * last chunk then answers a staged reference the addon commits.
   * `collabHandle` (an open collab handle of this socket) authorizes the
   * upload instead of an open panel: a dictation recording for `transcribe`,
   * or an attachment of the handle's document whose file id the last chunk
   * answers.
   * payload: { addonId, uploadId, filename, mime, seq, totalChunks, bytes, fileStore?, collabHandle? }
   */
  addonDocumentUploadChunkRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const raw = payload.bytes;
    const bytes = raw instanceof Uint8Array ? raw : new Uint8Array(raw ?? []);
    const body = requests.encodeAddonDocumentUploadChunkRequest(
      String(payload.addonId ?? payload.addon_id ?? ''),
      String(payload.uploadId ?? payload.upload_id ?? ''),
      String(payload.filename ?? ''),
      String(payload.mime ?? ''),
      Number(payload.seq ?? 0),
      Number(payload.totalChunks ?? payload.total_chunks ?? 0),
      String(payload.source ?? ''),
      bytes,
      payload.fileStore ?? null,
      payload.collabHandle ?? null,
    );
    return _wasm.encodeEnvelopeDirect(
      BigInt(correlationId),
      BigInt(sequence),
      _messageKind.META_HEARTBEAT,
      body,
    );
  },

  /**
   * MessageBody::AddonDocumentBody(UploadAbortRequest). Frees the slot of an
   * unfinished upload of this connection at once instead of after its TTL.
   * payload: { addonId, uploadId }
   */
  addonDocumentUploadAbortRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeAddonDocumentUploadAbortRequest(
      String(payload.addonId ?? ''),
      String(payload.uploadId ?? ''),
    );
    return _wasm.encodeEnvelopeDirect(
      BigInt(correlationId),
      BigInt(sequence),
      _messageKind.META_HEARTBEAT,
      body,
    );
  },

  /**
   * MessageBody::AddonDocumentBody(FileReadRequest). Reads up to 512 KiB of an
   * addon file with a grant the addon minted for this user and connection.
   * payload: { grant, offset, len }
   */
  addonDocumentFileReadRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeAddonDocumentFileReadRequest(
      String(payload.grant ?? ''),
      Number(payload.offset ?? 0),
      Number(payload.len ?? 0),
    );
    return _wasm.encodeEnvelopeDirect(
      BigInt(correlationId),
      BigInt(sequence),
      _messageKind.META_HEARTBEAT,
      body,
    );
  },

  /** MessageBody::MlStudioBody(DatasetsListRequest). payload: { projectId }. */
  mlStudioDatasetsListRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeMlStudioDatasetsListRequest(
      String(payload.projectId ?? payload.project_id ?? ''),
    );
    return _wasm.encodeEnvelopeDirect(
      BigInt(correlationId),
      BigInt(sequence),
      _messageKind.META_HEARTBEAT,
      body,
    );
  },

  /** MessageBody::MlStudioBody(DatasetProfileRequest). payload: { datasetId }. */
  mlStudioDatasetProfileRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeMlStudioDatasetProfileRequest(
      String(payload.datasetId ?? payload.dataset_id ?? ''),
    );
    return _wasm.encodeEnvelopeDirect(
      BigInt(correlationId),
      BigInt(sequence),
      _messageKind.META_HEARTBEAT,
      body,
    );
  },

  /**
   * MessageBody::MlStudioBody(DatasetRowsRequest) - pobranie WIERSZY datasetu
   * (linie JSONL) do podglądu/edycji. payload: { datasetId, limit? }.
   */
  mlStudioDatasetRowsRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeMlStudioDatasetRowsRequest(
      String(payload.datasetId ?? payload.dataset_id ?? ''),
      (payload.limit ?? 0) >>> 0,
    );
    return _wasm.encodeEnvelopeDirect(
      BigInt(correlationId),
      BigInt(sequence),
      _messageKind.META_HEARTBEAT,
      body,
    );
  },

  /**
   * MessageBody::MlStudioBody(DatasetRowsSaveRequest) - nadpisanie datasetu
   * ręcznie edytowanymi wierszami. payload: { datasetId, rows: string[] (linie JSONL) }.
   */
  mlStudioDatasetRowsSaveRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const rows = Array.isArray(payload.rows) ? payload.rows.map((r) => String(r)) : [];
    const body = requests.encodeMlStudioDatasetRowsSaveRequest(
      String(payload.datasetId ?? payload.dataset_id ?? ''),
      rows,
    );
    return _wasm.encodeEnvelopeDirect(
      BigInt(correlationId),
      BigInt(sequence),
      _messageKind.META_HEARTBEAT,
      body,
    );
  },

  /**
   * MessageBody::MlStudioBody(TabularTrainRequest) - train the tabular baseline
   * on a dataset's target column and get a ranked leaderboard back.
   * payload: { projectId, datasetId, targetColumn, task: 'classification'|'regression', engine?: 'rust'|'autogluon' }.
   */
  mlStudioTabularTrainRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    // engine wybiera silnik treningu (rust domyślny / autogluon przez serwis);
    // pusty string gdy nie podano - backend potraktuje to jak silnik rust.
    const engine = payload.engine ?? payload.engine_id ?? '';
    const body = requests.encodeMlStudioTabularTrainRequest(
      String(payload.projectId ?? payload.project_id ?? ''),
      String(payload.datasetId ?? payload.dataset_id ?? ''),
      String(payload.targetColumn ?? payload.target_column ?? ''),
      String(payload.task ?? 'classification'),
      engine ? String(engine) : undefined,
    );
    return _wasm.encodeEnvelopeDirect(
      BigInt(correlationId),
      BigInt(sequence),
      _messageKind.META_HEARTBEAT,
      body,
    );
  },

  /**
   * MessageBody::MlStudioBody(ResourceGrantCreateRequest) - Admin allocates a
   * mesh node resource to a subject (§11.3). Pool of nodes comes from the mesh
   * registry (MeshNodeListRequest); this only records the GRANT.
   * payload: { subjectKind: 'user'|'group'|'project', subjectId, nodeId,
   *            resourceKind: 'gpu'|'cpu'|'ram', resourceRef?, quota? }
   */
  mlStudioResourceGrantCreateRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeMlStudioResourceGrantCreateRequest(
      String(payload.subjectKind ?? payload.subject_kind ?? ''),
      String(payload.subjectId ?? payload.subject_id ?? ''),
      String(payload.nodeId ?? payload.node_id ?? ''),
      String(payload.resourceKind ?? payload.resource_kind ?? ''),
      String(payload.resourceRef ?? payload.resource_ref ?? ''),
      String(payload.quota ?? ''),
    );
    return _wasm.encodeEnvelopeDirect(
      BigInt(correlationId),
      BigInt(sequence),
      _messageKind.META_HEARTBEAT,
      body,
    );
  },

  /** MessageBody::MlStudioBody(ResourceGrantsListRequest) - Admin: all grants. */
  mlStudioResourceGrantsListRequest(correlationId, sequence = 1) {
    assertReady();
    const body = requests.encodeMlStudioResourceGrantsListRequest();
    return _wasm.encodeEnvelopeDirect(
      BigInt(correlationId),
      BigInt(sequence),
      _messageKind.META_HEARTBEAT,
      body,
    );
  },

  /** MessageBody::MlStudioBody(ResourceGrantRevokeRequest). payload: { grantId }. */
  mlStudioResourceGrantRevokeRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeMlStudioResourceGrantRevokeRequest(
      String(payload.grantId ?? payload.grant_id ?? ''),
    );
    return _wasm.encodeEnvelopeDirect(
      BigInt(correlationId),
      BigInt(sequence),
      _messageKind.META_HEARTBEAT,
      body,
    );
  },

  /**
   * MessageBody::MlStudioBody(ProjectResourcesRequest) - a project member sees
   * the resources allocated to the project. payload: { projectId }.
   */
  mlStudioProjectResourcesRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeMlStudioProjectResourcesRequest(
      String(payload.projectId ?? payload.project_id ?? ''),
    );
    return _wasm.encodeEnvelopeDirect(
      BigInt(correlationId),
      BigInt(sequence),
      _messageKind.META_HEARTBEAT,
      body,
    );
  },

  /**
   * MessageBody::MlStudioBody(ModelsListRequest) - lista wytrenowanych modeli
   * projektu (zakładka Modele). payload: { projectId }.
   */
  mlStudioModelsListRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeMlStudioModelsListRequest(
      String(payload.projectId ?? payload.project_id ?? ''),
    );
    return _wasm.encodeEnvelopeDirect(
      BigInt(correlationId),
      BigInt(sequence),
      _messageKind.META_HEARTBEAT,
      body,
    );
  },

  /**
   * MessageBody::MlStudioBody(TrainingRunsListRequest) - historia treningów
   * projektu (zakładka Treningi). payload: { projectId }.
   */
  mlStudioTrainingRunsListRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeMlStudioTrainingRunsListRequest(
      String(payload.projectId ?? payload.project_id ?? ''),
    );
    return _wasm.encodeEnvelopeDirect(
      BigInt(correlationId),
      BigInt(sequence),
      _messageKind.META_HEARTBEAT,
      body,
    );
  },

  /**
   * MessageBody::MlStudioBody(ProjectGrantsListRequest) - granty zasobów
   * przydzielone projektowi (member-dostępne). payload: { projectId }.
   */
  mlStudioProjectGrantsListRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeMlStudioProjectGrantsListRequest(
      String(payload.projectId ?? payload.project_id ?? ''),
    );
    return _wasm.encodeEnvelopeDirect(
      BigInt(correlationId),
      BigInt(sequence),
      _messageKind.META_HEARTBEAT,
      body,
    );
  },

  /**
   * MessageBody::MlStudioBody(FtTrainStartRequest) - startuje ASYNCHRONICZNY
   * fine-tuning LLM. Odpowiedź wraca natychmiast z runId; postęp odpytuj przez
   * mlStudioFtTrainStatusRequest.
   * payload: { projectId, datasetId, baseModel, method, objective,
   *            mergeAdapter?, hyperparams: { learningRate, batchSize,
   *            gradAccumSteps, epochs, loraR, loraAlpha, loraDropout,
   *            maxSeqLen } }
   */
  mlStudioFtTrainStartRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const hp = payload.hyperparams ?? {};
    const body = requests.encodeMlStudioFtTrainStartRequest(
      String(payload.projectId ?? payload.project_id ?? ''),
      String(payload.datasetId ?? payload.dataset_id ?? ''),
      String(payload.baseModel ?? payload.base_model ?? ''),
      String(payload.method ?? 'lora'),
      String(payload.objective ?? 'sft'),
      (payload.teacherModel ?? payload.teacher_model) || undefined,
      Number(hp.learningRate ?? hp.learning_rate ?? 2e-4),
      (hp.batchSize ?? hp.batch_size ?? 1) >>> 0,
      (hp.gradAccumSteps ?? hp.grad_accum_steps ?? 8) >>> 0,
      (hp.epochs ?? 3) >>> 0,
      (hp.loraR ?? hp.lora_r ?? 16) >>> 0,
      (hp.loraAlpha ?? hp.lora_alpha ?? 32) >>> 0,
      Number(hp.loraDropout ?? hp.lora_dropout ?? 0.05),
      (hp.maxSeqLen ?? hp.max_seq_len ?? 1024) >>> 0,
      Boolean(payload.mergeAdapter ?? payload.merge_adapter ?? false),
      (payload.targetNodeId ?? payload.target_node_id) || undefined,
      (payload.numGpus ?? payload.num_gpus ?? 0) >>> 0,
      (payload.dist?.nnodes ?? 0) >>> 0,
      (payload.dist?.nodeRank ?? payload.dist?.node_rank ?? 0) >>> 0,
      String(payload.dist?.masterAddr ?? payload.dist?.master_addr ?? ''),
      (payload.dist?.masterPort ?? payload.dist?.master_port ?? 29500) >>> 0,
    );
    return _wasm.encodeEnvelopeDirect(
      BigInt(correlationId),
      BigInt(sequence),
      _messageKind.META_HEARTBEAT,
      body,
    );
  },

  /**
   * MessageBody::MlStudioBody(DistillGenerateRequest) - start generowania
   * datasetu destylacji. payload: { projectId, datasetName, questionSource
   * ('import'|'generate'), sourceDatasetId?, questionField?, generatePrompt?,
   * questionModel?, numQuestions?, teacherModel, answerInstruction?,
   * temperature?, maxTokens? }.
   */
  mlStudioDistillGenerateRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeMlStudioDistillGenerateRequest(
      String(payload.projectId ?? payload.project_id ?? ''),
      String(payload.datasetName ?? payload.dataset_name ?? ''),
      String(payload.questionSource ?? payload.question_source ?? 'generate'),
      (payload.sourceDatasetId ?? payload.source_dataset_id) || undefined,
      (payload.questionField ?? payload.question_field) || undefined,
      (payload.generatePrompt ?? payload.generate_prompt) || undefined,
      (payload.questionModel ?? payload.question_model) || undefined,
      (payload.numQuestions ?? payload.num_questions ?? 0) >>> 0,
      String(payload.teacherModel ?? payload.teacher_model ?? ''),
      (payload.answerInstruction ?? payload.answer_instruction) || undefined,
      Number(payload.temperature ?? 0),
      (payload.maxTokens ?? payload.max_tokens ?? 0) >>> 0,
      (payload.objective) || undefined,
      (payload.rejectedModel ?? payload.rejected_model) || undefined,
      (payload.rejectedInstruction ?? payload.rejected_instruction) || undefined,
    );
    return _wasm.encodeEnvelopeDirect(
      BigInt(correlationId),
      BigInt(sequence),
      _messageKind.META_HEARTBEAT,
      body,
    );
  },

  /**
   * MessageBody::MlStudioBody(DistillGenerateStatusRequest) - polling postępu
   * generowania datasetu destylacji. payload: { datasetId }.
   */
  mlStudioDistillGenerateStatusRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeMlStudioDistillGenerateStatusRequest(
      String(payload.datasetId ?? payload.dataset_id ?? ''),
    );
    return _wasm.encodeEnvelopeDirect(
      BigInt(correlationId),
      BigInt(sequence),
      _messageKind.META_HEARTBEAT,
      body,
    );
  },

  /**
   * MessageBody::MlStudioBody(FtTrainStatusRequest) - polling postępu
   * fine-tuningu LLM. Zwraca status + krzywą straty (lossCurve) do wykresu.
   * payload: { runId }.
   */
  mlStudioFtTrainStatusRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeMlStudioFtTrainStatusRequest(
      String(payload.runId ?? payload.run_id ?? ''),
    );
    return _wasm.encodeEnvelopeDirect(
      BigInt(correlationId),
      BigInt(sequence),
      _messageKind.META_HEARTBEAT,
      body,
    );
  },

  /**
   * MessageBody::MlStudioBody(RecogTrainStartRequest) - startuje ASYNCHRONICZNY
   * trening detekcji RF-DETR na datasecie COCO. Odpowiedź natychmiast z runId;
   * postęp (epoka, loss, mAP@50) odpytuj przez mlStudioRecogTrainStatusRequest.
   * payload: { projectId, datasetId, variant, hyperparams }.
   */
  mlStudioRecogTrainStartRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const hp = payload.hyperparams ?? {};
    const body = requests.encodeMlStudioRecogTrainStartRequest(
      String(payload.projectId ?? payload.project_id ?? ''),
      String(payload.datasetId ?? payload.dataset_id ?? ''),
      String(payload.variant ?? 'base'),
      (hp.epochs ?? 50) >>> 0,
      (hp.batchSize ?? hp.batch_size ?? 4) >>> 0,
      (hp.gradAccum ?? hp.grad_accum ?? 4) >>> 0,
      Number(hp.learningRate ?? hp.learning_rate ?? 1e-4),
      (hp.resolution ?? 560) >>> 0,
      Boolean(hp.earlyStopping ?? hp.early_stopping ?? true),
      (payload.targetNodeId ?? payload.target_node_id) || undefined,
    );
    return _wasm.encodeEnvelopeDirect(
      BigInt(correlationId),
      BigInt(sequence),
      _messageKind.META_HEARTBEAT,
      body,
    );
  },

  /**
   * MessageBody::MlStudioBody(RecogTrainStatusRequest) - polling postępu
   * treningu detekcji. Zwraca status + krzywą (epoch, train_loss, map50).
   * payload: { runId }.
   */
  mlStudioRecogTrainStatusRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeMlStudioRecogTrainStatusRequest(
      String(payload.runId ?? payload.run_id ?? ''),
    );
    return _wasm.encodeEnvelopeDirect(
      BigInt(correlationId),
      BigInt(sequence),
      _messageKind.META_HEARTBEAT,
      body,
    );
  },

  /**
   * MessageBody::MlStudioBody(OcrTrainStartRequest) - startuje ASYNCHRONICZNY
   * trening CZYTNIKA OCR (CRNN + CTC) na wierszach wycinków (np. atrybut "kod"
   * klasy tablica_adr, wartości w formacie <kemler>/<UN>). Wycinki, podział na
   * wiersze i etykiety buduje serwis Python. Odpowiedź natychmiast z runId;
   * postęp odpytuj przez mlStudioGenericTrainStatusRequest.
   * payload: { projectId, datasetId, attribute, sourceClass,
   * hyperparams:{epochs,batchSize,learningRate,syntheticPerEpoch,realRepeat},
   * targetNodeId }.
   */
  mlStudioOcrTrainStartRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const hp = payload.hyperparams ?? {};
    const body = requests.encodeMlStudioOcrTrainStartRequest(
      String(payload.projectId ?? payload.project_id ?? ''),
      String(payload.datasetId ?? payload.dataset_id ?? ''),
      String(payload.attribute ?? ''),
      String(payload.sourceClass ?? payload.source_class ?? ''),
      (hp.epochs ?? 30) | 0,
      (hp.batchSize ?? hp.batch_size ?? 64) | 0,
      Number(hp.learningRate ?? hp.learning_rate ?? 3e-4),
      (hp.syntheticPerEpoch ?? hp.synthetic_per_epoch ?? 20000) | 0,
      (hp.realRepeat ?? hp.real_repeat ?? 8) | 0,
      String(payload.targetNodeId ?? payload.target_node_id ?? ''),
    );
    return _wasm.encodeEnvelopeDirect(
      BigInt(correlationId),
      BigInt(sequence),
      _messageKind.META_HEARTBEAT,
      body,
    );
  },

  /**
   * MessageBody::MlStudioBody(TrainCancelRequest) - anuluje TRWAJĄCY trening
   * (dowolny tor). payload: { runId }.
   */
  mlStudioTrainCancelRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeMlStudioTrainCancelRequest(
      String(payload.runId ?? payload.run_id ?? ''),
    );
    return _wasm.encodeEnvelopeDirect(
      BigInt(correlationId),
      BigInt(sequence),
      _messageKind.META_HEARTBEAT,
      body,
    );
  },

  /**
   * MessageBody::MlStudioBody(ClassifierTrainStartRequest) - startuje
   * ASYNCHRONICZNY trening KLASYFIKATORA ATRYBUTU na wycinkach (np. atrybut
   * "stan" o wartościach czysta/brudna). Cropy buduje serwis Python. Odpowiedź
   * natychmiast z runId; postęp odpytuj przez mlStudioGenericTrainStatusRequest.
   * payload: { projectId, datasetId, attribute, sourceClass, variant, values,
   * hyperparams:{epochs,batchSize,learningRate,imageSize,freezeBackbone},
   * targetNodeId }.
   */
  mlStudioClassifierTrainStartRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const hp = payload.hyperparams ?? {};
    const values = (payload.values ?? []).map((v) => String(v));
    const body = requests.encodeMlStudioClassifierTrainStartRequest(
      String(payload.projectId ?? payload.project_id ?? ''),
      String(payload.datasetId ?? payload.dataset_id ?? ''),
      String(payload.attribute ?? ''),
      String(payload.sourceClass ?? payload.source_class ?? ''),
      String(payload.variant ?? 'mobilenetv4'),
      values,
      (hp.epochs ?? 20) | 0,
      (hp.batchSize ?? hp.batch_size ?? 32) | 0,
      Number(hp.learningRate ?? hp.learning_rate ?? 1e-3),
      (hp.imageSize ?? hp.image_size ?? 224) | 0,
      Boolean(hp.freezeBackbone ?? hp.freeze_backbone ?? false),
      String(payload.targetNodeId ?? payload.target_node_id ?? ''),
    );
    return _wasm.encodeEnvelopeDirect(
      BigInt(correlationId),
      BigInt(sequence),
      _messageKind.META_HEARTBEAT,
      body,
    );
  },

  /** MessageBody::MlStudioBody(JobsOverviewRequest) (puste ciało). */
  mlStudioJobsOverviewRequest(correlationId, _payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeMlStudioJobsOverviewRequest();
    return _wasm.encodeEnvelopeDirect(
      BigInt(correlationId),
      BigInt(sequence),
      _messageKind.META_HEARTBEAT,
      body,
    );
  },

  /**
   * MessageBody::MlStudioBody(GenericTrainStatusRequest) - polling postępu
   * treningu generycznego (klasyfikator atrybutu i inne tory nie-detekcyjne).
   * Zwraca status + krzywą [{epoch, metricName, value}]. payload: { runId }.
   */
  mlStudioGenericTrainStatusRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeMlStudioGenericTrainStatusRequest(
      String(payload.runId ?? payload.run_id ?? ''),
    );
    return _wasm.encodeEnvelopeDirect(
      BigInt(correlationId),
      BigInt(sequence),
      _messageKind.META_HEARTBEAT,
      body,
    );
  },

  /**
   * MessageBody::MlStudioBody(RecogDetectRequest) - detekcja na obrazie
   * wytrenowanym modelem recognition. payload: { modelId, threshold, imageB64 }.
   * Zwraca detectionsJson (lista detekcji) + width/height.
   */
  mlStudioRecogDetectRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeMlStudioRecogDetectRequest(
      String(payload.modelId ?? payload.model_id ?? ''),
      Number(payload.threshold ?? 0.5),
      String(payload.imageB64 ?? payload.image_b64 ?? ''),
    );
    return _wasm.encodeEnvelopeDirect(
      BigInt(correlationId),
      BigInt(sequence),
      _messageKind.META_HEARTBEAT,
      body,
    );
  },

  /** MlStudioBody(RecogImagesListRequest) - lista obrazów datasetu do galerii
   * anotacji. payload: { datasetId }. Zwraca imagesJson + categoriesJson. */
  mlStudioRecogImagesListRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeMlStudioRecogImagesListRequest(
      String(payload.datasetId ?? payload.dataset_id ?? ''),
    );
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MlStudioBody(RecogImageRequest) - jeden obraz (downscaled b64) + jego bboxy.
   * payload: { datasetId, imageId }. */
  mlStudioRecogImageRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeMlStudioRecogImageRequest(
      String(payload.datasetId ?? payload.dataset_id ?? ''),
      String(payload.imageId ?? payload.image_id ?? ''),
    );
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MlStudioBody(RecogSaveAnnotationsRequest) - zapis bboxów obrazu do COCO.
   * payload: { datasetId, imageId, annotationsJson, approve }. */
  mlStudioRecogSaveAnnotationsRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeMlStudioRecogSaveAnnotationsRequest(
      String(payload.datasetId ?? payload.dataset_id ?? ''),
      String(payload.imageId ?? payload.image_id ?? ''),
      String(payload.annotationsJson ?? payload.annotations_json ?? '[]'),
      Boolean(payload.approve ?? false),
    );
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MlStudioBody(InviteCandidatesRequest) - people the project owner may invite. payload: { projectId }. */
  mlStudioInviteCandidatesRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeMlStudioInviteCandidatesRequest(String(payload.projectId ?? ''));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  mlStudioSpeechRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeMlStudioSpeechRequest(payload);
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MlStudioBody(SchemaGetRequest) - odczyt schematu rozpoznawania projektu
   * (JSON nieprzezroczysty dla Core). payload: { projectId }. Zwraca schemaJson. */
  mlStudioSchemaGetRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeMlStudioSchemaGetRequest(
      String(payload.projectId ?? payload.project_id ?? ''),
    );
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MlStudioBody(SchemaSaveRequest) - upsert schematu rozpoznawania projektu.
   * Core zapisuje schemaJson dosłownie. payload: { projectId, schemaJson }. */
  mlStudioSchemaSaveRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeMlStudioSchemaSaveRequest(
      String(payload.projectId ?? payload.project_id ?? ''),
      String(payload.schemaJson ?? payload.schema_json ?? '{}'),
    );
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MlStudioBody(LookupDictsListRequest) - lista słowników lookup projektu.
   * payload: { projectId }. Zwraca dictsJson (tablica {dictId,name,rowsJson}). */
  mlStudioLookupDictsListRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeMlStudioLookupDictsListRequest(
      String(payload.projectId ?? payload.project_id ?? ''),
    );
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MlStudioBody(LookupDictSaveRequest) - upsert słownika lookup. Pusty dictId
   * = INSERT (zwraca nowe id). payload: { projectId, dictId, name, rowsJson }. */
  mlStudioLookupDictSaveRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeMlStudioLookupDictSaveRequest(
      String(payload.projectId ?? payload.project_id ?? ''),
      String(payload.dictId ?? payload.dict_id ?? ''),
      String(payload.name ?? ''),
      String(payload.rowsJson ?? payload.rows_json ?? '[]'),
    );
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MlStudioBody(LookupDictDeleteRequest) - usuwa słownik lookup po id.
   * payload: { dictId }. */
  mlStudioLookupDictDeleteRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeMlStudioLookupDictDeleteRequest(
      String(payload.dictId ?? payload.dict_id ?? ''),
    );
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MlStudioBody(ServiceModelsListRequest) - modele, do których pole schematu
   * może się przypiąć (service_models + wbudowane in-core). Pusta capability =
   * wszystkie. payload: { capability }. Zwraca modelsJson. */
  mlStudioServiceModelsListRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeMlStudioServiceModelsListRequest(
      String(payload.capability ?? ''),
    );
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /**
   * MlStudioBody(VisionModelPublishRequest) - publikuje wytrenowany model do
   * rejestru vision_models (kamery). payload: { modelId, modelName, op,
   * threshold?, alias? }. Zwraca { ok, error }.
   */
  mlStudioVisionModelPublishRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const threshold = payload.threshold;
    const alias = payload.alias;
    const body = requests.encodeMlStudioVisionModelPublishRequest(
      String(payload.modelId ?? payload.model_id ?? ''),
      String(payload.modelName ?? payload.model_name ?? ''),
      String(payload.op ?? ''),
      threshold === null || threshold === undefined || threshold === '' ? undefined : Number(threshold),
      alias === null || alias === undefined || alias === '' ? undefined : String(alias),
    );
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MlStudioBody(VisionModelsListRequest) - lista rejestru modeli wizyjnych
   * (dynamiczne ONNX dla pipeline'ów kamer). Zwraca { models: [...] }. */
  mlStudioVisionModelsListRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeMlStudioVisionModelsListRequest();
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** VisionImportBody(FetchManifestRequest) - Core pobiera zdalny manifest
   * modeli przez klucz API (deploy wizard "Własny"). payload: { manifestUrl,
   * apiKey }. Zwraca { bundle, files, model, error }. */
  visionImportFetchManifestRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeVisionImportFetchManifestRequest(
      String(payload.manifestUrl ?? payload.manifest_url ?? ''),
      String(payload.apiKey ?? payload.api_key ?? ''),
    );
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** VisionImportBody(ImportRequest) - Core importuje pojedynczy model rejestru
   * ze zdalnej instancji do lokalnego rejestru vision_models. payload:
   * { manifestUrl, apiKey, modelName, alias? }. Zwraca { ok, importedModelName, error }. */
  visionImportModelRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const alias = payload.alias;
    const body = requests.encodeVisionImportModelRequest(
      String(payload.manifestUrl ?? payload.manifest_url ?? ''),
      String(payload.apiKey ?? payload.api_key ?? ''),
      String(payload.modelName ?? payload.model_name ?? ''),
      alias === null || alias === undefined || alias === '' ? undefined : String(alias),
    );
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MlStudioBody(VisionModelDeleteRequest) - usuwa model z rejestru vision.
   * payload: { modelName }. Zwraca { ok, error }. */
  mlStudioVisionModelDeleteRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeMlStudioVisionModelDeleteRequest(
      String(payload.modelName ?? payload.model_name ?? ''),
    );
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /**
   * MessageBody::MlStudioBody(RecogDatasetRegisterRequest) - rejestruje dataset
   * COCO przez ŚCIEŻKĘ do katalogu na serwerze (duże zbiory obrazów ponad limit
   * ramki WS). payload: { projectId, name, path }.
   */
  mlStudioRecogDatasetRegisterRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeMlStudioRecogDatasetRegisterRequest(
      String(payload.projectId ?? payload.project_id ?? ''),
      String(payload.name ?? ''),
      String(payload.path ?? ''),
    );
    return _wasm.encodeEnvelopeDirect(
      BigInt(correlationId),
      BigInt(sequence),
      _messageKind.META_HEARTBEAT,
      body,
    );
  },

  /**
   * MessageBody::MlStudioBody(RecogStageMediaRequest) - jeden fragment surowego
   * pliku media (obraz/wideo) wgrywanego do staging projektu recognition.
   * payload: { projectId, filename, uploadId, seq, totalChunks, bytes }.
   */
  mlStudioRecogStageMediaRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeMlStudioRecogStageMediaRequest(
      String(payload.projectId ?? payload.project_id ?? ''),
      String(payload.filename ?? ''),
      String(payload.uploadId ?? payload.upload_id ?? ''),
      Number(payload.seq ?? 0) >>> 0,
      Number(payload.totalChunks ?? payload.total_chunks ?? 0) >>> 0,
      payload.bytes instanceof Uint8Array ? payload.bytes : new Uint8Array(payload.bytes ?? []),
    );
    return _wasm.encodeEnvelopeDirect(
      BigInt(correlationId),
      BigInt(sequence),
      _messageKind.META_HEARTBEAT,
      body,
    );
  },

  /**
   * MessageBody::MlStudioBody(RecogBuildDatasetRequest) - buduje dataset COCO z
   * wcześniej wgranych plików staging (kopia obrazów, dekodowanie HEIC, ekstrakcja
   * klatek wideo). payload: { projectId, datasetName, fps, sourceDir? }. Gdy
   * sourceDir jest podane, Core skanuje ten katalog na serwerze rekurencyjnie
   * zamiast staging.
   */
  mlStudioRecogBuildDatasetRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const sourceDir = payload.sourceDir ?? payload.source_dir ?? '';
    const body = requests.encodeMlStudioRecogBuildDatasetRequest(
      String(payload.projectId ?? payload.project_id ?? ''),
      String(payload.datasetName ?? payload.dataset_name ?? ''),
      Number(payload.fps ?? 5) >>> 0,
      sourceDir ? String(sourceDir) : undefined,
    );
    return _wasm.encodeEnvelopeDirect(
      BigInt(correlationId),
      BigInt(sequence),
      _messageKind.META_HEARTBEAT,
      body,
    );
  },

  /**
   * MessageBody::MlStudioBody(RecogBuildStatusRequest) - polling postępu
   * asynchronicznej budowy datasetu COCO. payload: { buildId }. Zwraca status
   * (running|succeeded|failed), licznik plików/klatek i dataset po sukcesie.
   */
  mlStudioRecogBuildStatusRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeMlStudioRecogBuildStatusRequest(
      String(payload.buildId ?? payload.build_id ?? ''),
    );
    return _wasm.encodeEnvelopeDirect(
      BigInt(correlationId),
      BigInt(sequence),
      _messageKind.META_HEARTBEAT,
      body,
    );
  },

  /**
   * MessageBody::MlStudioBody(RecogAutolabelRequest) - auto-etykietuje cały dataset
   * COCO wbudowanym detektorem RF-DETR (ADR). payload: { datasetId, threshold, mode }
   * (mode: 'only_empty'|'overwrite'). Zwraca jobId do pollingu statusu.
   */
  mlStudioRecogAutolabelRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeMlStudioRecogAutolabelRequest(
      String(payload.datasetId ?? payload.dataset_id ?? ''),
      Number(payload.threshold ?? 0.5),
      String(payload.mode ?? 'only_empty'),
    );
    return _wasm.encodeEnvelopeDirect(
      BigInt(correlationId),
      BigInt(sequence),
      _messageKind.META_HEARTBEAT,
      body,
    );
  },

  /**
   * MessageBody::MlStudioBody(RecogAutolabelStatusRequest) - polling postępu
   * asynchronicznego auto-etykietowania. payload: { jobId }. Zwraca status
   * (running|succeeded|failed), licznik obrazów i łączną liczbę detekcji.
   */
  mlStudioRecogAutolabelStatusRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeMlStudioRecogAutolabelStatusRequest(
      String(payload.jobId ?? payload.job_id ?? ''),
    );
    return _wasm.encodeEnvelopeDirect(
      BigInt(correlationId),
      BigInt(sequence),
      _messageKind.META_HEARTBEAT,
      body,
    );
  },

  /**
   * MessageBody::MlStudioBody(FtExportRequest) - startuje ASYNCHRONICZNY eksport
   * wytrenowanego modelu FT do GGUF. Odpowiedź wraca natychmiast ze statusem
   * 'running'; postęp odpytuj przez mlStudioFtExportStatusRequest.
   * payload: { modelId, outtype } (outtype: 'f16'|'q8_0').
   */
  mlStudioFtExportRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeMlStudioFtExportRequest(
      String(payload.modelId ?? payload.model_id ?? ''),
      String(payload.outtype ?? 'q8_0'),
    );
    return _wasm.encodeEnvelopeDirect(
      BigInt(correlationId),
      BigInt(sequence),
      _messageKind.META_HEARTBEAT,
      body,
    );
  },

  /**
   * MessageBody::MlStudioBody(FtExportStatusRequest) - polling postępu eksportu
   * GGUF. Zwraca status + ggufPath + sizeBytes po sukcesie.
   * payload: { modelId }.
   */
  mlStudioFtExportStatusRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeMlStudioFtExportStatusRequest(
      String(payload.modelId ?? payload.model_id ?? ''),
    );
    return _wasm.encodeEnvelopeDirect(
      BigInt(correlationId),
      BigInt(sequence),
      _messageKind.META_HEARTBEAT,
      body,
    );
  },

  /**
   * MessageBody::MlStudioBody(FtDeployRequest) - DEPLOY wytrenowanego modelu FT
   * (lokalny GGUF po eksporcie) jako embedded serwisu inferencji llama.cpp.
   * Domyka cykl FT: trenuj→eksportuj→DEPLOY→używaj. Odpowiedź zawiera modelName
   * (alias w routingu /v1) + status ('deploying'|'failed').
   * payload: { modelId }.
   */
  mlStudioFtDeployRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeMlStudioFtDeployRequest(
      String(payload.modelId ?? payload.model_id ?? ''),
      String(payload.targetNodeId ?? payload.target_node_id ?? ''),
    );
    return _wasm.encodeEnvelopeDirect(
      BigInt(correlationId),
      BigInt(sequence),
      _messageKind.META_HEARTBEAT,
      body,
    );
  },

  /**
   * MessageBody::MlStudioBody(FtChatRequest). Zapytanie do wdrożonego modelu FT
   * (test/„użyj"). Gdy model żyje na innym węźle mesh, Core proxuje przez MlChat.
   * payload: { modelId, message, maxTokens? }
   */
  mlStudioFtChatRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeMlStudioFtChatRequest(
      String(payload.modelId ?? payload.model_id ?? ''),
      String(payload.message ?? ''),
      Number(payload.maxTokens ?? payload.max_tokens ?? 256),
    );
    return _wasm.encodeEnvelopeDirect(
      BigInt(correlationId),
      BigInt(sequence),
      _messageKind.META_HEARTBEAT,
      body,
    );
  },

  /**
   * MessageBody::MlStudioBody(ProjectExportStartRequest) - starts a background job
   * that packs the whole ML Studio project (datasets, classes, optional models and
   * history) into an archive. Poll progress via mlStudioProjectExportStatusRequest.
   * payload: { projectId, includeModels, includeHistory }.
   */
  mlStudioProjectExportStartRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeMlStudioProjectExportStartRequest(
      String(payload.projectId ?? payload.project_id ?? ''),
      Boolean(payload.includeModels ?? payload.include_models ?? false),
      Boolean(payload.includeHistory ?? payload.include_history ?? false),
      Boolean(payload.speechOnly),
    );
    return _wasm.encodeEnvelopeDirect(
      BigInt(correlationId),
      BigInt(sequence),
      _messageKind.META_HEARTBEAT,
      body,
    );
  },

  /** MessageBody::MlStudioBody(ProjectExportStatusRequest). payload: { jobId }. */
  mlStudioProjectExportStatusRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeMlStudioProjectExportStatusRequest(
      String(payload.jobId ?? payload.job_id ?? ''),
    );
    return _wasm.encodeEnvelopeDirect(
      BigInt(correlationId),
      BigInt(sequence),
      _messageKind.META_HEARTBEAT,
      body,
    );
  },

  /**
   * MessageBody::MlStudioBody(ProjectImportUploadChunkRequest) - one fragment of a
   * multi-GB project archive. The client splits the file into seq (0..totalChunks)
   * parts under a shared uploadId. payload: { uploadId, seq, totalChunks, filename, bytes }.
   */
  mlStudioProjectImportUploadChunkRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const raw = payload.bytes;
    const bytes = raw instanceof Uint8Array ? raw : new Uint8Array(raw ?? []);
    const body = requests.encodeMlStudioProjectImportUploadChunkRequest(
      String(payload.uploadId ?? payload.upload_id ?? ''),
      (payload.seq ?? 0) >>> 0,
      (payload.totalChunks ?? payload.total_chunks ?? 0) >>> 0,
      String(payload.filename ?? ''),
      bytes,
    );
    return _wasm.encodeEnvelopeDirect(
      BigInt(correlationId),
      BigInt(sequence),
      _messageKind.META_HEARTBEAT,
      body,
    );
  },

  /** MessageBody::MlStudioBody(ProjectImportUploadStatusRequest). payload: { uploadId }. */
  mlStudioProjectImportUploadStatusRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeMlStudioProjectImportUploadStatusRequest(
      String(payload.uploadId ?? payload.upload_id ?? ''),
    );
    return _wasm.encodeEnvelopeDirect(
      BigInt(correlationId),
      BigInt(sequence),
      _messageKind.META_HEARTBEAT,
      body,
    );
  },

  /** MessageBody::MlStudioBody(ProjectImportPreviewRequest). payload: { uploadId }. */
  mlStudioProjectImportPreviewRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeMlStudioProjectImportPreviewRequest(
      String(payload.uploadId ?? payload.upload_id ?? ''),
    );
    return _wasm.encodeEnvelopeDirect(
      BigInt(correlationId),
      BigInt(sequence),
      _messageKind.META_HEARTBEAT,
      body,
    );
  },

  /**
   * MessageBody::MlStudioBody(ProjectImportApplyRequest) - commits an uploaded
   * archive. mode: 'new_project' | 'merge'. The three optional apply fields encode
   * as undefined (None) when absent, NOT empty string.
   * payload: { uploadId, mode, nameOverride?, targetProjectId?, targetDatasetId? }.
   */
  mlStudioProjectImportApplyRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const nameOverride = payload.nameOverride ?? payload.name_override;
    const targetProjectId = payload.targetProjectId ?? payload.target_project_id;
    const targetDatasetId = payload.targetDatasetId ?? payload.target_dataset_id;
    const body = requests.encodeMlStudioProjectImportApplyRequest(
      String(payload.uploadId ?? payload.upload_id ?? ''),
      String(payload.mode ?? ''),
      nameOverride != null && nameOverride !== '' ? String(nameOverride) : undefined,
      targetProjectId != null && targetProjectId !== '' ? String(targetProjectId) : undefined,
      targetDatasetId != null && targetDatasetId !== '' ? String(targetDatasetId) : undefined,
    );
    return _wasm.encodeEnvelopeDirect(
      BigInt(correlationId),
      BigInt(sequence),
      _messageKind.META_HEARTBEAT,
      body,
    );
  },

  /** MessageBody::MlStudioBody(ProjectImportStatusRequest). payload: { jobId }. */
  mlStudioProjectImportStatusRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeMlStudioProjectImportStatusRequest(
      String(payload.jobId ?? payload.job_id ?? ''),
    );
    return _wasm.encodeEnvelopeDirect(
      BigInt(correlationId),
      BigInt(sequence),
      _messageKind.META_HEARTBEAT,
      body,
    );
  },

  /** MessageBody::MlStudioBody(ProjectImportCancelRequest). payload: { uploadId }. */
  mlStudioProjectImportCancelRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeMlStudioProjectImportCancelRequest(
      String(payload.uploadId ?? payload.upload_id ?? ''),
    );
    return _wasm.encodeEnvelopeDirect(
      BigInt(correlationId),
      BigInt(sequence),
      _messageKind.META_HEARTBEAT,
      body,
    );
  },

  /**
   * MessageBody::MlStudioBody(RecordingsListRequest) - lists recordings filtered by
   * camera and time range (unix ms). Absent filters encode as undefined (None).
   * `sourceNodeId` names a paired node to list from; absent = local node.
   * payload: { cameraId?, dateFromMs?, dateToMs?, limit, sourceNodeId? }.
   */
  mlStudioRecordingsListRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const cameraId = payload.cameraId ?? payload.camera_id;
    const dateFromMs = payload.dateFromMs ?? payload.date_from_ms;
    const dateToMs = payload.dateToMs ?? payload.date_to_ms;
    const sourceNodeId = payload.sourceNodeId ?? payload.source_node_id;
    const body = requests.encodeMlStudioRecordingsListRequest(
      cameraId != null && cameraId !== '' ? String(cameraId) : undefined,
      dateFromMs != null ? Number(dateFromMs) : undefined,
      dateToMs != null ? Number(dateToMs) : undefined,
      (payload.limit ?? 0) >>> 0,
      sourceNodeId != null && sourceNodeId !== '' ? String(sourceNodeId) : undefined,
    );
    return _wasm.encodeEnvelopeDirect(
      BigInt(correlationId),
      BigInt(sequence),
      _messageKind.META_HEARTBEAT,
      body,
    );
  },

  /**
   * MessageBody::MlStudioBody(RecogImportRecordingsRequest) - imports recordings into
   * a recognition dataset: extracts frames at fps, optional autolabel. collision:
   * 'suffix' | 'skip'. `sourceNodeId` pulls the clips from a paired node; absent =
   * local node. payload: { projectId, datasetId, recordingRefs, fps, autolabel,
   * collision, sourceNodeId? }.
   */
  mlStudioRecogImportRecordingsRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const refs = Array.isArray(payload.recordingRefs ?? payload.recording_refs)
      ? (payload.recordingRefs ?? payload.recording_refs).map((r) => String(r))
      : [];
    const sourceNodeId = payload.sourceNodeId ?? payload.source_node_id;
    const body = requests.encodeMlStudioRecogImportRecordingsRequest(
      String(payload.projectId ?? payload.project_id ?? ''),
      String(payload.datasetId ?? payload.dataset_id ?? ''),
      refs,
      (payload.fps ?? 5) >>> 0,
      Boolean(payload.autolabel ?? false),
      String(payload.collision ?? 'suffix'),
      sourceNodeId != null && sourceNodeId !== '' ? String(sourceNodeId) : undefined,
    );
    return _wasm.encodeEnvelopeDirect(
      BigInt(correlationId),
      BigInt(sequence),
      _messageKind.META_HEARTBEAT,
      body,
    );
  },

  /** MessageBody::MlStudioBody(RecogImportRecordingsStatusRequest). payload: { jobId }. */
  mlStudioRecogImportRecordingsStatusRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeMlStudioRecogImportRecordingsStatusRequest(
      String(payload.jobId ?? payload.job_id ?? ''),
    );
    return _wasm.encodeEnvelopeDirect(
      BigInt(correlationId),
      BigInt(sequence),
      _messageKind.META_HEARTBEAT,
      body,
    );
  },

  /**
   * MessageBody::MlStudioBody(RemoteImportPreviewRequest) - fetches ONLY the remote
   * share manifest from an unpaired instance for a cheap preview (no archive
   * download). payload: { url, apiKey }.
   */
  mlStudioRemoteImportPreviewRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeMlStudioRemoteImportPreviewRequest(
      String(payload.url ?? ''),
      String(payload.apiKey ?? payload.api_key ?? ''),
    );
    return _wasm.encodeEnvelopeDirect(
      BigInt(correlationId),
      BigInt(sequence),
      _messageKind.META_HEARTBEAT,
      body,
    );
  },

  /**
   * MessageBody::MlStudioBody(RemoteImportStartRequest) - downloads the remote
   * archive and imports it as a NEW local project. payload: { url, apiKey, nameOverride? }.
   */
  mlStudioRemoteImportStartRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const nameOverride = payload.nameOverride ?? payload.name_override;
    const body = requests.encodeMlStudioRemoteImportStartRequest(
      String(payload.url ?? ''),
      String(payload.apiKey ?? payload.api_key ?? ''),
      nameOverride == null ? undefined : String(nameOverride),
    );
    return _wasm.encodeEnvelopeDirect(
      BigInt(correlationId),
      BigInt(sequence),
      _messageKind.META_HEARTBEAT,
      body,
    );
  },

  /** MessageBody::MlStudioBody(RemoteImportStatusRequest). payload: { jobId }. */
  mlStudioRemoteImportStatusRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeMlStudioRemoteImportStatusRequest(
      String(payload.jobId ?? payload.job_id ?? ''),
    );
    return _wasm.encodeEnvelopeDirect(
      BigInt(correlationId),
      BigInt(sequence),
      _messageKind.META_HEARTBEAT,
      body,
    );
  },

  /**
   * MessageBody::SkillsBody(ListRequest) - UserSession. Skills registry list
   * with optional tag/source/status filters.
   * payload: { tag?, source?, status? }
   */
  skillsListRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeSkillsListRequest(
      payload.tag ?? null,
      payload.source ?? null,
      payload.status ?? null,
    );
    return _wasm.encodeEnvelopeDirect(
      BigInt(correlationId),
      BigInt(sequence),
      _messageKind.META_HEARTBEAT,
      body,
    );
  },

  skillsDetailRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeSkillsDetailRequest(String(payload.skillId ?? payload.skill_id ?? ''));
    return _wasm.encodeEnvelopeDirect(
      BigInt(correlationId),
      BigInt(sequence),
      _messageKind.META_HEARTBEAT,
      body,
    );
  },

  skillsUpsertRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeSkillsUpsertRequest(
      typeof payload.skillJson === 'string' ? payload.skillJson : JSON.stringify(payload.skill ?? payload),
    );
    return _wasm.encodeEnvelopeDirect(
      BigInt(correlationId),
      BigInt(sequence),
      _messageKind.META_HEARTBEAT,
      body,
    );
  },

  skillsDeleteRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeSkillsDeleteRequest(String(payload.skillId ?? payload.skill_id ?? ''));
    return _wasm.encodeEnvelopeDirect(
      BigInt(correlationId),
      BigInt(sequence),
      _messageKind.META_HEARTBEAT,
      body,
    );
  },

  skillsForkRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeSkillsForkRequest(
      String(payload.skillId ?? payload.skill_id ?? ''),
      String(payload.newName ?? payload.new_name ?? ''),
    );
    return _wasm.encodeEnvelopeDirect(
      BigInt(correlationId),
      BigInt(sequence),
      _messageKind.META_HEARTBEAT,
      body,
    );
  },

  /**
   * MessageBody::SkillsBody(HubSearchRequest) - Admin. Search the configured
   * GitHub taps (or one given source) for importable skills.
   * payload: { query, source? }
   */
  skillsHubSearchRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeSkillsHubSearchRequest(
      String(payload.query ?? ''),
      payload.source != null && payload.source !== '' ? String(payload.source) : null,
    );
    return _wasm.encodeEnvelopeDirect(
      BigInt(correlationId),
      BigInt(sequence),
      _messageKind.META_HEARTBEAT,
      body,
    );
  },

  /**
   * MessageBody::SkillsBody(HubImportRequest) - Admin. Fetch a skill from a
   * GitHub repo path or a direct SKILL.md URL into quarantine + scan it.
   * payload: { source, gitRef? }
   */
  skillsHubImportRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const ref = payload.gitRef ?? payload.git_ref;
    const body = requests.encodeSkillsHubImportRequest(
      String(payload.source ?? ''),
      ref != null && ref !== '' ? String(ref) : null,
    );
    return _wasm.encodeEnvelopeDirect(
      BigInt(correlationId),
      BigInt(sequence),
      _messageKind.META_HEARTBEAT,
      body,
    );
  },

  skillsHubApproveRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeSkillsHubApproveRequest(String(payload.skillId ?? payload.skill_id ?? ''));
    return _wasm.encodeEnvelopeDirect(
      BigInt(correlationId),
      BigInt(sequence),
      _messageKind.META_HEARTBEAT,
      body,
    );
  },

  skillsHubRejectRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeSkillsHubRejectRequest(String(payload.skillId ?? payload.skill_id ?? ''));
    return _wasm.encodeEnvelopeDirect(
      BigInt(correlationId),
      BigInt(sequence),
      _messageKind.META_HEARTBEAT,
      body,
    );
  },

  /**
   * MessageBody::SkillsBody(CuratorRunRequest) - Admin. Run a curator review pass:
   * the auxiliary model proposes merge/umbrella/archive actions over the skill
   * index (no mutation). Returns { proposalJson, snapshotId }.
   */
  skillsCuratorRunRequest(correlationId, _payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeSkillsCuratorRunRequest();
    return _wasm.encodeEnvelopeDirect(
      BigInt(correlationId),
      BigInt(sequence),
      _messageKind.META_HEARTBEAT,
      body,
    );
  },

  /**
   * MessageBody::SkillsBody(CuratorApplyRequest) - Admin. Apply an admin-approved
   * subset of a curator proposal against its snapshot.
   * payload: { snapshotId, approvedActions: number[] }
   */
  skillsCuratorApplyRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const approved = Array.isArray(payload.approvedActions) ? payload.approvedActions : [];
    const body = requests.encodeSkillsCuratorApplyRequest(
      String(payload.snapshotId ?? payload.snapshot_id ?? ''),
      JSON.stringify(approved),
    );
    return _wasm.encodeEnvelopeDirect(
      BigInt(correlationId),
      BigInt(sequence),
      _messageKind.META_HEARTBEAT,
      body,
    );
  },

  /**
   * MessageBody::SkillsBody(CuratorRollbackRequest) - Admin. Restore the captured
   * pre-apply rows of an applied snapshot.
   * payload: { snapshotId }
   */
  skillsCuratorRollbackRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeSkillsCuratorRollbackRequest(
      String(payload.snapshotId ?? payload.snapshot_id ?? ''),
    );
    return _wasm.encodeEnvelopeDirect(
      BigInt(correlationId),
      BigInt(sequence),
      _messageKind.META_HEARTBEAT,
      body,
    );
  },

  /**
   * MessageBody::AgentsBody(ListRequest) - UserSession. Agents registry list
   * with optional enabled/routable filters (booleans or null = no filter).
   * payload: { enabled?, routable? }
   */
  agentsListRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeAgentsListRequest(
      typeof payload.enabled === 'boolean' ? payload.enabled : null,
      typeof payload.routable === 'boolean' ? payload.routable : null,
    );
    return _wasm.encodeEnvelopeDirect(
      BigInt(correlationId),
      BigInt(sequence),
      _messageKind.META_HEARTBEAT,
      body,
    );
  },

  agentsDetailRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeAgentsDetailRequest(String(payload.agentId ?? payload.agent_id ?? ''));
    return _wasm.encodeEnvelopeDirect(
      BigInt(correlationId),
      BigInt(sequence),
      _messageKind.META_HEARTBEAT,
      body,
    );
  },

  agentsUpsertRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeAgentsUpsertRequest(
      typeof payload.agentJson === 'string' ? payload.agentJson : JSON.stringify(payload.agent ?? payload),
    );
    return _wasm.encodeEnvelopeDirect(
      BigInt(correlationId),
      BigInt(sequence),
      _messageKind.META_HEARTBEAT,
      body,
    );
  },

  agentsDeleteRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeAgentsDeleteRequest(String(payload.agentId ?? payload.agent_id ?? ''));
    return _wasm.encodeEnvelopeDirect(
      BigInt(correlationId),
      BigInt(sequence),
      _messageKind.META_HEARTBEAT,
      body,
    );
  },

  agentRunsListRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const agentId = payload.agentId ?? payload.agent_id;
    const parentRunId = payload.parentRunId ?? payload.parent_run_id;
    const body = requests.encodeAgentRunsListRequest(
      agentId ? String(agentId) : null,
      payload.status ? String(payload.status) : null,
      parentRunId ? String(parentRunId) : null,
    );
    return _wasm.encodeEnvelopeDirect(
      BigInt(correlationId),
      BigInt(sequence),
      _messageKind.META_HEARTBEAT,
      body,
    );
  },

  agentRunDetailRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeAgentRunDetailRequest(String(payload.runId ?? payload.run_id ?? ''));
    return _wasm.encodeEnvelopeDirect(
      BigInt(correlationId),
      BigInt(sequence),
      _messageKind.META_HEARTBEAT,
      body,
    );
  },

  toolsCatalogRequest(correlationId, _payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeToolsCatalogRequest();
    return _wasm.encodeEnvelopeDirect(
      BigInt(correlationId),
      BigInt(sequence),
      _messageKind.META_HEARTBEAT,
      body,
    );
  },

  /**
   * MessageBody::AgentsBody(RunCancelRequest) - UserSession. Cancels one live
   * run (ACL: run principal or admin). payload: { runId }
   */
  agentRunCancelRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeAgentRunCancelRequest(String(payload.runId ?? payload.run_id ?? ''));
    return _wasm.encodeEnvelopeDirect(
      BigInt(correlationId),
      BigInt(sequence),
      _messageKind.META_HEARTBEAT,
      body,
    );
  },

  /**
   * MessageBody::AgentsBody(RunStartRequest) - UserSession. Starts a playground
   * run for one agent with a free-form prompt. Response:
   * AgentRunStartResponse { runId }. payload: { agentId, prompt }
   */
  agentRunStartRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeAgentRunStartRequest(
      String(payload.agentId ?? payload.agent_id ?? ''),
      String(payload.prompt ?? ''),
    );
    return _wasm.encodeEnvelopeDirect(
      BigInt(correlationId),
      BigInt(sequence),
      _messageKind.META_HEARTBEAT,
      body,
    );
  },

  /**
   * MessageBody::AgentsBody(BuilderAssistRequest) - Admin. One turn of the
   * agent-builder assistant. `messages` is the full chat transcript
   * [{role:'user'|'assistant', content}]. Response: AgentBuilderAssistResponse
   * { resultJson } where resultJson = {"reply", "proposal"|null}.
   * payload: { messagesJson } or { messages }
   */
  agentBuilderAssistRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const messagesJson = typeof payload.messagesJson === 'string'
      ? payload.messagesJson
      : JSON.stringify(payload.messages ?? []);
    const body = requests.encodeAgentBuilderAssistRequest(messagesJson);
    return _wasm.encodeEnvelopeDirect(
      BigInt(correlationId),
      BigInt(sequence),
      _messageKind.META_HEARTBEAT,
      body,
    );
  },

  /**
   * MessageBody::AgentsBody(RunEventsSubscribeRequest) - UserSession. Long-lived
   * stream of AgentRunEvent frames for a scope. payload: { scopeKind:
   * 'session'|'run', scopeId }. Use via ApiBinary.subscribe - the stream stays
   * open until cancel/disconnect.
   */
  agentRunEventsSubscribeRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeAgentRunEventsSubscribeRequest(
      String(payload.scopeKind ?? payload.scope_kind ?? 'session'),
      String(payload.scopeId ?? payload.scope_id ?? ''),
    );
    return _wasm.encodeEnvelopeDirect(
      BigInt(correlationId),
      BigInt(sequence),
      _messageKind.META_HEARTBEAT,
      body,
    );
  },

  /**
   * MessageBody::AgentsBody(RunReplyRequest) - UserSession. Odpowiedź operatora
   * na pytanie agenta (core.ask_user). payload: { runId, questionId, answer }
   */
  agentRunReplyRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeAgentRunReplyRequest(
      String(payload.runId ?? payload.run_id ?? ''),
      String(payload.questionId ?? payload.question_id ?? ''),
      String(payload.answer ?? ''),
    );
    return _wasm.encodeEnvelopeDirect(
      BigInt(correlationId),
      BigInt(sequence),
      _messageKind.META_HEARTBEAT,
      body,
    );
  },

  /**
   * MessageBody::AgentsBody(PermissionReplyRequest) - UserSession. Decyzja
   * operatora o zgodzie na narzędzie. payload: { runId, requestId, decision }
   */
  agentPermissionReplyRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeAgentPermissionReplyRequest(
      String(payload.runId ?? payload.run_id ?? ''),
      String(payload.requestId ?? payload.request_id ?? ''),
      String(payload.decision ?? ''),
    );
    return _wasm.encodeEnvelopeDirect(
      BigInt(correlationId),
      BigInt(sequence),
      _messageKind.META_HEARTBEAT,
      body,
    );
  },

  syncConflictsListRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeSyncConflictsListRequest(
      String(payload.orgId ?? payload.org_id ?? 'org-default'),
      String(payload.addonId ?? payload.addon_id ?? ''),
      String(payload.status ?? 'open'),
      Number(payload.limit ?? 100) >>> 0,
    );
    return _wasm.encodeEnvelopeDirect(
      BigInt(correlationId),
      BigInt(sequence),
      _messageKind.META_HEARTBEAT,
      body,
    );
  },

  syncConflictResolveRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeSyncConflictResolveRequest(
      String(payload.orgId ?? payload.org_id ?? 'org-default'),
      String(payload.addonId ?? payload.addon_id ?? ''),
      String(payload.operationId ?? payload.operation_id ?? ''),
      String(payload.resolution ?? ''),
    );
    return _wasm.encodeEnvelopeDirect(
      BigInt(correlationId),
      BigInt(sequence),
      _messageKind.META_HEARTBEAT,
      body,
    );
  },

  syncStorageReportRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeSyncStorageReportRequest();
    return _wasm.encodeEnvelopeDirect(
      BigInt(correlationId),
      BigInt(sequence),
      _messageKind.META_HEARTBEAT,
      body,
    );
  },

  /**
   * MessageBody::AuditLogExportRequest - Admin. Eksport CSV z filtrami
   * (max 100_000 wierszy). payload: { person?, kind?, severity?, userId?, addonId?, action?, fromDate?, toDate?, search? }
   */
  auditLogExportRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeAuditLogExportRequest(payload);
    return _wasm.encodeEnvelopeDirect(
      BigInt(correlationId),
      BigInt(sequence),
      _messageKind.META_HEARTBEAT,
      body,
    );
  },

  /**
   * MessageBody::AuditLogCleanupRequest - Admin. Usuwa wpisy starsze niz
   * `keepDays` dni. payload: { keepDays }
   */
  auditLogCleanupRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeAuditLogCleanupRequest(Number(payload.keepDays ?? 90) >>> 0);
    return _wasm.encodeEnvelopeDirect(
      BigInt(correlationId),
      BigInt(sequence),
      _messageKind.META_HEARTBEAT,
      body,
    );
  },

  // =============================================================================
  // Addon permissions + OAuth (migracja 38)
  // =============================================================================

  /** MessageBody::AddonDetailRequest - szczegoly addona (perms + oauth providers). */
  addonDetailRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeAddonDetailRequest(String(payload.addonId ?? ''));
    return _wasm.encodeEnvelopeDirect(
      BigInt(correlationId),
      BigInt(sequence),
      _messageKind.META_HEARTBEAT,
      body,
    );
  },

  /** MessageBody::AddonVisibilityListRequest - widocznosc per grupa. */
  addonVisibilityListRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeAddonVisibilityListRequest(String(payload.addonId ?? ''));
    return _wasm.encodeEnvelopeDirect(
      BigInt(correlationId),
      BigInt(sequence),
      _messageKind.META_HEARTBEAT,
      body,
    );
  },

  /** MessageBody::AddonVisibilitySetRequest - ustawia widocznosc per grupa. */
  addonVisibilitySetRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeAddonVisibilitySetRequest(
      String(payload.addonId ?? ''),
      String(payload.groupId ?? ''),
      Boolean(payload.visible),
    );
    return _wasm.encodeEnvelopeDirect(
      BigInt(correlationId),
      BigInt(sequence),
      _messageKind.META_HEARTBEAT,
      body,
    );
  },

  /** MessageBody::AddonAdminOnlySetRequest - przelacza admin_only dla addona. */
  addonAdminOnlySetRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeAddonAdminOnlySetRequest(
      String(payload.addonId ?? ''),
      Boolean(payload.adminOnly),
    );
    return _wasm.encodeEnvelopeDirect(
      BigInt(correlationId),
      BigInt(sequence),
      _messageKind.META_HEARTBEAT,
      body,
    );
  },

  /** MessageBody::AddonShowInCatalogSetRequest - przelacza show_in_catalog. */
  addonShowInCatalogSetRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeAddonShowInCatalogSetRequest(
      String(payload.addonId ?? ''),
      Boolean(payload.showInCatalog),
    );
    return _wasm.encodeEnvelopeDirect(
      BigInt(correlationId),
      BigInt(sequence),
      _messageKind.META_HEARTBEAT,
      body,
    );
  },

  /** MessageBody::AddonPermissionCatalogRequest - lista deklaracji uprawnien. */
  addonPermissionCatalogRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeAddonPermissionCatalogRequest(String(payload.addonId ?? ''));
    return _wasm.encodeEnvelopeDirect(
      BigInt(correlationId),
      BigInt(sequence),
      _messageKind.META_HEARTBEAT,
      body,
    );
  },

  /** MessageBody::AddonPermissionMatrixRequest - aktualna macierz grantow + defaults. */
  addonPermissionMatrixRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeAddonPermissionMatrixRequest(String(payload.addonId ?? ''));
    return _wasm.encodeEnvelopeDirect(
      BigInt(correlationId),
      BigInt(sequence),
      _messageKind.META_HEARTBEAT,
      body,
    );
  },

  /** MessageBody::AddonPermissionSetRequest - set grant dla (user|group). */
  addonPermissionSetRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeAddonPermissionSetRequest(
      String(payload.addonId ?? ''),
      String(payload.subjectType ?? 'user'),
      String(payload.subjectId ?? ''),
      String(payload.permissionId ?? ''),
      String(payload.grantMode ?? 'inherit'),
    );
    return _wasm.encodeEnvelopeDirect(
      BigInt(correlationId),
      BigInt(sequence),
      _messageKind.META_HEARTBEAT,
      body,
    );
  },

  /** MessageBody::AddonPermissionDefaultSetRequest - domyslny grant dla addona. */
  addonPermissionDefaultSetRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeAddonPermissionDefaultSetRequest(
      String(payload.addonId ?? ''),
      String(payload.permissionId ?? ''),
      String(payload.grantMode ?? 'deny'),
    );
    return _wasm.encodeEnvelopeDirect(
      BigInt(correlationId),
      BigInt(sequence),
      _messageKind.META_HEARTBEAT,
      body,
    );
  },

  /** MessageBody::AddonPermissionCheckRequest - sprawdz efektywny grant. */
  addonPermissionCheckRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const userId = payload.userId == null ? null : String(payload.userId);
    const body = requests.encodeAddonPermissionCheckRequest(
      String(payload.addonId ?? ''),
      String(payload.permissionId ?? ''),
      userId,
    );
    return _wasm.encodeEnvelopeDirect(
      BigInt(correlationId),
      BigInt(sequence),
      _messageKind.META_HEARTBEAT,
      body,
    );
  },

  /** Subscribe - an approved addon client module. payload: { addonId, sha256 (Uint8Array) }. Chunks = AddonClientModuleChunk, the last one as the end body. */
  addonClientModuleRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeAddonClientModuleRequest(String(payload.addonId ?? ''), payload.sha256);
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::AddonOAuthConfigListRequest - lista konfiguracji (zero secretow). */
  addonOAuthConfigListRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeAddonOAuthConfigListRequest(String(payload.addonId ?? ''));
    return _wasm.encodeEnvelopeDirect(
      BigInt(correlationId),
      BigInt(sequence),
      _messageKind.META_HEARTBEAT,
      body,
    );
  },

  /** MessageBody::AddonOAuthConfigSetRequest - zapis konfiguracji (secret opcjonalny). */
  addonOAuthConfigSetRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const secret = payload.clientSecret == null ? null : String(payload.clientSecret);
    const body = requests.encodeAddonOAuthConfigSetRequest(
      String(payload.addonId ?? ''),
      String(payload.providerId ?? ''),
      String(payload.clientId ?? ''),
      secret,
      String(payload.redirectUri ?? ''),
      Boolean(payload.enabled),
      String(payload.oauthMode ?? payload.oauth_mode ?? 'individual'),
    );
    return _wasm.encodeEnvelopeDirect(
      BigInt(correlationId),
      BigInt(sequence),
      _messageKind.META_HEARTBEAT,
      body,
    );
  },

  /** MessageBody::AddonOAuthConfigClearSecretRequest - usun wylacznie secret. */
  addonOAuthConfigClearSecretRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeAddonOAuthConfigClearSecretRequest(
      String(payload.addonId ?? ''),
      String(payload.providerId ?? ''),
    );
    return _wasm.encodeEnvelopeDirect(
      BigInt(correlationId),
      BigInt(sequence),
      _messageKind.META_HEARTBEAT,
      body,
    );
  },

  /** MessageBody::AddonOAuthAuthorizeStartRequest - inicjuje flow autoryzacji. */
  addonOAuthAuthorizeStartRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const redirectAfter = payload.redirectAfter == null ? null : String(payload.redirectAfter);
    const body = requests.encodeAddonOAuthAuthorizeStartRequest(
      String(payload.addonId ?? ''),
      String(payload.providerId ?? ''),
      String(payload.mode ?? 'individual'),
      redirectAfter,
    );
    return _wasm.encodeEnvelopeDirect(
      BigInt(correlationId),
      BigInt(sequence),
      _messageKind.META_HEARTBEAT,
      body,
    );
  },

  /** MessageBody::AddonOAuthLinkedAccountsRequest - lista polaczonych kont. */
  addonOAuthLinkedAccountsRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeAddonOAuthLinkedAccountsRequest(
      String(payload.addonId ?? ''),
      String(payload.scope ?? 'mine'),
    );
    return _wasm.encodeEnvelopeDirect(
      BigInt(correlationId),
      BigInt(sequence),
      _messageKind.META_HEARTBEAT,
      body,
    );
  },

  /** MessageBody::AddonOAuthRevokeRequest - unieważnij konto. */
  addonOAuthRevokeRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeAddonOAuthRevokeRequest(Number(payload.accountId ?? 0));
    return _wasm.encodeEnvelopeDirect(
      BigInt(correlationId),
      BigInt(sequence),
      _messageKind.META_HEARTBEAT,
      body,
    );
  },

  /** MessageBody::AddonOAuthReauthorizeRequest - nowy flow dla istniejacego konta. */
  addonOAuthReauthorizeRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeAddonOAuthReauthorizeRequest(Number(payload.accountId ?? 0));
    return _wasm.encodeEnvelopeDirect(
      BigInt(correlationId),
      BigInt(sequence),
      _messageKind.META_HEARTBEAT,
      body,
    );
  },

  /** MessageBody::AddonOAuthTestConnectionRequest - admin probes provider. */
  addonOAuthTestConnectionRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeAddonOAuthTestConnectionRequest(
      String(payload.addonId ?? payload.addon_id ?? ''),
      String(payload.providerId ?? payload.provider_id ?? ''),
    );
    return _wasm.encodeEnvelopeDirect(
      BigInt(correlationId),
      BigInt(sequence),
      _messageKind.META_HEARTBEAT,
      body,
    );
  },

  /** MessageBody::MyOAuthAccountsListRequest (unit) - konta biezacego usera. */
  myOAuthAccountsListRequest(correlationId, sequence = 1) {
    assertReady();
    const body = requests.encodeMyOAuthAccountsListRequest();
    return _wasm.encodeEnvelopeDirect(
      BigInt(correlationId),
      BigInt(sequence),
      _messageKind.META_HEARTBEAT,
      body,
    );
  },

  // =============================================================================
  // Addon lifecycle (toggle/install/uninstall/config/logs/tools/resources/network/reload)
  // =============================================================================

  /** MessageBody::AddonToggleRequest - wlacza/wylacza addon. */
  addonToggleRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeAddonToggleRequest(
      String(payload.addonId ?? ''),
      Boolean(payload.enabled),
    );
    return _wasm.encodeEnvelopeDirect(
      BigInt(correlationId),
      BigInt(sequence),
      _messageKind.META_HEARTBEAT,
      body,
    );
  },

  /** MessageBody::DeployVllmRecommendRequest - vLLM config recommend (CBOR passthrough). */
  deployVllmRecommendRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeDeployVllmRecommendRequest(JSON.stringify(payload));
    return _wasm.encodeEnvelopeDirect(
      BigInt(correlationId),
      BigInt(sequence),
      _messageKind.META_HEARTBEAT,
      body,
    );
  },

  /** MessageBody::SuggestServicePortRequest - first free host port for the deploy form. */
  suggestServicePortRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeSuggestServicePortRequest(JSON.stringify(payload));
    return _wasm.encodeEnvelopeDirect(
      BigInt(correlationId),
      BigInt(sequence),
      _messageKind.META_HEARTBEAT,
      body,
    );
  },

  /** MessageBody::AddonInstallRequest - instaluje addon z ZIP (Uint8Array content). */
  addonInstallRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const content = payload.content instanceof Uint8Array
      ? payload.content
      : new Uint8Array(payload.content ?? []);
    const body = requests.encodeAddonInstallRequest(
      String(payload.filename ?? 'addon.zip'),
      content,
    );
    return _wasm.encodeEnvelopeDirect(
      BigInt(correlationId),
      BigInt(sequence),
      _messageKind.META_HEARTBEAT,
      body,
    );
  },

  /** MessageBody::AddonUninstallRequest - odinstalowuje addon. */
  addonUninstallRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    // `acknowledgedNodes`: the peers the admin proceeds without, each with
    // its name retyped (wave-9b critic, MAJOR A).
    const acks = Array.isArray(payload.acknowledgedNodes) ? payload.acknowledgedNodes : [];
    const body = requests.encodeAddonUninstallRequestJson(JSON.stringify({
      addon_id: String(payload.addonId ?? ''),
      acknowledged_nodes: acks.map((a) => ({ node_id: String(a.nodeId ?? ''), confirm_name: String(a.confirmName ?? '') })),
    }));
    return _wasm.encodeEnvelopeDirect(
      BigInt(correlationId),
      BigInt(sequence),
      _messageKind.META_HEARTBEAT,
      body,
    );
  },

  /** MessageBody::AddonTeardownPlanRequest - podglad tego, co uninstall usunie. */
  addonTeardownPlanRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeAddonTeardownPlanRequest(String(payload.addonId ?? ''));
    return _wasm.encodeEnvelopeDirect(
      BigInt(correlationId),
      BigInt(sequence),
      _messageKind.META_HEARTBEAT,
      body,
    );
  },

  /** MessageBody::AddonTeardownStatusRequest - where the uninstall stands on the node that answers (forwarded per node). */
  addonTeardownStatusRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeAddonTeardownStatusRequest(String(payload.addonId ?? ''));
    return _wasm.encodeEnvelopeDirect(
      BigInt(correlationId),
      BigInt(sequence),
      _messageKind.META_HEARTBEAT,
      body,
    );
  },

  /** MessageBody::AddonTeardownArmRequest - arms the answering node's privilege channel for its teardown (n18a, mode B). payload: { addonId, sudoPassword } */
  addonTeardownArmRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const request = {
      addon_id: csText(payload.addonId ?? payload.addon_id),
      sudo_password: csText(payload.sudoPassword ?? payload.sudo_password),
    };
    const body = requests.encodeAddonTeardownArmRequest(JSON.stringify(request));
    return _wasm.encodeEnvelopeDirect(
      BigInt(correlationId),
      BigInt(sequence),
      _messageKind.META_HEARTBEAT,
      body,
    );
  },

  /** MessageBody::AddonTeardownDisarmRequest - drops the teardown password the answering node holds. payload: { addonId } */
  addonTeardownDisarmRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeAddonTeardownDisarmRequest(String(payload.addonId ?? ''));
    return _wasm.encodeEnvelopeDirect(
      BigInt(correlationId),
      BigInt(sequence),
      _messageKind.META_HEARTBEAT,
      body,
    );
  },

  /** MessageBody::AddonDisablePreviewRequest - what disabling the instance does on the answering node (n18d). */
  addonDisablePreviewRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeAddonDisablePreviewRequest(String(payload.addonId ?? ''));
    return _wasm.encodeEnvelopeDirect(
      BigInt(correlationId),
      BigInt(sequence),
      _messageKind.META_HEARTBEAT,
      body,
    );
  },

  /** MessageBody::AddonConfigGetRequest - schema + values (secret pola puste). */
  addonConfigGetRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeAddonConfigGetRequest(String(payload.addonId ?? ''));
    return _wasm.encodeEnvelopeDirect(
      BigInt(correlationId),
      BigInt(sequence),
      _messageKind.META_HEARTBEAT,
      body,
    );
  },

  /** MessageBody::AddonConfigSetRequest - zapisuje wartosci konfiguracji. */
  /** Installs one engine the addon declares as required, from its settings. */
  // wire: AddonRequirementInstallRequestBody
  addonRequirementInstallRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeAddonRequirementInstallRequest(
      String(payload.addonId ?? payload.addon_id ?? ''),
      String(payload.engineId ?? payload.engine_id ?? ''),
    );
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  addonConfigSetRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    // payload.values = { key: value } lub tablica [[k,v],...] - normalizujemy.
    const entries = Array.isArray(payload.values)
      ? payload.values
      : Object.entries(payload.values ?? {});
    const keys = entries.map((e) => String(e[0]));
    const vals = entries.map((e) => String(e[1]));
    const body = requests.encodeAddonConfigSetRequest(
      String(payload.addonId ?? ''),
      keys,
      vals,
    );
    return _wasm.encodeEnvelopeDirect(
      BigInt(correlationId),
      BigInt(sequence),
      _messageKind.META_HEARTBEAT,
      body,
    );
  },

  /** MessageBody::AddonLogsRequest - per-addon wpisy audytu z paginacja. */
  addonLogsRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeAddonLogsRequest(
      String(payload.addonId ?? ''),
      Number(payload.limit ?? 50),
      Number(payload.offset ?? 0),
      payload.level == null ? undefined : String(payload.level),
      payload.search == null ? undefined : String(payload.search),
    );
    return _wasm.encodeEnvelopeDirect(
      BigInt(correlationId),
      BigInt(sequence),
      _messageKind.META_HEARTBEAT,
      body,
    );
  },

  /** MessageBody::AddonToolsRequest - deklaracje narzedzi z manifestu. */
  addonToolsRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeAddonToolsRequest(String(payload.addonId ?? ''));
    return _wasm.encodeEnvelopeDirect(
      BigInt(correlationId),
      BigInt(sequence),
      _messageKind.META_HEARTBEAT,
      body,
    );
  },

  /** MessageBody::AddonResourcesGetRequest - pobiera limity zasobow. */
  addonResourcesGetRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeAddonResourcesGetRequest(String(payload.addonId ?? ''));
    return _wasm.encodeEnvelopeDirect(
      BigInt(correlationId),
      BigInt(sequence),
      _messageKind.META_HEARTBEAT,
      body,
    );
  },

  /** MessageBody::AddonResourcesSetRequest - zapisuje limity zasobow. */
  addonResourcesSetRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeAddonResourcesSetRequest(
      String(payload.addonId ?? ''),
      Number(payload.maxInstances ?? 0),
      Number(payload.cpuLimitPct ?? 0),
      Number(payload.ramMb ?? 0),
      Number(payload.storageMb ?? 0),
      Number(payload.httpRequestsPerMin ?? 0),
      Number(payload.llmTokensPerMin ?? 0),
    );
    return _wasm.encodeEnvelopeDirect(
      BigInt(correlationId),
      BigInt(sequence),
      _messageKind.META_HEARTBEAT,
      body,
    );
  },

  /** MessageBody::AddonNetworkRulesGetRequest - allowed/blocked + mode. */
  addonNetworkRulesGetRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeAddonNetworkRulesGetRequest(String(payload.addonId ?? ''));
    return _wasm.encodeEnvelopeDirect(
      BigInt(correlationId),
      BigInt(sequence),
      _messageKind.META_HEARTBEAT,
      body,
    );
  },

  /** MessageBody::AddonNetworkRulesSetRequest - zapisuje listy hostow + mode. */
  addonNetworkRulesSetRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const allowed = Array.isArray(payload.allowedHosts)
      ? payload.allowedHosts.map((h) => String(h))
      : [];
    const blocked = Array.isArray(payload.blockedHosts)
      ? payload.blockedHosts.map((h) => String(h))
      : [];
    const body = requests.encodeAddonNetworkRulesSetRequest(
      String(payload.addonId ?? ''),
      allowed,
      blocked,
      String(payload.mode ?? 'strict'),
    );
    return _wasm.encodeEnvelopeDirect(
      BigInt(correlationId),
      BigInt(sequence),
      _messageKind.META_HEARTBEAT,
      body,
    );
  },

  /** MessageBody::AddonReloadRequest - re-inicjalizuje instance pool addona. */
  addonReloadRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeAddonReloadRequest(String(payload.addonId ?? ''));
    return _wasm.encodeEnvelopeDirect(
      BigInt(correlationId),
      BigInt(sequence),
      _messageKind.META_HEARTBEAT,
      body,
    );
  },

  // ==== IAM (users + groups + permissions) ====
  iamListUsersRequest(correlationId, _payload, sequence = 1) {
    assertReady();
    const body = requests.encodeIamListUsersRequest();
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },
  iamGetUserRequest(correlationId, { userId }, sequence = 1) {
    assertReady();
    const body = requests.encodeIamGetUserRequest(String(userId));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },
  iamCreateUserRequest(correlationId, p, sequence = 1) {
    assertReady();
    const csv = Array.isArray(p.groupIds) ? p.groupIds.join(',') : String(p.groupIds ?? '');
    const body = requests.encodeIamCreateUserRequest(
      String(p.username ?? ''), String(p.password ?? ''), String(p.displayName ?? ''),
      String(p.email ?? ''), String(p.role ?? ''), csv, p.mustChangePassword === true,
    );
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },
  iamUpdateUserRequest(correlationId, p, sequence = 1) {
    assertReady();
    const body = requests.encodeIamUpdateUserRequest(
      String(p.userId), String(p.displayName ?? ''), String(p.email ?? ''),
      !!p.isActive, String(p.role ?? ''),
    );
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },
  iamDeleteUserRequest(correlationId, { userId }, sequence = 1) {
    assertReady();
    const body = requests.encodeIamDeleteUserRequest(String(userId));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },
  iamSetUserGroupsRequest(correlationId, p, sequence = 1) {
    assertReady();
    const csv = Array.isArray(p.groupIds) ? p.groupIds.join(',') : String(p.groupIds ?? '');
    const body = requests.encodeIamSetUserGroupsRequest(String(p.userId), csv);
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },
  iamResetUserPasswordRequest(correlationId, p, sequence = 1) {
    assertReady();
    const body = requests.encodeIamResetUserPasswordRequest(String(p.userId), String(p.newPassword ?? ''), p.mustChangePassword === true);
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },
  iamListGroupsRequest(correlationId, _payload, sequence = 1) {
    assertReady();
    const body = requests.encodeIamListGroupsRequest();
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },
  /** MessageBody::IamBody(ReqListOrganizations) - every organisation on this node (admin). */
  iamListOrganizationsRequest(correlationId, _payload, sequence = 1) {
    assertReady();
    const body = requests.encodeIamListOrganizationsRequest();
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },
  /** MessageBody::IamBody(ReqOrganizationsOverview) - the page "Organizacje", deleted ones included (admin). */
  iamOrganizationsOverviewRequest(correlationId, _payload, sequence = 1) {
    assertReady();
    const body = requests.encodeIamOrganizationsOverviewRequest();
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },
  /** MessageBody::IamBody(ReqCreateOrganization). */
  iamCreateOrganizationRequest(correlationId, p, sequence = 1) {
    assertReady();
    const body = requests.encodeIamCreateOrganizationRequest(String(p.name ?? ''));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },
  /** MessageBody::IamBody(ReqOrganizationDeletionPreview) - what every server holds of it. */
  iamOrganizationDeletionPreviewRequest(correlationId, p, sequence = 1) {
    assertReady();
    const body = requests.encodeIamOrganizationDeletionPreviewRequest(String(p.orgId));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },
  /** MessageBody::IamBody(ReqDeleteOrganization); `confirmName` is the name as it was typed. */
  iamDeleteOrganizationRequest(correlationId, p, sequence = 1) {
    assertReady();
    const body = requests.encodeIamDeleteOrganizationRequest(String(p.orgId), String(p.confirmName ?? ''));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },
  /** MessageBody::IamBody(ReqOrganizationDeletionProgress). */
  iamOrganizationDeletionProgressRequest(correlationId, p, sequence = 1) {
    assertReady();
    const body = requests.encodeIamOrganizationDeletionProgressRequest(String(p.orgId));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },
  /** MessageBody::IamBody(ReqConfirmDatabaseCleared) - the script was run on that database. */
  iamConfirmDatabaseClearedRequest(correlationId, p, sequence = 1) {
    assertReady();
    const body = requests.encodeIamConfirmDatabaseClearedRequest(String(p.orgId), String(p.targetId));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },
  /** MessageBody::IamBody(ReqOrganizationMembers) - the members of one organization and the roles the page gives. */
  iamOrganizationMembersRequest(correlationId, p, sequence = 1) {
    assertReady();
    const body = requests.encodeIamOrganizationMembersRequest(String(p.orgId));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },
  /** MessageBody::IamBody(ReqSetOrganizationMember) - adds the user with the role, or gives a member that role. */
  iamSetOrganizationMemberRequest(correlationId, p, sequence = 1) {
    assertReady();
    const body = requests.encodeIamSetOrganizationMemberRequest(String(p.orgId), String(p.userId), String(p.role));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },
  /** MessageBody::IamBody(ReqLogout) - the signed-in person ends their session. */
  iamLogoutRequest(correlationId, _p, sequence = 1) {
    assertReady();
    const body = requests.encodeIamLogoutRequest();
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },
  /** MessageBody::IamBody(ReqRemoveOrganizationMember). */
  iamRemoveOrganizationMemberRequest(correlationId, p, sequence = 1) {
    assertReady();
    const body = requests.encodeIamRemoveOrganizationMemberRequest(String(p.orgId), String(p.userId));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },
  iamCreateGroupRequest(correlationId, p, sequence = 1) {
    assertReady();
    const body = requests.encodeIamCreateGroupRequest(String(p.name ?? ''), String(p.description ?? ''));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },
  iamUpdateGroupRequest(correlationId, p, sequence = 1) {
    assertReady();
    const body = requests.encodeIamUpdateGroupRequest(String(p.groupId), String(p.name ?? ''), String(p.description ?? ''));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },
  iamDeleteGroupRequest(correlationId, { groupId }, sequence = 1) {
    assertReady();
    const body = requests.encodeIamDeleteGroupRequest(String(groupId));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },
  iamGroupMembersRequest(correlationId, { groupId }, sequence = 1) {
    assertReady();
    const body = requests.encodeIamGroupMembersRequest(String(groupId));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },
  iamSetPermissionRequest(correlationId, p, sequence = 1) {
    assertReady();
    const body = requests.encodeIamSetPermissionRequest(
      String(p.resourceType), String(p.resourceId),
      String(p.subjectType), String(p.subjectId), String(p.accessLevel),
    );
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },
  iamClearPermissionRequest(correlationId, p, sequence = 1) {
    assertReady();
    const body = requests.encodeIamClearPermissionRequest(
      String(p.resourceType), String(p.resourceId),
      String(p.subjectType), String(p.subjectId),
    );
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },
  iamListPermsForResourceRequest(correlationId, p, sequence = 1) {
    assertReady();
    const body = requests.encodeIamListPermsForResourceRequest(String(p.resourceType), String(p.resourceId));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },
  iamSubjectRightsRequest(correlationId, p, sequence = 1) {
    assertReady();
    const body = requests.encodeIamSubjectRightsRequest(String(p.subjectType), String(p.subjectId));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },
  iamApiSitesRequest(correlationId, _payload, sequence = 1) {
    assertReady();
    const body = requests.encodeIamApiSitesRequest();
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },
  iamApiSiteAddRequest(correlationId, p, sequence = 1) {
    assertReady();
    const body = requests.encodeIamApiSiteAddRequest(String(p.address));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },
  iamApiSiteRemoveRequest(correlationId, p, sequence = 1) {
    assertReady();
    const body = requests.encodeIamApiSiteRemoveRequest(String(p.address));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },
  iamApiAddressesRequest(correlationId, _payload, sequence = 1) {
    assertReady();
    const body = requests.encodeIamApiAddressesRequest();
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },
  iamApiAddressSetRequest(correlationId, p, sequence = 1) {
    assertReady();
    const body = requests.encodeIamApiAddressSetRequest(p);
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },
  iamApiAddressRemoveRequest(correlationId, p, sequence = 1) {
    assertReady();
    const body = requests.encodeIamApiAddressRemoveRequest(p);
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },
  /** The code from a phone after the password: the person's own, and an administrator taking it off an account. */
  iamSecondFactorRequest(correlationId, _payload, sequence = 1) {
    assertReady();
    const body = requests.encodeIamSecondFactorRequest();
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },
  iamSecondFactorStartRequest(correlationId, p, sequence = 1) {
    assertReady();
    const body = requests.encodeIamSecondFactorStartRequest(p.password);
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },
  iamSecondFactorConfirmRequest(correlationId, p, sequence = 1) {
    assertReady();
    const body = requests.encodeIamSecondFactorConfirmRequest(p.code);
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },
  iamSecondFactorCodesRequest(correlationId, p, sequence = 1) {
    assertReady();
    const body = requests.encodeIamSecondFactorCodesRequest(p.password);
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },
  iamSecondFactorOffRequest(correlationId, p, sequence = 1) {
    assertReady();
    const body = requests.encodeIamSecondFactorOffRequest(p.password);
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },
  iamSecondFactorClearRequest(correlationId, p, sequence = 1) {
    assertReady();
    const body = requests.encodeIamSecondFactorClearRequest(p.userId);
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },
  /** How long nobody has done anything on this page; the answer says after how long the server ends the session. */
  iamSessionActivityRequest(correlationId, p, sequence = 1) {
    assertReady();
    const body = requests.encodeIamSessionActivityRequest(Math.round(Number(p.idleMs)));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },
  requestLogListRequest(correlationId, p, sequence = 1) {
    assertReady();
    const body = requests.encodeRequestLogListRequest(p ?? {});
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },
  requestLogExportRequest(correlationId, p, sequence = 1) {
    assertReady();
    const body = requests.encodeRequestLogExportRequest(p ?? {});
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },
  requestLogDataActionsRequest(correlationId, _payload, sequence = 1) {
    assertReady();
    const body = requests.encodeRequestLogDataActionsRequest();
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },
  requestLogDataActionsSetRequest(correlationId, p, sequence = 1) {
    assertReady();
    const body = requests.encodeRequestLogDataActionsSetRequest(p);
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },
  requestLogStoreRequest(correlationId, _payload, sequence = 1) {
    assertReady();
    const body = requests.encodeRequestLogStoreRequest();
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },
  requestLogStoreSetRequest(correlationId, p, sequence = 1) {
    assertReady();
    const body = requests.encodeRequestLogStoreSetRequest(p);
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },
  // The takeout of all data of the server.
  takeoutStatusRequest(correlationId, _payload, sequence = 1) {
    assertReady();
    const body = requests.encodeTakeoutStatusRequest();
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },
  takeoutSurveyRequest(correlationId, { again }, sequence = 1) {
    assertReady();
    const body = requests.encodeTakeoutSurveyRequest(Boolean(again));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },
  takeoutPlaceRequest(correlationId, { inside }, sequence = 1) {
    assertReady();
    const body = requests.encodeTakeoutPlaceRequest(inside ?? null);
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },
  takeoutStartRequest(correlationId, { folder, language }, sequence = 1) {
    assertReady();
    const body = requests.encodeTakeoutStartRequest(String(folder), String(language));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },
  takeoutPauseRequest(correlationId, _payload, sequence = 1) {
    assertReady();
    const body = requests.encodeTakeoutPauseRequest();
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },
  takeoutResumeRequest(correlationId, _payload, sequence = 1) {
    assertReady();
    const body = requests.encodeTakeoutResumeRequest();
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },
  takeoutMissedRequest(correlationId, _payload, sequence = 1) {
    assertReady();
    const body = requests.encodeTakeoutMissedRequest();
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },
  // What goes wrong on the server, who is told and the mail server.
  alertsStateRequest(correlationId, { language }, sequence = 1) {
    assertReady();
    const body = requests.encodeAlertsStateRequest(String(language));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },
  alertsServerSetRequest(correlationId, { server, password }, sequence = 1) {
    assertReady();
    const wire = server && {
      host: String(server.host),
      port: Number(server.port),
      protection: String(server.protection),
      login: String(server.login ?? ''),
      from: String(server.from),
      authority: String(server.authority ?? ''),
      flows_to: server.flowsTo.map(String),
      has_password: false,
    };
    const body = requests.encodeAlertsServerSetRequest(wire ?? null, password || null);
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },
  alertsRecipientSetRequest(correlationId, { recipient, insteadOf }, sequence = 1) {
    assertReady();
    const wire = { address: String(recipient.address), about: recipient.about.map(String), language: String(recipient.language) };
    const body = requests.encodeAlertsRecipientSetRequest(wire, insteadOf ?? null);
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },
  alertsRecipientRemoveRequest(correlationId, { address }, sequence = 1) {
    assertReady();
    const body = requests.encodeAlertsRecipientRemoveRequest(String(address));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },
  alertsTrialRequest(correlationId, { address, language }, sequence = 1) {
    assertReady();
    const body = requests.encodeAlertsTrialRequest(String(address), String(language));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },
  iamListPermsForSubjectRequest(correlationId, p, sequence = 1) {
    assertReady();
    const body = requests.encodeIamListPermsForSubjectRequest(String(p.subjectType), String(p.subjectId));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  // ---- Services (Krok N2 - packed in MessageBody::ServiceBody) -----------

  /**
   * MessageBody::ServiceBody(ServicePayload::ReqList). The list shape lets the
   * shared `ApiBinary.list('serviceListRequest', …)` helper call without a
   * payload (it forwards `(corrId, sequence)`); we accept both call styles.
   */
  serviceListRequest(correlationId, payloadOrSeq, sequence = 1) {
    assertReady();
    let payload = {};
    let seq = sequence;
    if (typeof payloadOrSeq === 'number' || typeof payloadOrSeq === 'bigint') {
      seq = payloadOrSeq;
    } else if (payloadOrSeq && typeof payloadOrSeq === 'object') {
      payload = payloadOrSeq;
    }
    const engineFilter = payload.engineIdFilter ? String(payload.engineIdFilter) : undefined;
    const categoryFilter = payload.categoryFilter ? String(payload.categoryFilter) : undefined;
    const body = requests.encodeServiceListRequest(engineFilter, categoryFilter);
    return _wasm.encodeEnvelopeDirect(
      BigInt(correlationId),
      BigInt(seq),
      _messageKind.META_HEARTBEAT,
      body,
    );
  },

  /** MessageBody::ServiceBody(ServicePayload::ReqDelete). */
  serviceDeleteRequest(correlationId, { serviceId, nodeId }, sequence = 1) {
    assertReady();
    const body = requests.encodeServiceDeleteRequest(Number(serviceId), nodeId ?? undefined);
    return _wasm.encodeEnvelopeDirect(
      BigInt(correlationId),
      BigInt(sequence),
      _messageKind.META_HEARTBEAT,
      body,
    );
  },

  /** MessageBody::ServiceBody(ServicePayload::ReqPin). */
  servicePinRequest(correlationId, { serviceId, pinned, nodeId }, sequence = 1) {
    assertReady();
    const body = requests.encodeServicePinRequest(
      Number(serviceId),
      Boolean(pinned),
      nodeId ?? undefined,
    );
    return _wasm.encodeEnvelopeDirect(
      BigInt(correlationId),
      BigInt(sequence),
      _messageKind.META_HEARTBEAT,
      body,
    );
  },

  /** MessageBody::ServiceBody(ServicePayload::ReqPause). */
  servicePauseRequest(correlationId, { serviceId, paused, nodeId }, sequence = 1) {
    assertReady();
    const body = requests.encodeServicePauseRequest(
      Number(serviceId),
      Boolean(paused),
      nodeId ?? undefined,
    );
    return _wasm.encodeEnvelopeDirect(
      BigInt(correlationId),
      BigInt(sequence),
      _messageKind.META_HEARTBEAT,
      body,
    );
  },

  /** MessageBody::ServiceBody(ServicePayload::ReqStart) - unpause + spawn. */
  serviceStartRequest(correlationId, { serviceId, nodeId }, sequence = 1) {
    assertReady();
    const body = requests.encodeServiceStartRequest(Number(serviceId), nodeId ?? undefined);
    return _wasm.encodeEnvelopeDirect(
      BigInt(correlationId),
      BigInt(sequence),
      _messageKind.META_HEARTBEAT,
      body,
    );
  },

  // ---- Legal documents (RODO/GDPR admin, F2-P8.d M10) -------------------

  /**
   * MessageBody::LegalAdminBody(ListRequest) - admin list of generated RODO
   * documents. `includeRevoked=false` hides soft-deleted rows.
   */
  legalDocumentsListRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeLegalDocumentsListRequest(Boolean(payload.includeRevoked));
    return _wasm.encodeEnvelopeDirect(
      BigInt(correlationId),
      BigInt(sequence),
      _messageKind.META_HEARTBEAT,
      body,
    );
  },

  /**
   * MessageBody::LegalAdminBody(GenerateRequest) - render and persist a new
   * RODO PDF. `variant` must be one of `short` | `standard` | `full`.
   */
  legalDocumentGenerateRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeLegalDocumentGenerateRequest(String(payload.variant ?? 'standard'));
    return _wasm.encodeEnvelopeDirect(
      BigInt(correlationId),
      BigInt(sequence),
      _messageKind.META_HEARTBEAT,
      body,
    );
  },

  /**
   * MessageBody::LegalAdminBody(RevokeRequest) - soft-delete a legal document
   * by its UUID.
   */
  legalDocumentRevokeRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeLegalDocumentRevokeRequest(String(payload.docId ?? ''));
    return _wasm.encodeEnvelopeDirect(
      BigInt(correlationId),
      BigInt(sequence),
      _messageKind.META_HEARTBEAT,
      body,
    );
  },

  /** MessageBody::StreamBody(SubscribeRequest) - subskrypcja strumienia
   *  zarejestrowanego w StreamHub (Chunk B). Server odpowiada
   *  SubscribeResponse + sekwencja Frame chunkow + Closed na tym samym
   *  correlation_id. Payload: { streamId, preview? } - preview=true wybiera
   *  wariant podgladu 720p/~1,5 Mbit/s dla strumieni camera: (kafelki Live
   *  view), domyslnie pelna jakosc. */
  streamSubscribeRequest(correlationId, payload, sequence = 1) {
    assertReady();
    const streamId = String(payload?.streamId ?? payload?.stream_id ?? '');
    const preview = Boolean(payload?.preview ?? false);
    const body = requests.encodeStreamSubscribeRequest(streamId, preview);
    return _wasm.encodeEnvelopeDirect(
      BigInt(correlationId),
      BigInt(sequence),
      _messageKind.META_HEARTBEAT,
      body,
    );
  },

  /** MessageBody::StreamBody(CloseRequest) - wczesna rezygnacja z aktywnej
   *  subskrypcji. Wysylane na tym samym correlation_id co oryginalny
   *  SubscribeRequest. Payload: { streamId }. */
  streamCloseRequest(correlationId, payload, sequence = 1) {
    assertReady();
    const streamId = String(payload?.streamId ?? payload?.stream_id ?? '');
    const body = requests.encodeStreamCloseRequest(streamId);
    return _wasm.encodeEnvelopeDirect(
      BigInt(correlationId),
      BigInt(sequence),
      _messageKind.META_HEARTBEAT,
      body,
    );
  },

  // ---------------------------------------------------------------------------
  // RoleCatalogBody - katalog ról biznesowych (admin). Payload przekazywany do
  // WASM jako JSON string aby wesprzec Vec<(String,String)> + Option<Option<_>>
  // bez serde-wasm-bindgen w tym crate'cie.
  // ---------------------------------------------------------------------------

  /** MessageBody::RoleCatalogBody(ListRequest). Payload: { kind?, isActive?, search?, limit?, offset? }. */
  roleCatalogListRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const filter = {
      kind: payload?.kind ?? null,
      is_active: payload?.isActive ?? payload?.is_active ?? null,
      search: payload?.search ?? null,
      limit: payload?.limit ?? null,
      offset: payload?.offset ?? null,
    };
    const body = requests.encodeRoleCatalogListRequest(JSON.stringify(filter));
    return _wasm.encodeEnvelopeDirect(
      BigInt(correlationId),
      BigInt(sequence),
      _messageKind.META_HEARTBEAT,
      body,
    );
  },

  /** MessageBody::RoleCatalogBody(GetRequest). Payload: { id }. */
  roleCatalogGetRequest(correlationId, { id }, sequence = 1) {
    assertReady();
    const body = requests.encodeRoleCatalogGetRequest(String(id));
    return _wasm.encodeEnvelopeDirect(
      BigInt(correlationId),
      BigInt(sequence),
      _messageKind.META_HEARTBEAT,
      body,
    );
  },

  /** MessageBody::RoleCatalogBody(GetBySlugRequest). Payload: { slug }. */
  roleCatalogGetBySlugRequest(correlationId, { slug }, sequence = 1) {
    assertReady();
    const body = requests.encodeRoleCatalogGetBySlugRequest(String(slug));
    return _wasm.encodeEnvelopeDirect(
      BigInt(correlationId),
      BigInt(sequence),
      _messageKind.META_HEARTBEAT,
      body,
    );
  },

  /** MessageBody::RoleCatalogBody(ListLocalesRequest) - unit. */
  roleCatalogListLocalesRequest(correlationId, sequence = 1) {
    assertReady();
    const body = requests.encodeRoleCatalogListLocalesRequest();
    return _wasm.encodeEnvelopeDirect(
      BigInt(correlationId),
      BigInt(sequence),
      _messageKind.META_HEARTBEAT,
      body,
    );
  },

  /** MessageBody::RoleCatalogBody(CreateRequest). Payload (camelCase z UI) jest
   *  remapowany na snake_case zgodny z DTO `RoleCatalogCreateRequest`. */
  roleCatalogCreateRequest(correlationId, payload, sequence = 1) {
    assertReady();
    const req = {
      slug: String(payload?.slug ?? ''),
      kind: String(payload?.kind ?? ''),
      name_translations: payload?.nameTranslations ?? payload?.name_translations ?? [],
      description_translations:
        payload?.descriptionTranslations ?? payload?.description_translations ?? [],
      icon: payload?.icon ?? null,
      color_hint: payload?.colorHint ?? payload?.color_hint ?? null,
      is_manager: !!(payload?.isManager ?? payload?.is_manager ?? false),
      default_visibility_scope: String(
        payload?.defaultVisibilityScope ?? payload?.default_visibility_scope ?? 'assigned',
      ),
    };
    const body = requests.encodeRoleCatalogCreateRequest(JSON.stringify(req));
    return _wasm.encodeEnvelopeDirect(
      BigInt(correlationId),
      BigInt(sequence),
      _messageKind.META_HEARTBEAT,
      body,
    );
  },

  /** MessageBody::RoleCatalogBody(UpdateRequest) - patch.
   *  Pola w `payload` mogą być nieobecne (nie ruszaj), `null` (wyczysc) lub
   *  konkretną wartością. icon/colorHint mapowane na Option<Option<String>>. */
  roleCatalogUpdateRequest(correlationId, payload, sequence = 1) {
    assertReady();
    const req = { id: String(payload?.id ?? '') };
    if (Object.prototype.hasOwnProperty.call(payload, 'kind') && payload.kind !== undefined) {
      req.kind = payload.kind === null ? null : String(payload.kind);
    }
    if (
      Object.prototype.hasOwnProperty.call(payload, 'nameTranslations')
      && payload.nameTranslations !== undefined
    ) {
      req.name_translations = payload.nameTranslations;
    }
    if (
      Object.prototype.hasOwnProperty.call(payload, 'descriptionTranslations')
      && payload.descriptionTranslations !== undefined
    ) {
      req.description_translations = payload.descriptionTranslations;
    }
    // icon: Option<Option<String>> - w JSON: brak pola = None, null = Some(None) (clear),
    // string = Some(Some(value)).
    if (Object.prototype.hasOwnProperty.call(payload, 'icon') && payload.icon !== undefined) {
      req.icon = payload.icon === null ? null : String(payload.icon);
    }
    if (Object.prototype.hasOwnProperty.call(payload, 'colorHint') && payload.colorHint !== undefined) {
      req.color_hint = payload.colorHint === null ? null : String(payload.colorHint);
    }
    if (Object.prototype.hasOwnProperty.call(payload, 'isManager') && payload.isManager !== undefined) {
      req.is_manager = !!payload.isManager;
    }
    if (
      Object.prototype.hasOwnProperty.call(payload, 'defaultVisibilityScope')
      && payload.defaultVisibilityScope !== undefined
    ) {
      req.default_visibility_scope = String(payload.defaultVisibilityScope);
    }
    req.reactivate = !!payload?.reactivate;
    const body = requests.encodeRoleCatalogUpdateRequest(JSON.stringify(req));
    return _wasm.encodeEnvelopeDirect(
      BigInt(correlationId),
      BigInt(sequence),
      _messageKind.META_HEARTBEAT,
      body,
    );
  },

  /** MessageBody::RoleCatalogBody(DeactivateRequest). Payload: { id }. */
  roleCatalogDeactivateRequest(correlationId, { id }, sequence = 1) {
    assertReady();
    const body = requests.encodeRoleCatalogDeactivateRequest(String(id));
    return _wasm.encodeEnvelopeDirect(
      BigInt(correlationId),
      BigInt(sequence),
      _messageKind.META_HEARTBEAT,
      body,
    );
  },

  // ---------------------------------------------------------------------------
  // ProjectStudioBody - "Projekty" module (registry, members, creator grants,
  // knowledge sources + chunked upload + ingest, KB search, overview/activity,
  // per-user chats, settings/tags). Requests carrying arrays of structs pass a
  // JSON string to WASM (serde parse, same policy as benchmarkSaveRequest);
  // ActivityList.beforeId crosses as a decimal string (i64 exceeds JS Number).
  // IngestStream/ChatStream go through ApiBinary.subscribe, not one().
  // ---------------------------------------------------------------------------

  /** MessageBody::ProjectStudioBody(ProjectsListRequest). payload: { includeArchived? }. */
  projectStudioProjectsListRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeProjectStudioProjectsListRequest(
      !!(payload.includeArchived ?? payload.include_archived ?? false),
    );
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** Creates a project with authoritative member functions and access. */
  projectStudioProjectCreateRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const modules = Array.isArray(payload.modules) ? payload.modules.map(String) : [];
    const members = (Array.isArray(payload.members) ? payload.members : []).map((m) => ({
      user_id: String(m.userId ?? m.user_id ?? ''),
      role: String(m.role ?? ''),
      functions: (Array.isArray(m.functions) ? m.functions : []).map(String),
      project_admin: !!(m.projectAdmin ?? m.project_admin ?? false),
      expires_at: m.expiresAt ?? m.expires_at ?? null,
    }));
    const body = requests.encodeProjectStudioProjectCreateRequest(
      String(payload.name ?? ''),
      String(payload.keyPrefix ?? payload.key_prefix ?? ''),
      String(payload.description ?? ''),
      String(payload.template ?? ''),
      JSON.stringify(modules),
      JSON.stringify(members),
      (payload.parentId ?? payload.parent_id) == null ? undefined : String(payload.parentId ?? payload.parent_id),
      !!(payload.isPrivate ?? payload.is_private ?? false),
      (payload.inheritModules ?? payload.inherit_modules) == null ? undefined : !!(payload.inheritModules ?? payload.inherit_modules),
      (payload.inheritTaskTypes ?? payload.inherit_task_types) == null ? undefined : !!(payload.inheritTaskTypes ?? payload.inherit_task_types),
    );
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::ProjectStudioBody(ProjectGetRequest). payload: { projectId }. */
  projectStudioProjectGetRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeProjectStudioProjectGetRequest(String(payload.projectId ?? payload.project_id ?? ''));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::ProjectStudioBody(ProjectUpdateRequest). payload: { projectId, name, description, keyPrefix }. */
  projectStudioProjectUpdateRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeProjectStudioProjectUpdateRequest(
      String(payload.projectId ?? payload.project_id ?? ''),
      String(payload.name ?? ''),
      String(payload.description ?? ''),
      (payload.keyPrefix ?? payload.key_prefix) == null ? undefined : String(payload.keyPrefix ?? payload.key_prefix),
    );
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::ProjectStudioBody(ProjectArchiveRequest). payload: { projectId, archived }. */
  projectStudioProjectArchiveRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeProjectStudioProjectArchiveRequest(
      String(payload.projectId ?? payload.project_id ?? ''),
      !!payload.archived,
      String(payload.scope ?? 'node'),
    );
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::ProjectStudioBody(ProjectDeleteRequest). payload: { projectId }. */
  projectStudioProjectDeleteRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeProjectStudioProjectDeleteRequest(String(payload.projectId ?? payload.project_id ?? ''));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::ProjectStudioBody(MembersListRequest). payload: { projectId }. */
  projectStudioMembersListRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeProjectStudioMembersListRequest(String(payload.projectId ?? payload.project_id ?? ''));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::ProjectStudioBody(MemberCandidatesRequest). payload: { projectId?, query, limit } - projectId omitted = creation wizard. */
  projectStudioMemberCandidatesRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const projectId = payload.projectId ?? payload.project_id;
    const body = requests.encodeProjectStudioMemberCandidatesRequest(
      projectId == null || projectId === '' ? undefined : String(projectId),
      String(payload.query ?? ''),
      Number(payload.limit ?? 20),
    );
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** Adds members with functions, administrator flag and an optional RFC3339 expiry. */
  projectStudioMembersAddRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const members = (Array.isArray(payload.members) ? payload.members : []).map((m) => ({
      user_id: String(m.userId ?? m.user_id ?? ''),
      role: String(m.role ?? ''),
      functions: (Array.isArray(m.functions) ? m.functions : []).map(String),
      project_admin: !!(m.projectAdmin ?? m.project_admin ?? false),
      expires_at: m.expiresAt ?? m.expires_at ?? null,
    }));
    const body = requests.encodeProjectStudioMembersAddRequest(
      String(payload.projectId ?? payload.project_id ?? ''),
      JSON.stringify(members),
    );
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::ProjectStudioBody(MemberRoleSetRequest). payload: { projectId, userId, role }. */
  projectStudioMemberRoleSetRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeProjectStudioMemberRoleSetRequest(
      String(payload.projectId ?? payload.project_id ?? ''),
      String(payload.userId ?? payload.user_id ?? ''),
      String(payload.role ?? ''),
    );
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  projectStudioCatalogueGetRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeProjectStudioCatalogueGetRequest(String(payload.projectId ?? payload.project_id ?? ''));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  projectStudioFunctionSaveRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const fn = payload.function ?? {};
    const request = {
      project_id: String(payload.projectId ?? payload.project_id ?? ''),
      function: {
        function_id: String(fn.functionId ?? fn.function_id ?? ''),
        name: String(fn.name ?? ''),
        description: String(fn.description ?? ''),
        builtin: !!fn.builtin,
        grants: (Array.isArray(fn.grants) ? fn.grants : []).map((grant) => ({
          area: String(grant.area ?? ''),
          level: String(grant.level ?? 'none'),
        })),
      },
    };
    const body = requests.encodeProjectStudioFunctionSaveRequest(JSON.stringify(request));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  projectStudioFunctionDeleteRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeProjectStudioFunctionDeleteRequest(
      String(payload.projectId ?? payload.project_id ?? ''),
      String(payload.functionId ?? payload.function_id ?? ''),
    );
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  projectStudioMemberAccessSetRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const request = {
      project_id: String(payload.projectId ?? payload.project_id ?? ''),
      user_id: String(payload.userId ?? payload.user_id ?? ''),
      functions: (Array.isArray(payload.functions) ? payload.functions : []).map(String),
      project_admin: !!(payload.projectAdmin ?? payload.project_admin ?? false),
      expires_at: payload.expiresAt ?? payload.expires_at ?? null,
    };
    const body = requests.encodeProjectStudioMemberAccessSetRequest(JSON.stringify(request));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::ProjectStudioBody(MemberRemoveRequest). payload: { projectId, userId }. */
  projectStudioMemberRemoveRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeProjectStudioMemberRemoveRequest(
      String(payload.projectId ?? payload.project_id ?? ''),
      String(payload.userId ?? payload.user_id ?? ''),
    );
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::ProjectStudioBody(OwnershipTransferRequest). payload: { projectId, newOwnerUserId }. */
  projectStudioOwnershipTransferRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeProjectStudioOwnershipTransferRequest(
      String(payload.projectId ?? payload.project_id ?? ''),
      String(payload.newOwnerUserId ?? payload.new_owner_user_id ?? ''),
    );
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::ProjectStudioBody(CreatorGrantsListRequest) - admin only. */
  projectStudioCreatorGrantsListRequest(correlationId, sequence = 1) {
    assertReady();
    const body = requests.encodeProjectStudioCreatorGrantsListRequest();
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::ProjectStudioBody(CreatorGrantSetRequest) - admin only. payload: { userId, granted }. */
  projectStudioCreatorGrantSetRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeProjectStudioCreatorGrantSetRequest(
      String(payload.userId ?? payload.user_id ?? ''),
      !!payload.granted,
    );
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  projectStudioNotesListRequest(correlationId, payload, sequence = 1) {
    assertReady();
    const body = requests.encodeProjectStudioNotesListRequest(
      payload.projectId, payload.search ?? '', payload.offset ?? 0, payload.limit ?? 50,
    );
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  projectStudioNotesWatchRequest(correlationId, payload, sequence = 1) {
    assertReady();
    const body = requests.encodeProjectStudioNotesWatchRequest(
      payload.projectId, payload.search ?? '', payload.offset ?? 0, payload.limit ?? 50,
    );
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::ProjectStudioBody(SourcesListRequest). payload: { projectId }. */
  projectStudioSourcesListRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeProjectStudioSourcesListRequest(String(payload.projectId ?? payload.project_id ?? ''));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::ProjectStudioBody(SourceUploadChunkRequest). payload: { projectId, uploadId, filename, mime, seq, totalChunks, bytes: Uint8Array }. */
  projectStudioSourceUploadChunkRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const raw = payload.bytes;
    const bytes = raw instanceof Uint8Array ? raw : new Uint8Array(raw ?? []);
    const body = requests.encodeProjectStudioSourceUploadChunkRequest(
      String(payload.projectId ?? payload.project_id ?? ''),
      String(payload.uploadId ?? payload.upload_id ?? ''),
      String(payload.filename ?? ''),
      String(payload.mime ?? ''),
      Number(payload.seq ?? 0),
      Number(payload.totalChunks ?? payload.total_chunks ?? 0),
      bytes,
    );
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::ProjectStudioBody(SourceCreateRequest). payload: { projectId, kind, name, configJson, fileRefs:[] } - starts the ingest job. */
  projectStudioSourceCreateRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const fileRefs = Array.isArray(payload.fileRefs ?? payload.file_refs)
      ? (payload.fileRefs ?? payload.file_refs).map(String)
      : [];
    const body = requests.encodeProjectStudioSourceCreateRequest(
      String(payload.projectId ?? payload.project_id ?? ''),
      String(payload.kind ?? ''),
      String(payload.name ?? ''),
      String(payload.configJson ?? payload.config_json ?? '{}'),
      JSON.stringify(fileRefs),
    );
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::ProjectStudioBody(SourceUpdateRequest). payload: { projectId, sourceId, name, configJson }. */
  projectStudioSourceUpdateRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeProjectStudioSourceUpdateRequest(
      String(payload.projectId ?? payload.project_id ?? ''),
      String(payload.sourceId ?? payload.source_id ?? ''),
      String(payload.name ?? ''),
      String(payload.configJson ?? payload.config_json ?? '{}'),
    );
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::ProjectStudioBody(SourceDeleteRequest). payload: { projectId, sourceId }. */
  projectStudioSourceDeleteRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeProjectStudioSourceDeleteRequest(
      String(payload.projectId ?? payload.project_id ?? ''),
      String(payload.sourceId ?? payload.source_id ?? ''),
    );
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::ProjectStudioBody(SourceReingestRequest). payload: { projectId, sourceId, fileId? } - fileId = re-ingest one file. */
  projectStudioSourceReingestRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const fileId = payload.fileId ?? payload.file_id;
    const body = requests.encodeProjectStudioSourceReingestRequest(
      String(payload.projectId ?? payload.project_id ?? ''),
      String(payload.sourceId ?? payload.source_id ?? ''),
      fileId == null || fileId === '' ? undefined : String(fileId),
    );
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::ProjectStudioBody(IngestCancelRequest). payload: { projectId, jobId }. */
  projectStudioIngestCancelRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeProjectStudioIngestCancelRequest(
      String(payload.projectId ?? payload.project_id ?? ''),
      String(payload.jobId ?? payload.job_id ?? ''),
    );
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::ProjectStudioBody(IngestStatusRequest) - poll 2-4 s, source of truth. payload: { projectId, jobId }. */
  projectStudioIngestStatusRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeProjectStudioIngestStatusRequest(
      String(payload.projectId ?? payload.project_id ?? ''),
      String(payload.jobId ?? payload.job_id ?? ''),
    );
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::ProjectStudioBody(KnowledgeGraphRequest). payload: { projectId, limit? }. */
  projectStudioKnowledgeGraphRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeProjectStudioKnowledgeGraphRequest(
      String(payload.projectId ?? payload.project_id ?? ''),
      Number(payload.limit ?? 500),
    );
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::ProjectStudioBody(TentaGrafStatusRequest). payload: { projectId }. */
  projectStudioTentaGrafStatusRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeProjectStudioTentaGrafStatusRequest(
      String(payload.projectId ?? payload.project_id ?? ''),
    );
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::ProjectStudioBody(TentaGrafBuildRequest). payload: { projectId, scope: missing|failed|all|reembed }. */
  projectStudioTentaGrafBuildRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeProjectStudioTentaGrafBuildRequest(
      String(payload.projectId ?? payload.project_id ?? ''),
      String(payload.scope ?? ''),
    );
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::ProjectStudioBody(SourceFilesListRequest). payload: { projectId, sourceId, offset, limit, filter? }. */
  projectStudioSourceFilesListRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeProjectStudioSourceFilesListRequest(
      String(payload.projectId ?? payload.project_id ?? ''),
      String(payload.sourceId ?? payload.source_id ?? ''),
      Number(payload.offset ?? 0),
      Number(payload.limit ?? 50),
      String(payload.filter ?? ''),
    );
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::ProjectStudioBody(SourceFileDeleteRequest). payload: { projectId, fileId }. */
  projectStudioSourceFileDeleteRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeProjectStudioSourceFileDeleteRequest(
      String(payload.projectId ?? payload.project_id ?? ''),
      String(payload.fileId ?? payload.file_id ?? ''),
    );
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::ProjectStudioBody(SourceFilePreviewRequest) - text-only, server clamps maxBytes. payload: { projectId, fileId, maxBytes }. */
  projectStudioSourceFilePreviewRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeProjectStudioSourceFilePreviewRequest(
      String(payload.projectId ?? payload.project_id ?? ''),
      String(payload.fileId ?? payload.file_id ?? ''),
      Number(payload.maxBytes ?? payload.max_bytes ?? 262144),
    );
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::ProjectStudioBody(SourceFileIndexedTextRequest) - fragments of a file as the index holds them. payload: { projectId, fileId, revision ('' for the first part), offset, limit (0 = only check the access) }. */
  projectStudioSourceFileIndexedTextRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeProjectStudioSourceFileIndexedTextRequest(
      String(payload.projectId ?? ''),
      String(payload.fileId ?? ''),
      String(payload.revision ?? ''),
      Number(payload.offset ?? 0),
      Number(payload.limit ?? 0),
    );
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::ProjectStudioBody(SourceFileOriginalRequest) - bytes of a file as it was added. payload: { projectId, fileId, revision ('' for the first range), offset, maxBytes (0 = only check the access) }. */
  projectStudioSourceFileOriginalRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeProjectStudioSourceFileOriginalRequest(
      String(payload.projectId ?? ''),
      String(payload.fileId ?? ''),
      String(payload.revision ?? ''),
      BigInt(payload.offset ?? 0),
      Number(payload.maxBytes ?? 0),
    );
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::ProjectStudioBody(SourceFilePageRequest) - one page of a PDF or a picture, drawn by the server. payload: { projectId, fileId, revision ('' for the first page), page (from 0) }. */
  projectStudioSourceFilePageRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeProjectStudioSourceFilePageRequest(
      String(payload.projectId ?? ''),
      String(payload.fileId ?? ''),
      String(payload.revision ?? ''),
      Number(payload.page ?? 0),
    );
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::ProjectStudioBody(KbSearchRequest). payload: { projectId, query, sourceIds:[], limit } - [] = all sources. */
  projectStudioKbSearchRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const sourceIds = Array.isArray(payload.sourceIds ?? payload.source_ids)
      ? (payload.sourceIds ?? payload.source_ids).map(String)
      : [];
    const body = requests.encodeProjectStudioKbSearchRequest(
      String(payload.projectId ?? payload.project_id ?? ''),
      String(payload.query ?? ''),
      JSON.stringify(sourceIds),
      Number(payload.limit ?? 10),
    );
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::ProjectStudioBody(OverviewRequest) - KPIs + recent activity. payload: { projectId }. */
  projectStudioOverviewRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeProjectStudioOverviewRequest(String(payload.projectId ?? payload.project_id ?? ''));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::ProjectStudioBody(ActivityListRequest). payload: { projectId, beforeId?, limit } - beforeId sent as decimal string (i64). */
  projectStudioActivityListRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const beforeId = payload.beforeId ?? payload.before_id;
    const body = requests.encodeProjectStudioActivityListRequest(
      String(payload.projectId ?? payload.project_id ?? ''),
      beforeId == null || beforeId === '' ? undefined : String(beforeId),
      Number(payload.limit ?? 50),
    );
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::ProjectStudioBody(ChatsListRequest) - caller's own chats only. payload: { projectId }. */
  projectStudioChatsListRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeProjectStudioChatsListRequest(String(payload.projectId ?? payload.project_id ?? ''));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::ProjectStudioBody(ChatCreateRequest). payload: { projectId, title }. */
  projectStudioChatCreateRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeProjectStudioChatCreateRequest(
      String(payload.projectId ?? payload.project_id ?? ''),
      String(payload.title ?? ''),
    );
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::ProjectStudioBody(ChatRenameRequest). payload: { projectId, chatId, title }. */
  projectStudioChatRenameRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeProjectStudioChatRenameRequest(
      String(payload.projectId ?? payload.project_id ?? ''),
      String(payload.chatId ?? payload.chat_id ?? ''),
      String(payload.title ?? ''),
    );
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::ProjectStudioBody(ChatDeleteRequest). payload: { projectId, chatId }. */
  projectStudioChatDeleteRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeProjectStudioChatDeleteRequest(
      String(payload.projectId ?? payload.project_id ?? ''),
      String(payload.chatId ?? payload.chat_id ?? ''),
    );
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::ProjectStudioBody(ChatHistoryRequest) - paged, newest first. payload: { projectId, chatId, beforeMessageId?, limit }. */
  projectStudioChatHistoryRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const beforeMessageId = payload.beforeMessageId ?? payload.before_message_id;
    const body = requests.encodeProjectStudioChatHistoryRequest(
      String(payload.projectId ?? payload.project_id ?? ''),
      String(payload.chatId ?? payload.chat_id ?? ''),
      beforeMessageId == null || beforeMessageId === '' ? undefined : String(beforeMessageId),
      Number(payload.limit ?? 50),
    );
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::ProjectStudioBody(SettingsGetRequest). payload: { projectId }. */
  projectStudioSettingsGetRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeProjectStudioSettingsGetRequest(String(payload.projectId ?? payload.project_id ?? ''));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::ProjectStudioBody(SettingsSaveRequest) - partial save, absent fields untouched. payload: { projectId, name?, description?, agents?|agentsJson?, modules?, graphExtraction?, ingestFlowId?, searchFlowId?, projectModel?, summaryReasoningEffort?, tentagrafSearch? }. `modules` replaces the enabled module set; `graphExtraction` is the knowledge-graph ingest toggle, `tentagrafSearch` the switch that adds the graph to the project's search. */
  projectStudioSettingsSaveRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    let agentsJson;
    if (typeof payload.agentsJson === 'string') {
      agentsJson = payload.agentsJson;
    } else if (typeof payload.agents_json === 'string') {
      agentsJson = payload.agents_json;
    } else if (Array.isArray(payload.agents)) {
      agentsJson = JSON.stringify(payload.agents);
    }
    const modulesJson = Array.isArray(payload.modules) ? JSON.stringify(payload.modules.map(String)) : undefined;
    // Tri-state: only a real boolean writes the toggle - `undefined` must stay
    // undefined so an unrelated save leaves the stored value alone.
    // Same tri-state for the RAG choices: an empty string is a real value
    // ("back to the factory flow"), only an absent field means "leave it".
    const optionalString = (value) => (value == null ? undefined : String(value));
    const rawGraph = payload.graphExtraction ?? payload.graph_extraction;
    const graphExtraction = rawGraph == null ? undefined : Boolean(rawGraph);
    const rawGraphSearch = payload.tentagrafSearch ?? payload.tentagraf_search;
    const tentagrafSearch = rawGraphSearch == null ? undefined : Boolean(rawGraphSearch);
    const body = requests.encodeProjectStudioSettingsSaveRequest(
      String(payload.projectId ?? payload.project_id ?? ''),
      payload.name == null ? undefined : String(payload.name),
      payload.description == null ? undefined : String(payload.description),
      (payload.keyPrefix ?? payload.key_prefix) == null ? undefined : String(payload.keyPrefix ?? payload.key_prefix),
      agentsJson,
      modulesJson,
      graphExtraction,
      optionalString(payload.ingestFlowId),
      optionalString(payload.searchFlowId),
      optionalString(payload.projectModel),
      optionalString(payload.summaryReasoningEffort),
      tentagrafSearch,
    );
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::ProjectStudioBody(TagSaveRequest). payload: { projectId, tagId?, name } - tagId omitted = create. */
  projectStudioTagSaveRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const tagId = payload.tagId ?? payload.tag_id;
    const body = requests.encodeProjectStudioTagSaveRequest(
      String(payload.projectId ?? payload.project_id ?? ''),
      tagId == null || tagId === '' ? undefined : String(tagId),
      String(payload.name ?? ''),
    );
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::ProjectStudioBody(TagDeleteRequest). payload: { projectId, tagId }. */
  projectStudioTagDeleteRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeProjectStudioTagDeleteRequest(
      String(payload.projectId ?? payload.project_id ?? ''),
      String(payload.tagId ?? payload.tag_id ?? ''),
    );
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** Subscribe - live ingest logs/progress. payload: { projectId, jobId }. Chunks = ProjectStudioIngestStreamChunk, end = ProjectStudioIngestStreamEnd. */
  projectStudioIngestStreamRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeProjectStudioIngestStreamRequest(
      String(payload.projectId ?? payload.project_id ?? ''),
      String(payload.jobId ?? payload.job_id ?? ''),
    );
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  projectStudioChatAccessWatchRequest(correlationId, payload, sequence = 1) {
    assertReady();
    const body = requests.encodeProjectStudioChatAccessWatchRequest(payload.projectId, payload.messageIds);
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** Subscribe - send one user message, stream the assistant reply. payload: { projectId, chatId, message }. Chunks = ProjectStudioChatStreamChunk, end = ProjectStudioChatStreamEnd. */
  projectStudioChatStreamRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeProjectStudioChatStreamRequest(
      String(payload.projectId ?? payload.project_id ?? ''),
      String(payload.chatId ?? payload.chat_id ?? ''),
      String(payload.message ?? ''),
    );
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  // --- Project Studio F2: manual test cases, suites, runs, tasks/defects,
  // agent generation, notifications, reports. Multi-field mutating requests
  // (CaseSave, RunCreate, TaskSave, ...) serialize the whole snake_case field
  // set as ONE JSON string parsed by serde in WASM; simple requests keep
  // explicit parameters like the F1 section above. ---

  /** MessageBody::ProjectStudioBody(CasesListRequest). payload: { projectId, kind?, status?, priority?, tagId?, origin?, search?, offset?, limit? } - empty filters mean "all". */
  projectStudioCasesListRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeProjectStudioCasesListRequest(
      String(payload.projectId ?? payload.project_id ?? ''),
      String(payload.kind ?? ''),
      String(payload.status ?? ''),
      String(payload.priority ?? ''),
      String(payload.tagId ?? payload.tag_id ?? ''),
      String(payload.origin ?? ''),
      String(payload.search ?? ''),
      Number(payload.offset ?? 0),
      Number(payload.limit ?? 50),
    );
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::ProjectStudioBody(CaseGetRequest). payload: { projectId, caseId, includeVersions? }. */
  projectStudioCaseGetRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeProjectStudioCaseGetRequest(
      String(payload.projectId ?? payload.project_id ?? ''),
      String(payload.caseId ?? payload.case_id ?? ''),
      !!(payload.includeVersions ?? payload.include_versions ?? false),
    );
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::ProjectStudioBody(CaseSaveRequest). payload: { projectId, caseId?, kind, title, priority, contentJson, tagIds:[], linkedSourceIds:[], attachmentsJson, expectedVersion?, changeNote? } - caseId null = create. */
  projectStudioCaseSaveRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const caseId = payload.caseId ?? payload.case_id;
    const expectedVersion = payload.expectedVersion ?? payload.expected_version;
    const request = {
      project_id: String(payload.projectId ?? payload.project_id ?? ''),
      case_id: caseId == null || caseId === '' ? null : String(caseId),
      kind: String(payload.kind ?? ''),
      title: String(payload.title ?? ''),
      priority: String(payload.priority ?? ''),
      content_json: String(payload.contentJson ?? payload.content_json ?? '{}'),
      tag_ids: (Array.isArray(payload.tagIds ?? payload.tag_ids) ? (payload.tagIds ?? payload.tag_ids) : []).map(String),
      linked_source_ids: (Array.isArray(payload.linkedSourceIds ?? payload.linked_source_ids)
        ? (payload.linkedSourceIds ?? payload.linked_source_ids)
        : []
      ).map(String),
      attachments_json: String(payload.attachmentsJson ?? payload.attachments_json ?? '[]'),
      expected_version: expectedVersion == null ? null : Number(expectedVersion),
      change_note: String(payload.changeNote ?? payload.change_note ?? ''),
    };
    const body = requests.encodeProjectStudioCaseSaveRequest(JSON.stringify(request));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::ProjectStudioBody(CaseStatusSetRequest). payload: { projectId, caseId, status, reason? } - every downgrade requires reason. */
  projectStudioCaseStatusSetRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeProjectStudioCaseStatusSetRequest(
      String(payload.projectId ?? payload.project_id ?? ''),
      String(payload.caseId ?? payload.case_id ?? ''),
      String(payload.status ?? ''),
      String(payload.reason ?? ''),
    );
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::ProjectStudioBody(CasesBulkStatusRequest). payload: { projectId, caseIds:[], status, reason? }. */
  projectStudioCasesBulkStatusRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const request = {
      project_id: String(payload.projectId ?? payload.project_id ?? ''),
      case_ids: (Array.isArray(payload.caseIds ?? payload.case_ids) ? (payload.caseIds ?? payload.case_ids) : []).map(String),
      status: String(payload.status ?? ''),
      reason: String(payload.reason ?? ''),
    };
    const body = requests.encodeProjectStudioCasesBulkStatusRequest(JSON.stringify(request));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::ProjectStudioBody(CaseDuplicateRequest). payload: { projectId, caseId }. */
  projectStudioCaseDuplicateRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeProjectStudioCaseDuplicateRequest(
      String(payload.projectId ?? payload.project_id ?? ''),
      String(payload.caseId ?? payload.case_id ?? ''),
    );
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::ProjectStudioBody(CaseDeleteRequest). payload: { projectId, caseId }. */
  projectStudioCaseDeleteRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeProjectStudioCaseDeleteRequest(
      String(payload.projectId ?? payload.project_id ?? ''),
      String(payload.caseId ?? payload.case_id ?? ''),
    );
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::ProjectStudioBody(CaseVersionGetRequest). payload: { projectId, caseId, version }. */
  projectStudioCaseVersionGetRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeProjectStudioCaseVersionGetRequest(
      String(payload.projectId ?? payload.project_id ?? ''),
      String(payload.caseId ?? payload.case_id ?? ''),
      Number(payload.version ?? 0),
    );
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::ProjectStudioBody(CaseRestoreVersionRequest). payload: { projectId, caseId, version, expectedVersion } - restore = NEW version (append-only history). */
  projectStudioCaseRestoreVersionRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeProjectStudioCaseRestoreVersionRequest(
      String(payload.projectId ?? payload.project_id ?? ''),
      String(payload.caseId ?? payload.case_id ?? ''),
      Number(payload.version ?? 0),
      Number(payload.expectedVersion ?? payload.expected_version ?? 0),
    );
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::ProjectStudioBody(CasesImportCsvRequest). payload: { projectId, csvText, dryRun? } - server clamps 2 MiB / 500 rows, dryRun only validates. */
  projectStudioCasesImportCsvRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const request = {
      project_id: String(payload.projectId ?? payload.project_id ?? ''),
      csv_text: String(payload.csvText ?? payload.csv_text ?? ''),
      dry_run: !!(payload.dryRun ?? payload.dry_run ?? false),
    };
    const body = requests.encodeProjectStudioCasesImportCsvRequest(JSON.stringify(request));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::ProjectStudioBody(AttachmentGetRequest). Reads a bounded task attachment range. */
  projectStudioAttachmentGetRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const stepIndex = payload.stepIndex ?? payload.step_index ?? null;
    const body = requests.encodeProjectStudioAttachmentGetRequest(
      String(payload.projectId ?? payload.project_id ?? ''),
      String(payload.ownerKind ?? payload.owner_kind ?? ''),
      String(payload.ownerId ?? payload.owner_id ?? ''),
      stepIndex == null ? null : Number(stepIndex),
      String(payload.sha256 ?? ''),
      BigInt(payload.offset ?? 0),
      Number(payload.maxBytes ?? payload.max_bytes ?? 0),
      !!(payload.preview ?? false),
    );
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  projectStudioAttachmentUploadStatusRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeProjectStudioAttachmentUploadStatusRequest(JSON.stringify({
      project_id: String(payload.projectId ?? payload.project_id ?? ''),
      upload_id: String(payload.uploadId ?? payload.upload_id ?? ''),
    }));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  projectStudioAttachmentUploadChunkRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const bytes = payload.bytes instanceof Uint8Array ? payload.bytes : new Uint8Array(payload.bytes ?? []);
    const body = requests.encodeProjectStudioAttachmentUploadChunkRequest(
      String(payload.projectId ?? payload.project_id ?? ''),
      String(payload.uploadId ?? payload.upload_id ?? ''),
      String(payload.filename ?? ''),
      String(payload.mime ?? ''),
      String(payload.sha256 ?? ''),
      BigInt(payload.totalSize ?? payload.total_size ?? 0),
      BigInt(payload.offset ?? 0),
      bytes,
    );
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  projectStudioAttachmentUploadCancelRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeProjectStudioAttachmentUploadCancelRequest(JSON.stringify({
      project_id: String(payload.projectId ?? payload.project_id ?? ''),
      upload_id: String(payload.uploadId ?? payload.upload_id ?? ''),
    }));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  projectStudioAttachmentPreviewRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeProjectStudioAttachmentPreviewRequest(JSON.stringify({
      project_id: String(payload.projectId ?? payload.project_id ?? ''),
      owner_kind: String(payload.ownerKind ?? payload.owner_kind ?? ''),
      owner_id: String(payload.ownerId ?? payload.owner_id ?? ''),
      step_index: payload.stepIndex ?? payload.step_index ?? null,
      sha256: String(payload.sha256 ?? ''),
      retry: !!payload.retry,
    }));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  projectStudioAttachmentUsageRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeProjectStudioAttachmentUsageRequest(JSON.stringify({
      project_id: String(payload.projectId ?? payload.project_id ?? ''),
      offset: Number(payload.offset ?? 0),
      limit: Number(payload.limit ?? 25),
    }));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::ProjectStudioBody(SuitesListRequest). payload: { projectId }. */
  projectStudioSuitesListRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeProjectStudioSuitesListRequest(String(payload.projectId ?? payload.project_id ?? ''));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::ProjectStudioBody(SuiteGetRequest). payload: { projectId, suiteId }. */
  projectStudioSuiteGetRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeProjectStudioSuiteGetRequest(
      String(payload.projectId ?? payload.project_id ?? ''),
      String(payload.suiteId ?? payload.suite_id ?? ''),
    );
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::ProjectStudioBody(SuiteSaveRequest). payload: { projectId, suiteId?, name, description?, caseIds:[] } - suiteId null = create, case order = positions. */
  projectStudioSuiteSaveRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const suiteId = payload.suiteId ?? payload.suite_id;
    const request = {
      project_id: String(payload.projectId ?? payload.project_id ?? ''),
      suite_id: suiteId == null || suiteId === '' ? null : String(suiteId),
      name: String(payload.name ?? ''),
      description: String(payload.description ?? ''),
      case_ids: (Array.isArray(payload.caseIds ?? payload.case_ids) ? (payload.caseIds ?? payload.case_ids) : []).map(String),
    };
    const body = requests.encodeProjectStudioSuiteSaveRequest(JSON.stringify(request));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::ProjectStudioBody(SuiteDeleteRequest). payload: { projectId, suiteId }. */
  projectStudioSuiteDeleteRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeProjectStudioSuiteDeleteRequest(
      String(payload.projectId ?? payload.project_id ?? ''),
      String(payload.suiteId ?? payload.suite_id ?? ''),
    );
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::ProjectStudioBody(RunsListRequest). payload: { projectId, status?, runType?, offset?, limit? }. */
  projectStudioRunsListRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeProjectStudioRunsListRequest(
      String(payload.projectId ?? payload.project_id ?? ''),
      String(payload.status ?? ''),
      String(payload.runType ?? payload.run_type ?? ''),
      Number(payload.offset ?? 0),
      Number(payload.limit ?? 50),
    );
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::ProjectStudioBody(RunCreateRequest). payload: { projectId, name, suiteId? XOR caseIds? XOR fromFailedRunId?, envNote?, assignmentMode, singleAssignee?, assignments:[{caseId,userId}] }. */
  projectStudioRunCreateRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const assignments = (Array.isArray(payload.assignments) ? payload.assignments : []).map((a) => ({
      case_id: String(a.caseId ?? a.case_id ?? ''),
      user_id: String(a.userId ?? a.user_id ?? ''),
    }));
    const request = {
      project_id: String(payload.projectId ?? payload.project_id ?? ''),
      name: String(payload.name ?? ''),
      suite_id: String(payload.suiteId ?? payload.suite_id ?? ''),
      case_ids: (Array.isArray(payload.caseIds ?? payload.case_ids) ? (payload.caseIds ?? payload.case_ids) : []).map(String),
      from_failed_run_id: String(payload.fromFailedRunId ?? payload.from_failed_run_id ?? ''),
      env_note: String(payload.envNote ?? payload.env_note ?? ''),
      assignment_mode: String(payload.assignmentMode ?? payload.assignment_mode ?? ''),
      single_assignee: String(payload.singleAssignee ?? payload.single_assignee ?? ''),
      assignments,
    };
    const body = requests.encodeProjectStudioRunCreateRequest(JSON.stringify(request));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::ProjectStudioBody(RunGetRequest). payload: { projectId, runId }. */
  projectStudioRunGetRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeProjectStudioRunGetRequest(
      String(payload.projectId ?? payload.project_id ?? ''),
      String(payload.runId ?? payload.run_id ?? ''),
    );
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::ProjectStudioBody(RunCloseRequest). payload: { projectId, runId, cancelled? }. */
  projectStudioRunCloseRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeProjectStudioRunCloseRequest(
      String(payload.projectId ?? payload.project_id ?? ''),
      String(payload.runId ?? payload.run_id ?? ''),
      !!payload.cancelled,
    );
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::ProjectStudioBody(RunDeleteRequest). payload: { projectId, runId }. */
  projectStudioRunDeleteRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeProjectStudioRunDeleteRequest(
      String(payload.projectId ?? payload.project_id ?? ''),
      String(payload.runId ?? payload.run_id ?? ''),
    );
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::ProjectStudioBody(RunItemClaimRequest). payload: { projectId, runId, itemId? } - itemId omitted = claim nearest pool item (atomic server-side). */
  projectStudioRunItemClaimRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const itemId = payload.itemId ?? payload.item_id;
    const body = requests.encodeProjectStudioRunItemClaimRequest(
      String(payload.projectId ?? payload.project_id ?? ''),
      String(payload.runId ?? payload.run_id ?? ''),
      itemId == null || itemId === '' ? undefined : String(itemId),
    );
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::ProjectStudioBody(RunItemReleaseRequest). payload: { projectId, itemId }. */
  projectStudioRunItemReleaseRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeProjectStudioRunItemReleaseRequest(
      String(payload.projectId ?? payload.project_id ?? ''),
      String(payload.itemId ?? payload.item_id ?? ''),
    );
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::ProjectStudioBody(RunItemGetRequest). payload: { projectId, itemId }. */
  projectStudioRunItemGetRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeProjectStudioRunItemGetRequest(
      String(payload.projectId ?? payload.project_id ?? ''),
      String(payload.itemId ?? payload.item_id ?? ''),
    );
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::ProjectStudioBody(RunStepSetRequest). payload: { projectId, itemId, stepIndex, status, note?, attachmentsJson? }. */
  projectStudioRunStepSetRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const request = {
      project_id: String(payload.projectId ?? payload.project_id ?? ''),
      item_id: String(payload.itemId ?? payload.item_id ?? ''),
      step_index: Number(payload.stepIndex ?? payload.step_index ?? 0),
      status: String(payload.status ?? ''),
      note: String(payload.note ?? ''),
      attachments_json: String(payload.attachmentsJson ?? payload.attachments_json ?? ''),
    };
    const body = requests.encodeProjectStudioRunStepSetRequest(JSON.stringify(request));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::ProjectStudioBody(RunItemFinishRequest). payload: { projectId, itemId, status?, resultNote?, testerConfig?, durationSecs, attachmentsJson? } - empty status = server derives the verdict. */
  projectStudioRunItemFinishRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const request = {
      project_id: String(payload.projectId ?? payload.project_id ?? ''),
      item_id: String(payload.itemId ?? payload.item_id ?? ''),
      status: String(payload.status ?? ''),
      result_note: String(payload.resultNote ?? payload.result_note ?? ''),
      tester_config: String(payload.testerConfig ?? payload.tester_config ?? ''),
      duration_secs: Number(payload.durationSecs ?? payload.duration_secs ?? 0),
      attachments_json: String(payload.attachmentsJson ?? payload.attachments_json ?? ''),
    };
    const body = requests.encodeProjectStudioRunItemFinishRequest(JSON.stringify(request));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::ProjectStudioBody(MyTestWorkRequest) - cross-project, no payload. */
  projectStudioMyTestWorkRequest(correlationId, sequence = 1) {
    assertReady();
    const body = requests.encodeProjectStudioMyTestWorkRequest();
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::ProjectStudioBody(TasksListRequest). payload: { projectId, taskType?, status?, assignedTo?, search?, offset?, limit? }. */
  projectStudioTasksListRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeProjectStudioTasksListRequest(
      String(payload.projectId ?? payload.project_id ?? ''),
      String(payload.taskType ?? payload.task_type ?? ''),
      String(payload.status ?? ''),
      String(payload.assignedTo ?? payload.assigned_to ?? ''),
      String(payload.search ?? ''),
      Number(payload.offset ?? 0),
      Number(payload.limit ?? 50),
      payload.severity == null || payload.severity === '' ? undefined : String(payload.severity),
      !!(payload.includeArchived ?? payload.include_archived ?? false),
      String(payload.scope ?? 'single'),
      JSON.stringify(Array.isArray(payload.sourceProjectIds ?? payload.source_project_ids) ? (payload.sourceProjectIds ?? payload.source_project_ids).map(String) : []),
    );
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::ProjectStudioBody(TaskGetRequest). payload: { projectId, taskId }. */
  projectStudioTaskGetRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeProjectStudioTaskGetRequest(
      String(payload.projectId ?? payload.project_id ?? ''),
      String(payload.taskId ?? payload.task_id ?? ''),
    );
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::ProjectStudioBody(TaskSaveRequest). payload: { projectId, taskId?, taskType, title, descriptionMd?, severity?, priority, status, assignedTo?, dueDate?, linksJson?, attachmentsJson? } - taskId null = create, defects require severity. */
  projectStudioTaskSaveRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const taskId = payload.taskId ?? payload.task_id;
    const request = {
      project_id: String(payload.projectId ?? payload.project_id ?? ''),
      task_id: taskId == null || taskId === '' ? null : String(taskId),
      task_type: String(payload.taskType ?? payload.task_type ?? ''),
      title: String(payload.title ?? ''),
      description_md: String(payload.descriptionMd ?? payload.description_md ?? ''),
      severity: String(payload.severity ?? ''),
      priority: String(payload.priority ?? ''),
      status: String(payload.status ?? ''),
      assigned_to: String(payload.assignedTo ?? payload.assigned_to ?? ''),
      due_date: String(payload.dueDate ?? payload.due_date ?? ''),
      parent_task_id: payload.parentTaskId ?? payload.parent_task_id ?? null,
      links_json: String(payload.linksJson ?? payload.links_json ?? ''),
      attachments_json: String(payload.attachmentsJson ?? payload.attachments_json ?? ''),
    };
    const body = requests.encodeProjectStudioTaskSaveRequest(JSON.stringify(request));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::ProjectStudioBody(TaskDeleteRequest). payload: { projectId, taskId }. */
  projectStudioTaskDeleteRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeProjectStudioTaskDeleteRequest(
      String(payload.projectId ?? payload.project_id ?? ''),
      String(payload.taskId ?? payload.task_id ?? ''),
    );
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::ProjectStudioBody(TaskCommentAddRequest). payload: { projectId, taskId, bodyMd, mentionUserIds }. */
  projectStudioTaskCommentAddRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeProjectStudioTaskCommentAddRequest(
      String(payload.projectId ?? payload.project_id ?? ''),
      String(payload.taskId ?? payload.task_id ?? ''),
      String(payload.bodyMd ?? payload.body_md ?? ''),
      JSON.stringify((payload.mentionUserIds ?? payload.mention_user_ids ?? []).map(String)),
    );
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::ProjectStudioBody(TaskCommentEditRequest). payload: { projectId, commentId, bodyMd, mentionUserIds }. */
  projectStudioTaskCommentEditRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeProjectStudioTaskCommentEditRequest(
      String(payload.projectId ?? payload.project_id ?? ''),
      String(payload.commentId ?? payload.comment_id ?? ''),
      String(payload.bodyMd ?? payload.body_md ?? ''),
      JSON.stringify((payload.mentionUserIds ?? payload.mention_user_ids ?? []).map(String)),
    );
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::ProjectStudioBody(TaskCommentDeleteRequest). payload: { projectId, commentId }. */
  projectStudioTaskCommentDeleteRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeProjectStudioTaskCommentDeleteRequest(
      String(payload.projectId ?? payload.project_id ?? ''),
      String(payload.commentId ?? payload.comment_id ?? ''),
    );
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  projectStudioTaskArchiveRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeProjectStudioTaskArchiveRequest(JSON.stringify({
      project_id: String(payload.projectId ?? payload.project_id ?? ''),
      task_id: String(payload.taskId ?? payload.task_id ?? ''),
      archived: !!payload.archived,
    }));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  projectStudioTaskHandoverRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeProjectStudioTaskHandoverRequest(JSON.stringify({
      project_id: String(payload.projectId ?? payload.project_id ?? ''),
      task_id: String(payload.taskId ?? payload.task_id ?? ''),
      assigned_to: String(payload.assignedTo ?? payload.assigned_to ?? ''),
      note_md: String(payload.noteMd ?? payload.note_md ?? ''),
      mention_user_ids: payload.mentionUserIds ?? payload.mention_user_ids ?? [],
    }));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  projectStudioTaskTypesListRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeProjectStudioTaskTypesListRequest(JSON.stringify({
      project_id: String(payload.projectId ?? payload.project_id ?? ''),
    }));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  projectStudioTaskTypeSaveRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeProjectStudioTaskTypeSaveRequest(JSON.stringify({
      project_id: String(payload.projectId ?? payload.project_id ?? ''),
      type_id: String(payload.typeId ?? payload.type_id ?? ''),
      name: String(payload.name ?? ''),
      description: String(payload.description ?? ''),
      sort_order: Number(payload.sortOrder ?? payload.sort_order ?? 0),
      active: !!payload.active,
    }));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  projectStudioTaskEventsRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const beforeId = payload.beforeId ?? payload.before_id ?? null;
    const body = requests.encodeProjectStudioTaskEventsRequest(JSON.stringify({
      project_id: String(payload.projectId ?? payload.project_id ?? ''),
      task_id: String(payload.taskId ?? payload.task_id ?? ''),
      before_id: beforeId == null ? null : Number(beforeId),
      limit: Number(payload.limit ?? 50),
    }));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  projectStudioTaskLinksListRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeProjectStudioTaskLinksListRequest(JSON.stringify({
      project_id: String(payload.projectId ?? payload.project_id ?? ''),
      task_id: String(payload.taskId ?? payload.task_id ?? ''),
    }));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  projectStudioTaskLinkSaveRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeProjectStudioTaskLinkSaveRequest(JSON.stringify({
      project_id: String(payload.projectId ?? payload.project_id ?? ''),
      source_task_id: String(payload.sourceTaskId ?? payload.source_task_id ?? ''),
      target_task_id: String(payload.targetTaskId ?? payload.target_task_id ?? ''),
      kind: String(payload.kind ?? ''),
      lag_days: Number(payload.lagDays ?? payload.lag_days ?? 0),
    }));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  projectStudioTaskLinkDeleteRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeProjectStudioTaskLinkDeleteRequest(JSON.stringify({
      project_id: String(payload.projectId ?? payload.project_id ?? ''),
      link_id: Number(payload.linkId ?? payload.link_id ?? 0),
    }));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::ProjectStudioBody(GenerationStartRequest). payload: { projectId, kind, sourceIds:[], requestedCount?, instructions?, agentId? } - agentId null = project 'generator_manual' binding. */
  projectStudioGenerationStartRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const agentId = payload.agentId ?? payload.agent_id;
    const request = {
      project_id: String(payload.projectId ?? payload.project_id ?? ''),
      kind: String(payload.kind ?? ''),
      source_ids: (Array.isArray(payload.sourceIds ?? payload.source_ids) ? (payload.sourceIds ?? payload.source_ids) : []).map(String),
      requested_count: Number(payload.requestedCount ?? payload.requested_count ?? 0),
      instructions: String(payload.instructions ?? ''),
      agent_id: agentId == null || agentId === '' ? null : String(agentId),
    };
    const body = requests.encodeProjectStudioGenerationStartRequest(JSON.stringify(request));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::ProjectStudioBody(GenerationsListRequest). payload: { projectId }. */
  projectStudioGenerationsListRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeProjectStudioGenerationsListRequest(String(payload.projectId ?? payload.project_id ?? ''));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::ProjectStudioBody(GenerationGetRequest). payload: { projectId, genId } - polling is the progress source of truth. */
  projectStudioGenerationGetRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeProjectStudioGenerationGetRequest(
      String(payload.projectId ?? payload.project_id ?? ''),
      String(payload.genId ?? payload.gen_id ?? ''),
    );
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::ProjectStudioBody(GenerationCancelRequest). payload: { projectId, genId }. */
  projectStudioGenerationCancelRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeProjectStudioGenerationCancelRequest(
      String(payload.projectId ?? payload.project_id ?? ''),
      String(payload.genId ?? payload.gen_id ?? ''),
    );
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::ProjectStudioBody(GenerationReviewRequest). payload: { projectId, genId, acceptCaseIds:[], rejectCaseIds:[] }. */
  projectStudioGenerationReviewRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const request = {
      project_id: String(payload.projectId ?? payload.project_id ?? ''),
      gen_id: String(payload.genId ?? payload.gen_id ?? ''),
      accept_case_ids: (Array.isArray(payload.acceptCaseIds ?? payload.accept_case_ids)
        ? (payload.acceptCaseIds ?? payload.accept_case_ids)
        : []
      ).map(String),
      reject_case_ids: (Array.isArray(payload.rejectCaseIds ?? payload.reject_case_ids)
        ? (payload.rejectCaseIds ?? payload.reject_case_ids)
        : []
      ).map(String),
    };
    const body = requests.encodeProjectStudioGenerationReviewRequest(JSON.stringify(request));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::ProjectStudioBody(GenerationDeleteRequest). payload: { projectId, genId }. */
  projectStudioGenerationDeleteRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeProjectStudioGenerationDeleteRequest(
      String(payload.projectId ?? payload.project_id ?? ''),
      String(payload.genId ?? payload.gen_id ?? ''),
    );
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::ProjectStudioBody(NotificationsListRequest). payload: { onlyUnread?, beforeId?, limit? } - caller-scoped, no projectId. */
  projectStudioNotificationsListRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const beforeId = payload.beforeId ?? payload.before_id;
    const body = requests.encodeProjectStudioNotificationsListRequest(
      !!(payload.onlyUnread ?? payload.only_unread ?? false),
      beforeId == null || beforeId === '' ? undefined : String(beforeId),
      Number(payload.limit ?? 50),
    );
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::ProjectStudioBody(NotificationsMarkReadRequest). payload: { notificationIds:[] } - empty = mark ALL as read. */
  projectStudioNotificationsMarkReadRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const request = {
      notification_ids: (Array.isArray(payload.notificationIds ?? payload.notification_ids)
        ? (payload.notificationIds ?? payload.notification_ids)
        : []
      ).map(String),
    };
    const body = requests.encodeProjectStudioNotificationsMarkReadRequest(JSON.stringify(request));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::ProjectStudioBody(ReportQueryRequest). payload: { projectId, report, fromDate?, toDate?, suiteId?, runIds?:[] } - rows_json schema is per report; 'perf_compare' takes exactly two runIds. */
  projectStudioReportQueryRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const runIds = payload.runIds ?? payload.run_ids;
    const request = {
      project_id: String(payload.projectId ?? payload.project_id ?? ''),
      report: String(payload.report ?? ''),
      from_date: String(payload.fromDate ?? payload.from_date ?? ''),
      to_date: String(payload.toDate ?? payload.to_date ?? ''),
      suite_id: String(payload.suiteId ?? payload.suite_id ?? ''),
      run_ids: (Array.isArray(runIds) ? runIds : []).map(String),
    };
    const body = requests.encodeProjectStudioReportQueryRequest(JSON.stringify(request));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  // --- Project Studio F3: test environments, build profiles, runners,
  // automated runs, try-run, git/zip/api_spec sources, artifacts, code assist.
  // Multi-field mutating requests (EnvironmentSave, BuildProfileSave,
  // RunStartAuto, TryRunStart) serialize the whole snake_case field set as ONE
  // JSON string parsed by serde in WASM; simple requests keep explicit
  // parameters like the F1/F2 sections above. ---

  /** MessageBody::ProjectStudioBody(EnvironmentsListRequest). payload: { projectId }. */
  projectStudioEnvironmentsListRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeProjectStudioEnvironmentsListRequest(String(payload.projectId ?? payload.project_id ?? ''));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::ProjectStudioBody(EnvironmentSaveRequest). payload: { projectId, environmentId?, name, envType, baseUrl, authType, secret?, extraHeadersJson?, hostAllowlist:[], justification? } - environmentId null = create; secret null/undefined = keep stored, '' = clear, value = replace. */
  projectStudioEnvironmentSaveRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const environmentId = payload.environmentId ?? payload.environment_id;
    const secret = payload.secret;
    const request = {
      project_id: String(payload.projectId ?? payload.project_id ?? ''),
      environment_id: environmentId == null || environmentId === '' ? null : String(environmentId),
      name: String(payload.name ?? ''),
      env_type: String(payload.envType ?? payload.env_type ?? ''),
      base_url: String(payload.baseUrl ?? payload.base_url ?? ''),
      auth_type: String(payload.authType ?? payload.auth_type ?? ''),
      secret: secret == null ? null : String(secret),
      extra_headers_json: String(payload.extraHeadersJson ?? payload.extra_headers_json ?? ''),
      host_allowlist: (Array.isArray(payload.hostAllowlist ?? payload.host_allowlist)
        ? (payload.hostAllowlist ?? payload.host_allowlist)
        : []
      ).map(String),
      justification: String(payload.justification ?? ''),
    };
    const body = requests.encodeProjectStudioEnvironmentSaveRequest(JSON.stringify(request));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::ProjectStudioBody(EnvironmentDeleteRequest). payload: { projectId, environmentId }. */
  projectStudioEnvironmentDeleteRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeProjectStudioEnvironmentDeleteRequest(
      String(payload.projectId ?? payload.project_id ?? ''),
      String(payload.environmentId ?? payload.environment_id ?? ''),
    );
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::ProjectStudioBody(EnvApprovalsListRequest) - admin only, cross-project pending approvals; no payload. */
  projectStudioEnvApprovalsListRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeProjectStudioEnvApprovalsListRequest();
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::ProjectStudioBody(EnvApprovalDecideRequest). payload: { projectId, environmentId, approve, reason? } - rejection requires non-empty reason. */
  projectStudioEnvApprovalDecideRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeProjectStudioEnvApprovalDecideRequest(
      String(payload.projectId ?? payload.project_id ?? ''),
      String(payload.environmentId ?? payload.environment_id ?? ''),
      !!(payload.approve ?? false),
      String(payload.reason ?? ''),
    );
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::ProjectStudioBody(BuildProfileGetRequest). payload: { projectId, sourceId }. */
  projectStudioBuildProfileGetRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeProjectStudioBuildProfileGetRequest(
      String(payload.projectId ?? payload.project_id ?? ''),
      String(payload.sourceId ?? payload.source_id ?? ''),
    );
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::ProjectStudioBody(BuildProfileSaveRequest). payload: { projectId, sourceId, toolchain, baseImage?, installCmd?, testCmd, workdir? } - upserts the single profile of a source. */
  projectStudioBuildProfileSaveRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const request = {
      project_id: String(payload.projectId ?? payload.project_id ?? ''),
      source_id: String(payload.sourceId ?? payload.source_id ?? ''),
      toolchain: String(payload.toolchain ?? ''),
      base_image: String(payload.baseImage ?? payload.base_image ?? ''),
      install_cmd: String(payload.installCmd ?? payload.install_cmd ?? ''),
      test_cmd: String(payload.testCmd ?? payload.test_cmd ?? ''),
      workdir: String(payload.workdir ?? ''),
    };
    const body = requests.encodeProjectStudioBuildProfileSaveRequest(JSON.stringify(request));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::ProjectStudioBody(RunnersListRequest). payload: { projectId } - test-runner discovery. */
  projectStudioRunnersListRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeProjectStudioRunnersListRequest(String(payload.projectId ?? payload.project_id ?? ''));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::ProjectStudioBody(RunStartAutoRequest). payload: { projectId, name, suiteId? XOR caseIds? XOR fromRunId?, environmentId, runnerServiceId?, perfProfileJson? } - environment must be approved; empty runnerServiceId lets the server match by toolchain. */
  projectStudioRunStartAutoRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const request = {
      project_id: String(payload.projectId ?? payload.project_id ?? ''),
      name: String(payload.name ?? ''),
      suite_id: String(payload.suiteId ?? payload.suite_id ?? ''),
      case_ids: (Array.isArray(payload.caseIds ?? payload.case_ids) ? (payload.caseIds ?? payload.case_ids) : []).map(String),
      from_run_id: String(payload.fromRunId ?? payload.from_run_id ?? ''),
      environment_id: String(payload.environmentId ?? payload.environment_id ?? ''),
      runner_service_id: String(payload.runnerServiceId ?? payload.runner_service_id ?? ''),
      perf_profile_json: String(payload.perfProfileJson ?? payload.perf_profile_json ?? ''),
    };
    const body = requests.encodeProjectStudioRunStartAutoRequest(JSON.stringify(request));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::ProjectStudioBody(RunAutoGetRequest). payload: { projectId, runId } - polling snapshot, source of truth for automated-run progress. */
  projectStudioRunAutoGetRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeProjectStudioRunAutoGetRequest(
      String(payload.projectId ?? payload.project_id ?? ''),
      String(payload.runId ?? payload.run_id ?? ''),
    );
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::ProjectStudioBody(RunAutoCancelRequest). payload: { projectId, runId }. */
  projectStudioRunAutoCancelRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeProjectStudioRunAutoCancelRequest(
      String(payload.projectId ?? payload.project_id ?? ''),
      String(payload.runId ?? payload.run_id ?? ''),
    );
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::ProjectStudioBody(TryRunStartRequest) - STREAM-INITIATING (no plain response): chunks = TryRunStreamChunk, end = TryRunStreamEnd. payload: { projectId, tryId (client-minted), caseId, environmentId, contentJsonOverride?, language?, perfProfileJson? } - '' override = run the saved case content. */
  projectStudioTryRunStartRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const request = {
      project_id: String(payload.projectId ?? payload.project_id ?? ''),
      try_id: String(payload.tryId ?? payload.try_id ?? ''),
      case_id: String(payload.caseId ?? payload.case_id ?? ''),
      environment_id: String(payload.environmentId ?? payload.environment_id ?? ''),
      content_json_override: String(payload.contentJsonOverride ?? payload.content_json_override ?? ''),
      language: String(payload.language ?? ''),
      perf_profile_json: String(payload.perfProfileJson ?? payload.perf_profile_json ?? ''),
    };
    const body = requests.encodeProjectStudioTryRunStartRequest(JSON.stringify(request));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::ProjectStudioBody(TryRunCancelRequest). payload: { projectId, tryId } - addresses the ephemeral execution by the client-minted tryId. */
  projectStudioTryRunCancelRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeProjectStudioTryRunCancelRequest(
      String(payload.projectId ?? payload.project_id ?? ''),
      String(payload.tryId ?? payload.try_id ?? ''),
    );
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::ProjectStudioBody(SourceRefreshRequest). payload: { projectId, sourceId } - git sources only: fetch + delta re-index. */
  projectStudioSourceRefreshRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeProjectStudioSourceRefreshRequest(
      String(payload.projectId ?? payload.project_id ?? ''),
      String(payload.sourceId ?? payload.source_id ?? ''),
    );
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::ProjectStudioBody(ApiSpecEndpointsRequest). payload: { projectId, sourceId } - parsed endpoint list of an api_spec source. */
  projectStudioApiSpecEndpointsRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeProjectStudioApiSpecEndpointsRequest(
      String(payload.projectId ?? payload.project_id ?? ''),
      String(payload.sourceId ?? payload.source_id ?? ''),
    );
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::ProjectStudioBody(SourceSecretSetRequest). payload: { projectId, sourceId, token? } - token null/'' = clear the stored git token (input-only, reads never return it). */
  projectStudioSourceSecretSetRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const token = payload.token;
    const body = requests.encodeProjectStudioSourceSecretSetRequest(
      String(payload.projectId ?? payload.project_id ?? ''),
      String(payload.sourceId ?? payload.source_id ?? ''),
      token == null || token === '' ? undefined : String(token),
    );
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::ProjectStudioBody(RunArtifactGetRequest). payload: { projectId, artifactId, maxBytes? } - server clamps to 32 MiB, response.bytes arrives as Uint8Array. */
  projectStudioRunArtifactGetRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeProjectStudioRunArtifactGetRequest(
      String(payload.projectId ?? payload.project_id ?? ''),
      String(payload.artifactId ?? payload.artifact_id ?? ''),
      Number(payload.maxBytes ?? payload.max_bytes ?? 0),
    );
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::ProjectStudioBody(RunAutoStreamRequest). payload: { projectId, runId } - subscribe to the live view of an automated run (chunks = RunAutoStreamChunk, end = RunAutoStreamEnd). */
  projectStudioRunAutoStreamRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeProjectStudioRunAutoStreamRequest(
      String(payload.projectId ?? payload.project_id ?? ''),
      String(payload.runId ?? payload.run_id ?? ''),
    );
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::ProjectStudioBody(CodeAssistRequest) - STREAM-INITIATING: tokens via CodeAssistStreamChunk, final proposal in CodeAssistStreamEnd. payload: { projectId, caseId, kind, selection?, instruction, fullContent } - '' selection = whole script. */
  projectStudioCodeAssistRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeProjectStudioCodeAssistRequest(
      String(payload.projectId ?? payload.project_id ?? ''),
      String(payload.caseId ?? payload.case_id ?? ''),
      String(payload.kind ?? ''),
      String(payload.selection ?? ''),
      String(payload.instruction ?? ''),
      String(payload.fullContent ?? payload.full_content ?? ''),
    );
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  // --- Project Studio F4: run schedules, ML Studio links, kanban status,
  // project export/import. Multi-field mutating requests (ScheduleSave,
  // MlProjectCreateFromProject, MlLinkAttach, MlLinkUpdate, ProjectExportStart,
  // ProjectImportApply) serialize the whole snake_case field set as ONE JSON
  // string parsed by serde in WASM; simple requests keep explicit parameters
  // like the F1/F2/F3 sections above. ---

  /** MessageBody::ProjectStudioBody(SchedulesListRequest). payload: { projectId } - response also carries the node's serverTimezone. */
  projectStudioSchedulesListRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeProjectStudioSchedulesListRequest(String(payload.projectId ?? payload.project_id ?? ''));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::ProjectStudioBody(ScheduleSaveRequest). payload: { projectId, scheduleId?, name, runType, suiteId?, caseIds?:[], environmentId?, runnerServiceId?, perfProfileJson?, assignmentMode?, assignees?:[], scheduleKind, scheduleExpr, timezone?, enabled } - scheduleId null = create; this is the COMPLETE definition, every omitted field is a real clear (use projectStudioScheduleSetEnabledRequest for the row toggle). */
  projectStudioScheduleSaveRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const scheduleId = payload.scheduleId ?? payload.schedule_id;
    const request = {
      project_id: String(payload.projectId ?? payload.project_id ?? ''),
      schedule_id: scheduleId == null || scheduleId === '' ? null : String(scheduleId),
      name: String(payload.name ?? ''),
      run_type: String(payload.runType ?? payload.run_type ?? ''),
      suite_id: String(payload.suiteId ?? payload.suite_id ?? ''),
      case_ids: (Array.isArray(payload.caseIds ?? payload.case_ids) ? (payload.caseIds ?? payload.case_ids) : []).map(String),
      environment_id: String(payload.environmentId ?? payload.environment_id ?? ''),
      runner_service_id: String(payload.runnerServiceId ?? payload.runner_service_id ?? ''),
      perf_profile_json: String(payload.perfProfileJson ?? payload.perf_profile_json ?? ''),
      assignment_mode: String(payload.assignmentMode ?? payload.assignment_mode ?? ''),
      assignees: (Array.isArray(payload.assignees) ? payload.assignees : []).map(String),
      schedule_kind: String(payload.scheduleKind ?? payload.schedule_kind ?? ''),
      schedule_expr: String(payload.scheduleExpr ?? payload.schedule_expr ?? ''),
      timezone: String(payload.timezone ?? ''),
      enabled: !!(payload.enabled ?? false),
    };
    const body = requests.encodeProjectStudioScheduleSaveRequest(JSON.stringify(request));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::ProjectStudioBody(ScheduleDeleteRequest). payload: { projectId, scheduleId }. */
  projectStudioScheduleDeleteRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeProjectStudioScheduleDeleteRequest(
      String(payload.projectId ?? payload.project_id ?? ''),
      String(payload.scheduleId ?? payload.schedule_id ?? ''),
    );
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::ProjectStudioBody(ScheduleSetEnabledRequest). payload: { projectId, scheduleId, enabled } - row toggle; re-enabling recomputes nextRunAt and clears the breaker. */
  projectStudioScheduleSetEnabledRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeProjectStudioScheduleSetEnabledRequest(
      String(payload.projectId ?? payload.project_id ?? ''),
      String(payload.scheduleId ?? payload.schedule_id ?? ''),
      !!(payload.enabled ?? false),
    );
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::ProjectStudioBody(ScheduleRunNowRequest). payload: { projectId, scheduleId } - fires through the same gate chain as the loop, never moves nextRunAt. */
  projectStudioScheduleRunNowRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeProjectStudioScheduleRunNowRequest(
      String(payload.projectId ?? payload.project_id ?? ''),
      String(payload.scheduleId ?? payload.schedule_id ?? ''),
    );
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::ProjectStudioBody(ScheduleRunsListRequest). payload: { projectId, scheduleId, limit? } - trigger history of one schedule. */
  projectStudioScheduleRunsListRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeProjectStudioScheduleRunsListRequest(
      String(payload.projectId ?? payload.project_id ?? ''),
      String(payload.scheduleId ?? payload.schedule_id ?? ''),
      Number(payload.limit ?? 0),
    );
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::ProjectStudioBody(MlLinksListRequest). payload: { projectId } - response carries canManage for the create/attach/detach actions. */
  projectStudioMlLinksListRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeProjectStudioMlLinksListRequest(String(payload.projectId ?? payload.project_id ?? ''));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::ProjectStudioBody(MlProjectCreateFromProjectRequest). payload: { projectId, mlName, projectType, roleMap:[{projectRole, mlRole}], syncPermissions, label? }. */
  projectStudioMlProjectCreateFromProjectRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const roleMap = payload.roleMap ?? payload.role_map;
    const request = {
      project_id: String(payload.projectId ?? payload.project_id ?? ''),
      ml_name: String(payload.mlName ?? payload.ml_name ?? ''),
      project_type: String(payload.projectType ?? payload.project_type ?? ''),
      role_map: (Array.isArray(roleMap) ? roleMap : []).map((r) => ({
        project_role: String(r.projectRole ?? r.project_role ?? ''),
        ml_role: String(r.mlRole ?? r.ml_role ?? ''),
      })),
      sync_permissions: !!(payload.syncPermissions ?? payload.sync_permissions ?? false),
      label: String(payload.label ?? ''),
    };
    const body = requests.encodeProjectStudioMlProjectCreateFromProjectRequest(JSON.stringify(request));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::ProjectStudioBody(MlProjectCandidatesRequest). payload: { projectId } - ML projects the caller OWNS and that are not linked yet. */
  projectStudioMlProjectCandidatesRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeProjectStudioMlProjectCandidatesRequest(String(payload.projectId ?? payload.project_id ?? ''));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::ProjectStudioBody(MlLinkAttachRequest). payload: { projectId, mlProjectId, label?, syncPermissions, roleMap?:[{projectRole, mlRole}] }. */
  projectStudioMlLinkAttachRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const roleMap = payload.roleMap ?? payload.role_map;
    const request = {
      project_id: String(payload.projectId ?? payload.project_id ?? ''),
      ml_project_id: String(payload.mlProjectId ?? payload.ml_project_id ?? ''),
      label: String(payload.label ?? ''),
      sync_permissions: !!(payload.syncPermissions ?? payload.sync_permissions ?? false),
      role_map: (Array.isArray(roleMap) ? roleMap : []).map((r) => ({
        project_role: String(r.projectRole ?? r.project_role ?? ''),
        ml_role: String(r.mlRole ?? r.ml_role ?? ''),
      })),
    };
    const body = requests.encodeProjectStudioMlLinkAttachRequest(JSON.stringify(request));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::ProjectStudioBody(MlLinkUpdateRequest). payload: { projectId, linkId, label?, syncPermissions, roleMap?:[{projectRole, mlRole}] }. */
  projectStudioMlLinkUpdateRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const roleMap = payload.roleMap ?? payload.role_map;
    const request = {
      project_id: String(payload.projectId ?? payload.project_id ?? ''),
      link_id: String(payload.linkId ?? payload.link_id ?? ''),
      label: String(payload.label ?? ''),
      sync_permissions: !!(payload.syncPermissions ?? payload.sync_permissions ?? false),
      role_map: (Array.isArray(roleMap) ? roleMap : []).map((r) => ({
        project_role: String(r.projectRole ?? r.project_role ?? ''),
        ml_role: String(r.mlRole ?? r.ml_role ?? ''),
      })),
    };
    const body = requests.encodeProjectStudioMlLinkUpdateRequest(JSON.stringify(request));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::ProjectStudioBody(MlLinkDetachRequest). payload: { projectId, linkId, revokeMembers } - revokeMembers also drops the ML memberships this link granted; the ML project is never deleted. */
  projectStudioMlLinkDetachRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeProjectStudioMlLinkDetachRequest(
      String(payload.projectId ?? payload.project_id ?? ''),
      String(payload.linkId ?? payload.link_id ?? ''),
      !!(payload.revokeMembers ?? payload.revoke_members ?? false),
    );
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::ProjectStudioBody(MlLinkSyncNowRequest). payload: { projectId, linkId }. */
  projectStudioMlLinkSyncNowRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeProjectStudioMlLinkSyncNowRequest(
      String(payload.projectId ?? payload.project_id ?? ''),
      String(payload.linkId ?? payload.link_id ?? ''),
    );
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::ProjectStudioBody(TaskStatusSetRequest). payload: { projectId, taskId, status } - status-only kanban move; TaskSave would clear descriptionMd and attachments. */
  projectStudioTaskStatusSetRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeProjectStudioTaskStatusSetRequest(
      String(payload.projectId ?? payload.project_id ?? ''),
      String(payload.taskId ?? payload.task_id ?? ''),
      String(payload.status ?? ''),
    );
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::ProjectStudioBody(ProjectExportStartRequest). payload: { projectId, includeRuns, includeVectors, includeUserNames } - includeUserNames copies display names into the archive (personal data, audited). */
  projectStudioProjectExportStartRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const request = {
      project_id: String(payload.projectId ?? payload.project_id ?? ''),
      include_runs: !!(payload.includeRuns ?? payload.include_runs ?? false),
      include_vectors: !!(payload.includeVectors ?? payload.include_vectors ?? false),
      include_user_names: !!(payload.includeUserNames ?? payload.include_user_names ?? false),
      scope: String(payload.scope ?? 'node'),
    };
    const body = requests.encodeProjectStudioProjectExportStartRequest(JSON.stringify(request));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::ProjectStudioBody(ProjectExportStatusRequest). payload: { projectId, jobId } - polling is the source of truth; the finished archive is downloaded over the returned signedUrl, not the binary protocol. */
  projectStudioProjectExportStatusRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeProjectStudioProjectExportStatusRequest(
      String(payload.projectId ?? payload.project_id ?? ''),
      String(payload.jobId ?? payload.job_id ?? ''),
    );
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::ProjectStudioBody(ProjectImportUploadChunkRequest). payload: { uploadId (client-minted), filename, seq, totalChunks, bytes:Uint8Array } - no projectId: the project does not exist yet. */
  projectStudioProjectImportUploadChunkRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const raw = payload.bytes;
    const bytes = raw instanceof Uint8Array ? raw : new Uint8Array(raw ?? []);
    const body = requests.encodeProjectStudioProjectImportUploadChunkRequest(
      String(payload.uploadId ?? payload.upload_id ?? ''),
      String(payload.filename ?? ''),
      Number(payload.seq ?? 0),
      Number(payload.totalChunks ?? payload.total_chunks ?? 0),
      bytes,
    );
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::ProjectStudioBody(ProjectImportPreviewRequest). payload: { uploadId } - reads ONLY the archive manifest, nothing is unpacked before confirmation. */
  projectStudioProjectImportPreviewRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeProjectStudioProjectImportPreviewRequest(String(payload.uploadId ?? payload.upload_id ?? ''));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::ProjectStudioBody(ProjectImportApplyRequest). payload: { uploadId, nameOverride?, importVectors, importRuns }. */
  projectStudioProjectImportApplyRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const request = {
      upload_id: String(payload.uploadId ?? payload.upload_id ?? ''),
      name_override: String(payload.nameOverride ?? payload.name_override ?? ''),
      import_vectors: !!(payload.importVectors ?? payload.import_vectors ?? false),
      import_runs: !!(payload.importRuns ?? payload.import_runs ?? false),
    };
    const body = requests.encodeProjectStudioProjectImportApplyRequest(JSON.stringify(request));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::ProjectStudioBody(ProjectImportStatusRequest). payload: { jobId } - addressed by jobId alone: the project row exists only once the import succeeds. */
  projectStudioProjectImportStatusRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeProjectStudioProjectImportStatusRequest(String(payload.jobId ?? payload.job_id ?? ''));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::ProjectStudioBody(ArchiveStreamRequest) - STREAM-INITIATING (no plain response): chunks = ArchiveStreamChunk, end = ArchiveStreamEnd. payload: { jobId } - live progress of an export or import job, job owner only. */
  projectStudioArchiveStreamRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeProjectStudioArchiveStreamRequest(String(payload.jobId ?? payload.job_id ?? ''));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  projectStudioProjectTreeRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const request = {
      project_id: (payload.projectId ?? payload.project_id) == null ? null : String(payload.projectId ?? payload.project_id),
      include_ended: !!(payload.includeEnded ?? payload.include_ended ?? false),
      include_archived: !!(payload.includeArchived ?? payload.include_archived ?? false),
    };
    const body = requests.encodeProjectStudioProjectTreeRequest(JSON.stringify(request));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  projectStudioProjectMoveRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const request = {
      project_id: String(payload.projectId ?? payload.project_id ?? ''),
      new_parent_id: (payload.newParentId ?? payload.new_parent_id) == null ? null : String(payload.newParentId ?? payload.new_parent_id),
    };
    const body = requests.encodeProjectStudioProjectMoveRequest(JSON.stringify(request));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  projectStudioProjectInheritancePreviewRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const request = {
      project_id: String(payload.projectId ?? payload.project_id ?? ''),
      inherit_modules: !!(payload.inheritModules ?? payload.inherit_modules),
      inherit_task_types: !!(payload.inheritTaskTypes ?? payload.inherit_task_types),
    };
    const body = requests.encodeProjectStudioProjectInheritancePreviewRequest(JSON.stringify(request));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  projectStudioProjectInheritanceSaveRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const request = {
      project_id: String(payload.projectId ?? payload.project_id ?? ''),
      is_private: !!(payload.isPrivate ?? payload.is_private),
      inherit_modules: !!(payload.inheritModules ?? payload.inherit_modules),
      inherit_task_types: !!(payload.inheritTaskTypes ?? payload.inherit_task_types),
      modules: Array.isArray(payload.modules) ? payload.modules.map(String) : [],
    };
    const body = requests.encodeProjectStudioProjectInheritanceSaveRequest(JSON.stringify(request));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  projectStudioProjectLifecyclePreviewRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeProjectStudioProjectLifecyclePreviewRequest(JSON.stringify({ project_id: String(payload.projectId ?? payload.project_id ?? '') }));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  projectStudioProjectLifecycleRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const request = {
      project_id: String(payload.projectId ?? payload.project_id ?? ''),
      ended: !!payload.ended,
      confirmation_key: String(payload.confirmationKey ?? payload.confirmation_key ?? ''),
      reason: String(payload.reason ?? ''),
    };
    const body = requests.encodeProjectStudioProjectLifecycleRequest(JSON.stringify(request));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  projectStudioTaskNotPursuedRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const request = {
      project_id: String(payload.projectId ?? payload.project_id ?? ''),
      task_id: String(payload.taskId ?? payload.task_id ?? ''),
      reason: String(payload.reason ?? ''),
    };
    const body = requests.encodeProjectStudioTaskNotPursuedRequest(JSON.stringify(request));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  projectStudioTaskTransferPreviewRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const request = {
      source_project_id: String(payload.sourceProjectId ?? payload.source_project_id ?? ''),
      destination_project_id: String(payload.destinationProjectId ?? payload.destination_project_id ?? ''),
      task_id: String(payload.taskId ?? payload.task_id ?? ''),
    };
    const body = requests.encodeProjectStudioTaskTransferPreviewRequest(JSON.stringify(request));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  projectStudioTaskTransferRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const request = {
      source_project_id: String(payload.sourceProjectId ?? payload.source_project_id ?? ''),
      destination_project_id: String(payload.destinationProjectId ?? payload.destination_project_id ?? ''),
      task_id: String(payload.taskId ?? payload.task_id ?? ''),
      confirm_wider_access: !!(payload.confirmWiderAccess ?? payload.confirm_wider_access),
    };
    const body = requests.encodeProjectStudioTaskTransferRequest(JSON.stringify(request));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  projectStudioTaskKeyResolveRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const eventId = payload.originEventId ?? payload.origin_event_id;
    const request = {
      task_key: (payload.taskKey ?? payload.task_key) == null ? null : String(payload.taskKey ?? payload.task_key),
      task_id: (payload.taskId ?? payload.task_id) == null ? null : String(payload.taskId ?? payload.task_id),
      origin_project_id: (payload.originProjectId ?? payload.origin_project_id) == null ? null : String(payload.originProjectId ?? payload.origin_project_id),
      origin_event_id: eventId == null ? null : String(eventId),
    };
    const body = requests.encodeProjectStudioTaskKeyResolveRequest(JSON.stringify(request));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  projectStudioTaskIndexStatusRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeProjectStudioTaskIndexStatusRequest(JSON.stringify({ project_id: String(payload.projectId ?? payload.project_id ?? '') }));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  projectStudioProjectScopePreviewRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const request = {
      project_id: String(payload.projectId ?? payload.project_id ?? ''),
      scope: String(payload.scope ?? 'node'),
      operation: String(payload.operation ?? 'export'),
    };
    const body = requests.encodeProjectStudioProjectScopePreviewRequest(JSON.stringify(request));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  // ---------------------------------------------------------------------------
  // CodeStudioBody - "Code Studio" module: the workspace registry and sessions,
  // then everything a session needs: filesystem, git broker, patch review,
  // timeline, operation journal, approvals and grants, runs, exec and terminal,
  // workspace settings and the semantic index.
  //
  // The registry and session-lifecycle requests below take positional arguments,
  // mirroring their wasm_bindgen signatures. Everything from FileTreeRequest on
  // crosses to WASM as ONE snake_case JSON string parsed by serde into the enum
  // variant (same policy as the Project Studio F2 requests), so a field appended
  // to the protocol needs no new argument on this side. Paths are always
  // relative to the session worktree. Only administrator-approved directory
  // registration carries an absolute host path.
  // ---------------------------------------------------------------------------

  /** MessageBody::CodeStudioBody(WorkspacesListRequest). payload: { includeArchived } - answers with workspaces + the caller's create grant + the node picker. */
  codeStudioWorkspacesListRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeCodeStudioWorkspacesListRequest(
      !!(payload.includeArchived ?? payload.include_archived ?? false),
    );
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /**
   * MessageBody::CodeStudioBody(WorkspaceCreateRequest). payload: { name, nodeId,
   * execMode, containerImage?, repoKind, repoUrl?, repoAuthKind?, secretMaterial?,
   * sshHostFingerprint?, defaultBranch?, autonomyCeiling, egressPolicy, indexEnabled,
   * members:[{userId,role}] }. `secretMaterial` travels ONCE and never comes back;
   * the answer only carries the id and the `provisioning` status.
   */
  codeStudioWorkspaceCreateRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const members = Array.isArray(payload.members) ? payload.members : [];
    const membersJson = JSON.stringify(members.map((m) => ({
      user_id: csText(m.userId ?? m.user_id),
      role: csText(m.role, 'viewer'),
    })));
    const body = requests.encodeCodeStudioWorkspaceCreateRequest(
      csText(payload.name),
      csText(payload.nodeId ?? payload.node_id),
      csText(payload.execMode ?? payload.exec_mode, 'trusted_native'),
      csOptText(payload.containerImage ?? payload.container_image),
      csText(payload.repoKind ?? payload.repo_kind, 'empty'),
      csOptText(payload.repoUrl ?? payload.repo_url),
      csOptText(payload.repoAuthKind ?? payload.repo_auth_kind),
      csOptText(payload.secretMaterial ?? payload.secret_material),
      csOptText(payload.sshHostFingerprint ?? payload.ssh_host_fingerprint),
      csOptText(payload.defaultBranch ?? payload.default_branch),
      csText(payload.autonomyCeiling ?? payload.autonomy_ceiling, 'normal'),
      csText(payload.egressPolicy ?? payload.egress_policy, 'org_approved'),
      !!(payload.indexEnabled ?? payload.index_enabled ?? false),
      membersJson,
    );
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::CodeStudioBody(WorkspaceGetRequest). payload: { workspaceId } - detail + members + provisioning steps. */
  codeStudioWorkspaceGetRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeCodeStudioWorkspaceGetRequest(csText(payload.workspaceId ?? payload.workspace_id));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::CodeStudioBody(WorkspaceRetryRequest). payload: { workspaceId } - resumes provisioning; `done` steps are skipped. */
  codeStudioWorkspaceRetryRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeCodeStudioWorkspaceRetryRequest(csText(payload.workspaceId ?? payload.workspace_id));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::CodeStudioBody(WorkspaceArchiveRequest). payload: { workspaceId, archived }. */
  codeStudioWorkspaceArchiveRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeCodeStudioWorkspaceArchiveRequest(
      csText(payload.workspaceId ?? payload.workspace_id),
      !!(payload.archived ?? false),
    );
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::CodeStudioBody(WorkspaceMemberSetRequest). payload: { workspaceId, userId, role } - adds or re-roles a member. */
  codeStudioWorkspaceMemberSetRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeCodeStudioWorkspaceMemberSetRequest(
      csText(payload.workspaceId ?? payload.workspace_id),
      csText(payload.userId ?? payload.user_id),
      csText(payload.role, 'viewer'),
    );
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::CodeStudioBody(WorkspaceMemberRemoveRequest). payload: { workspaceId, userId }. */
  codeStudioWorkspaceMemberRemoveRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeCodeStudioWorkspaceMemberRemoveRequest(
      csText(payload.workspaceId ?? payload.workspace_id),
      csText(payload.userId ?? payload.user_id),
    );
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::CodeStudioBody(WorkspaceCreatorGrantSetRequest). payload: { userId, granted } - the per-user right to create workspaces. */
  codeStudioWorkspaceCreatorGrantSetRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeCodeStudioWorkspaceCreatorGrantSetRequest(
      csText(payload.userId ?? payload.user_id),
      !!(payload.granted ?? false),
    );
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::CodeStudioBody(SessionsListRequest). payload: { workspaceId } - the CALLER's sessions; the server filters by user with no admin bypass. */
  codeStudioSessionsListRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeCodeStudioSessionsListRequest(csText(payload.workspaceId ?? payload.workspace_id));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::CodeStudioBody(SessionOpenRequest). payload: { workspaceId, title, autonomyMode } - the branch is derived server-side, never sent from the UI, and the account is the AGENT's, so no picker travels. */
  codeStudioSessionOpenRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeCodeStudioSessionOpenRequest(
      csText(payload.workspaceId ?? payload.workspace_id),
      csText(payload.title),
      csText(payload.autonomyMode ?? payload.autonomy_mode, 'normal'),
    );
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::CodeStudioBody(SessionCloseRequest). payload: { workspaceId, sessionId } - drops the worktree, keeps the branch. */
  codeStudioSessionCloseRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeCodeStudioSessionCloseRequest(
      csText(payload.workspaceId ?? payload.workspace_id),
      csText(payload.sessionId ?? payload.session_id),
    );
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::CodeStudioBody(FileTreeRequest). payload: { workspaceId, sessionId, path, depth }. */
  codeStudioFileTreeRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const request = {
      ...csScope(payload),
      path: csText(payload.path),
      depth: Number(payload.depth ?? 1),
    };
    const body = requests.encodeCodeStudioFileTreeRequest(JSON.stringify(request));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::CodeStudioBody(FileReadRequest). payload: { workspaceId, sessionId, path, startLine?, endLine? } - 1-based inclusive range, both omitted = whole file. */
  codeStudioFileReadRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const startLine = payload.startLine ?? payload.start_line;
    const endLine = payload.endLine ?? payload.end_line;
    const request = {
      ...csScope(payload),
      path: csText(payload.path),
      start_line: startLine == null || startLine === '' ? null : Number(startLine),
      end_line: endLine == null || endLine === '' ? null : Number(endLine),
    };
    const body = requests.encodeCodeStudioFileReadRequest(JSON.stringify(request));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::CodeStudioBody(FileWriteRequest). payload: { workspaceId, sessionId, path, content, expectedBlobSha? } - omitted sha means the file must not exist yet. */
  codeStudioFileWriteRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const request = {
      ...csScope(payload),
      path: csText(payload.path),
      content: csText(payload.content),
      expected_blob_sha: csOptText(payload.expectedBlobSha ?? payload.expected_blob_sha),
    };
    const body = requests.encodeCodeStudioFileWriteRequest(JSON.stringify(request));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::CodeStudioBody(FileCreateRequest). payload: { workspaceId, sessionId, path, content }. */
  codeStudioFileCreateRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const request = {
      ...csScope(payload),
      path: csText(payload.path),
      content: csText(payload.content),
    };
    const body = requests.encodeCodeStudioFileCreateRequest(JSON.stringify(request));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::CodeStudioBody(FileDeleteRequest). payload: { workspaceId, sessionId, path, recursive, expectedBlobSha? }. */
  codeStudioFileDeleteRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const request = {
      ...csScope(payload),
      path: csText(payload.path),
      recursive: !!(payload.recursive ?? false),
      expected_blob_sha: csOptText(payload.expectedBlobSha ?? payload.expected_blob_sha),
    };
    const body = requests.encodeCodeStudioFileDeleteRequest(JSON.stringify(request));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::CodeStudioBody(FileRenameRequest). payload: { workspaceId, sessionId, fromPath, toPath, expectedBlobSha? }. */
  codeStudioFileRenameRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const request = {
      ...csScope(payload),
      from_path: csText(payload.fromPath ?? payload.from_path),
      to_path: csText(payload.toPath ?? payload.to_path),
      expected_blob_sha: csOptText(payload.expectedBlobSha ?? payload.expected_blob_sha),
    };
    const body = requests.encodeCodeStudioFileRenameRequest(JSON.stringify(request));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::CodeStudioBody(FileMkdirRequest). payload: { workspaceId, sessionId, path }. */
  codeStudioFileMkdirRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const request = { ...csScope(payload), path: csText(payload.path) };
    const body = requests.encodeCodeStudioFileMkdirRequest(JSON.stringify(request));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::CodeStudioBody(FileGrepRequest). payload: { workspaceId, sessionId, query, glob, regex, maxResults } - regex=false keeps the query literal. */
  codeStudioFileGrepRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const request = {
      ...csScope(payload),
      query: csText(payload.query),
      glob: csText(payload.glob),
      regex: !!(payload.regex ?? false),
      max_results: Number(payload.maxResults ?? payload.max_results ?? 200),
    };
    const body = requests.encodeCodeStudioFileGrepRequest(JSON.stringify(request));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::CodeStudioBody(GitStatusRequest). payload: { workspaceId, sessionId }. */
  codeStudioGitStatusRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeCodeStudioGitStatusRequest(JSON.stringify(csScope(payload)));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::CodeStudioBody(GitLogRequest). payload: { workspaceId, sessionId, path, limit } - empty path = whole branch. */
  codeStudioGitLogRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const request = {
      ...csScope(payload),
      path: csText(payload.path),
      limit: Number(payload.limit ?? 50),
    };
    const body = requests.encodeCodeStudioGitLogRequest(JSON.stringify(request));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::CodeStudioBody(GitBranchesRequest). payload: { workspaceId, sessionId }. */
  codeStudioGitBranchesRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeCodeStudioGitBranchesRequest(JSON.stringify(csScope(payload)));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::CodeStudioBody(GitDiffRequest). payload: { workspaceId, sessionId, path, staged, base } - empty base = the session base commit. */
  codeStudioGitDiffRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const request = {
      ...csScope(payload),
      path: csText(payload.path),
      staged: !!(payload.staged ?? false),
      base: csText(payload.base),
    };
    const body = requests.encodeCodeStudioGitDiffRequest(JSON.stringify(request));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::CodeStudioBody(GitCommitRequest). payload: { workspaceId, sessionId, message, patchSetId? } - no patch set opens the review gate instead of committing. */
  codeStudioGitCommitRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const request = {
      ...csScope(payload),
      message: csText(payload.message),
      patch_set_id: csOptText(payload.patchSetId ?? payload.patch_set_id),
    };
    const body = requests.encodeCodeStudioGitCommitRequest(JSON.stringify(request));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::CodeStudioBody(GitPushRequest). payload: { workspaceId, sessionId, remote, setUpstream } - mandatory-interactive, the answer may be an approval question. */
  codeStudioGitPushRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const request = {
      ...csScope(payload),
      remote: csText(payload.remote, 'origin'),
      set_upstream: !!(payload.setUpstream ?? payload.set_upstream ?? false),
    };
    const body = requests.encodeCodeStudioGitPushRequest(JSON.stringify(request));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::CodeStudioBody(GitSyncRequest). payload: { workspaceId, sessionId, mode } - 'fetch' | 'pull'. */
  codeStudioGitSyncRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const request = { ...csScope(payload), mode: csText(payload.mode, 'fetch') };
    const body = requests.encodeCodeStudioGitSyncRequest(JSON.stringify(request));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::CodeStudioBody(GitMergeRequest). payload: { workspaceId, sessionId, sourceBranch, targetBranch } - a conflict comes back as a result, not an error. */
  codeStudioGitMergeRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const request = {
      ...csScope(payload),
      source_branch: csText(payload.sourceBranch ?? payload.source_branch),
      target_branch: csText(payload.targetBranch ?? payload.target_branch),
    };
    const body = requests.encodeCodeStudioGitMergeRequest(JSON.stringify(request));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::CodeStudioBody(GitMergeFinalizeRequest). payload: { workspaceId, sessionId, opId, patchSetId }. */
  codeStudioGitMergeFinalizeRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const request = {
      ...csScope(payload),
      op_id: csText(payload.opId ?? payload.op_id),
      patch_set_id: csText(payload.patchSetId ?? payload.patch_set_id),
    };
    const body = requests.encodeCodeStudioGitMergeFinalizeRequest(JSON.stringify(request));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::CodeStudioBody(GitMergeAbandonRequest). payload: { workspaceId, sessionId, opId } - drops a held integration worktree and its private ref. */
  codeStudioGitMergeAbandonRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const request = { ...csScope(payload), op_id: csText(payload.opId ?? payload.op_id) };
    const body = requests.encodeCodeStudioGitMergeAbandonRequest(JSON.stringify(request));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::CodeStudioBody(WorktreesListRequest). payload: { workspaceId, sessionId }. */
  codeStudioWorktreesListRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeCodeStudioWorktreesListRequest(JSON.stringify(csScope(payload)));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::CodeStudioBody(PatchSetsListRequest). payload: { workspaceId, sessionId, status } - empty status = every status. */
  codeStudioPatchSetsListRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const request = { ...csScope(payload), status: csText(payload.status) };
    const body = requests.encodeCodeStudioPatchSetsListRequest(JSON.stringify(request));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::CodeStudioBody(PatchSetGetRequest). payload: { workspaceId, sessionId, patchSetId } - files with their hunks. */
  codeStudioPatchSetGetRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const request = {
      ...csScope(payload),
      patch_set_id: csText(payload.patchSetId ?? payload.patch_set_id),
    };
    const body = requests.encodeCodeStudioPatchSetGetRequest(JSON.stringify(request));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::CodeStudioBody(PatchDecideRequest). payload: { workspaceId, sessionId, patchSetId, files:[{ patchFileId, decision, note, hunks:[{ patchHunkId, decision }] }] } - decision: accept|reject|request_revision. */
  codeStudioPatchDecideRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const files = (Array.isArray(payload.files) ? payload.files : []).map((f) => ({
      patch_file_id: csText(f.patchFileId ?? f.patch_file_id),
      decision: csText(f.decision),
      note: csOptText(f.note),
      hunks: (Array.isArray(f.hunks) ? f.hunks : []).map((h) => ({
        patch_hunk_id: csText(h.patchHunkId ?? h.patch_hunk_id),
        decision: csText(h.decision),
      })),
    }));
    const request = {
      ...csScope(payload),
      patch_set_id: csText(payload.patchSetId ?? payload.patch_set_id),
      files,
    };
    const body = requests.encodeCodeStudioPatchDecideRequest(JSON.stringify(request));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::CodeStudioBody(PatchSetAbandonRequest). payload: { workspaceId, sessionId, patchSetId }. */
  codeStudioPatchSetAbandonRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const request = {
      ...csScope(payload),
      patch_set_id: csText(payload.patchSetId ?? payload.patch_set_id),
    };
    const body = requests.encodeCodeStudioPatchSetAbandonRequest(JSON.stringify(request));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::CodeStudioBody(SessionTimelineRequest). payload: { workspaceId, sessionId, afterSeq, limit } - afterSeq is the resume cursor. */
  codeStudioSessionTimelineRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const request = {
      ...csScope(payload),
      after_seq: Number(payload.afterSeq ?? payload.after_seq ?? 0),
      limit: Number(payload.limit ?? 100),
    };
    const body = requests.encodeCodeStudioSessionTimelineRequest(JSON.stringify(request));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::CodeStudioBody(SessionOperationsRequest). payload: { workspaceId, sessionId, status, limit } - status='unknown' lists what needs a human. */
  codeStudioSessionOperationsRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const request = {
      ...csScope(payload),
      status: csText(payload.status),
      limit: Number(payload.limit ?? 100),
    };
    const body = requests.encodeCodeStudioSessionOperationsRequest(JSON.stringify(request));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::CodeStudioBody(OperationResolveRequest). payload: { workspaceId, sessionId, opId, resolution, note } - resolution: completed|failed. */
  codeStudioOperationResolveRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const request = {
      ...csScope(payload),
      op_id: csText(payload.opId ?? payload.op_id),
      resolution: csText(payload.resolution),
      note: csText(payload.note),
    };
    const body = requests.encodeCodeStudioOperationResolveRequest(JSON.stringify(request));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::CodeStudioBody(ApprovalsListRequest). payload: { workspaceId, sessionId, status }. */
  codeStudioApprovalsListRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const request = { ...csScope(payload), status: csText(payload.status) };
    const body = requests.encodeCodeStudioApprovalsListRequest(JSON.stringify(request));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::CodeStudioBody(ApprovalDecideRequest). payload: { workspaceId, sessionId, approvalId, decision } - allow_once|allow_for_run|allow_for_session|always|deny. */
  codeStudioApprovalDecideRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const request = {
      ...csScope(payload),
      approval_id: csText(payload.approvalId ?? payload.approval_id),
      decision: csText(payload.decision),
    };
    const body = requests.encodeCodeStudioApprovalDecideRequest(JSON.stringify(request));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::CodeStudioBody(SessionGrantsListRequest). payload: { workspaceId, sessionId }. */
  codeStudioSessionGrantsListRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeCodeStudioSessionGrantsListRequest(JSON.stringify(csScope(payload)));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::CodeStudioBody(SessionGrantRevokeRequest). payload: { workspaceId, sessionId, capability, pattern }. */
  codeStudioSessionGrantRevokeRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const request = {
      ...csScope(payload),
      capability: csText(payload.capability),
      pattern: csText(payload.pattern),
    };
    const body = requests.encodeCodeStudioSessionGrantRevokeRequest(JSON.stringify(request));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::CodeStudioBody(WorkspaceAllowlistListRequest). payload: { workspaceId } - the workspace-wide 'always' scope. */
  codeStudioWorkspaceAllowlistListRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const request = { workspace_id: csText(payload.workspaceId ?? payload.workspace_id) };
    const body = requests.encodeCodeStudioWorkspaceAllowlistListRequest(JSON.stringify(request));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::CodeStudioBody(WorkspaceAllowlistSetRequest). payload: { workspaceId, capability, pattern }. */
  codeStudioWorkspaceAllowlistSetRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const request = {
      workspace_id: csText(payload.workspaceId ?? payload.workspace_id),
      capability: csText(payload.capability),
      pattern: csText(payload.pattern),
    };
    const body = requests.encodeCodeStudioWorkspaceAllowlistSetRequest(JSON.stringify(request));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::CodeStudioBody(WorkspaceAllowlistRemoveRequest). payload: { workspaceId, capability, pattern }. */
  codeStudioWorkspaceAllowlistRemoveRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const request = {
      workspace_id: csText(payload.workspaceId ?? payload.workspace_id),
      capability: csText(payload.capability),
      pattern: csText(payload.pattern),
    };
    const body = requests.encodeCodeStudioWorkspaceAllowlistRemoveRequest(JSON.stringify(request));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::CodeStudioBody(SessionRunsRequest). payload: { workspaceId, sessionId } - the revision chain with the trigger of every turn. */
  codeStudioSessionRunsRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeCodeStudioSessionRunsRequest(JSON.stringify(csScope(payload)));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::CodeStudioBody(SessionTasksRequest). payload: { workspaceId, sessionId } - the session's plan, the rows the build loop's gate checks. */
  codeStudioSessionTasksRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeCodeStudioSessionTasksRequest(JSON.stringify(csScope(payload)));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::CodeStudioBody(SessionMessageSendRequest). payload: { workspaceId, sessionId, message } - a user turn to the session's root agent. */
  codeStudioSessionMessageSendRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const request = { ...csScope(payload), message: csText(payload.message) };
    const body = requests.encodeCodeStudioSessionMessageSendRequest(JSON.stringify(request));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::CodeStudioBody(SessionCancelRequest). payload: { workspaceId, sessionId, runId? } - no runId cancels the whole session. */
  codeStudioSessionCancelRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const request = { ...csScope(payload), run_id: csOptText(payload.runId ?? payload.run_id) };
    const body = requests.encodeCodeStudioSessionCancelRequest(JSON.stringify(request));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::CodeStudioBody(SessionAutonomySetRequest). payload: { workspaceId, sessionId, autonomyMode } - raising is clamped to the workspace ceiling server-side. */
  codeStudioSessionAutonomySetRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const request = {
      ...csScope(payload),
      autonomy_mode: csText(payload.autonomyMode ?? payload.autonomy_mode),
    };
    const body = requests.encodeCodeStudioSessionAutonomySetRequest(JSON.stringify(request));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::CodeStudioBody(ExecStartRequest). payload: { workspaceId, sessionId, argv:[], cwd, timeoutSecs, mountAccess, networkAccess, ephemeral } - argv is always a vector. */
  codeStudioExecStartRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const argv = (Array.isArray(payload.argv) ? payload.argv : []).map(String);
    const request = {
      ...csScope(payload),
      argv,
      cwd: csText(payload.cwd),
      timeout_secs: Number(payload.timeoutSecs ?? payload.timeout_secs ?? 300),
      mount_access: csText(payload.mountAccess ?? payload.mount_access, 'cow'),
      network_access: csText(payload.networkAccess ?? payload.network_access, 'none'),
      ephemeral: !!(payload.ephemeral ?? false),
    };
    const body = requests.encodeCodeStudioExecStartRequest(JSON.stringify(request));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::CodeStudioBody(ExecCancelRequest). payload: { workspaceId, sessionId, execId }. */
  codeStudioExecCancelRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const request = { ...csScope(payload), exec_id: csText(payload.execId ?? payload.exec_id) };
    const body = requests.encodeCodeStudioExecCancelRequest(JSON.stringify(request));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::CodeStudioBody(ExecOutputRequest). payload: { workspaceId, sessionId, execId, afterSeq, limit } - afterSeq is a line cursor. */
  codeStudioExecOutputRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const request = {
      ...csScope(payload),
      exec_id: csText(payload.execId ?? payload.exec_id),
      after_seq: Number(payload.afterSeq ?? payload.after_seq ?? 0),
      limit: Number(payload.limit ?? 200),
    };
    const body = requests.encodeCodeStudioExecOutputRequest(JSON.stringify(request));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::CodeStudioBody(TerminalOpenRequest). payload: { workspaceId, sessionId, rows, cols } - the VT machine runs on the owner node. */
  codeStudioTerminalOpenRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const request = {
      ...csScope(payload),
      rows: Number(payload.rows ?? 24),
      cols: Number(payload.cols ?? 80),
    };
    const body = requests.encodeCodeStudioTerminalOpenRequest(JSON.stringify(request));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::CodeStudioBody(TerminalInputRequest). payload: { workspaceId, sessionId, terminalId, data }. */
  codeStudioTerminalInputRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const request = {
      ...csScope(payload),
      terminal_id: csText(payload.terminalId ?? payload.terminal_id),
      data: csText(payload.data),
    };
    const body = requests.encodeCodeStudioTerminalInputRequest(JSON.stringify(request));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::CodeStudioBody(TerminalResizeRequest). payload: { workspaceId, sessionId, terminalId, rows, cols }. */
  codeStudioTerminalResizeRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const request = {
      ...csScope(payload),
      terminal_id: csText(payload.terminalId ?? payload.terminal_id),
      rows: Number(payload.rows ?? 24),
      cols: Number(payload.cols ?? 80),
    };
    const body = requests.encodeCodeStudioTerminalResizeRequest(JSON.stringify(request));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::CodeStudioBody(TerminalCloseRequest). payload: { workspaceId, sessionId, terminalId }. */
  codeStudioTerminalCloseRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const request = {
      ...csScope(payload),
      terminal_id: csText(payload.terminalId ?? payload.terminal_id),
    };
    const body = requests.encodeCodeStudioTerminalCloseRequest(JSON.stringify(request));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::CodeStudioBody(TerminalSnapshotRequest). payload: { workspaceId, sessionId, terminalId } - full grid after a reload; the stream carries only changed rows. */
  codeStudioTerminalSnapshotRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const request = {
      ...csScope(payload),
      terminal_id: csText(payload.terminalId ?? payload.terminal_id),
    };
    const body = requests.encodeCodeStudioTerminalSnapshotRequest(JSON.stringify(request));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::CodeStudioBody(WorkspaceSettingsUpdateRequest). payload: { workspaceId, name, autonomyCeiling, egressPolicy, targetBranch?, indexEnabled, quotaDiskBytes?, quotaSessions? } - execMode is immutable and has no field. */
  codeStudioWorkspaceSettingsUpdateRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const quotaDisk = payload.quotaDiskBytes ?? payload.quota_disk_bytes;
    const quotaSessions = payload.quotaSessions ?? payload.quota_sessions;
    const request = {
      workspace_id: csText(payload.workspaceId ?? payload.workspace_id),
      name: csText(payload.name),
      autonomy_ceiling: csText(payload.autonomyCeiling ?? payload.autonomy_ceiling),
      egress_policy: csText(payload.egressPolicy ?? payload.egress_policy),
      target_branch: csOptText(payload.targetBranch ?? payload.target_branch),
      index_enabled: !!(payload.indexEnabled ?? payload.index_enabled ?? false),
      quota_disk_bytes: quotaDisk == null || quotaDisk === '' ? null : Number(quotaDisk),
      quota_sessions: quotaSessions == null || quotaSessions === '' ? null : Number(quotaSessions),
    };
    const body = requests.encodeCodeStudioWorkspaceSettingsUpdateRequest(JSON.stringify(request));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::CodeStudioBody(WorkspaceSecretSetRequest). payload: { workspaceId, repoAuthKind, secretMaterial?, sshHostFingerprint? } - material travels once and never comes back. */
  codeStudioWorkspaceSecretSetRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const request = {
      workspace_id: csText(payload.workspaceId ?? payload.workspace_id),
      repo_auth_kind: csText(payload.repoAuthKind ?? payload.repo_auth_kind, 'none'),
      secret_material: csOptText(payload.secretMaterial ?? payload.secret_material),
      ssh_host_fingerprint: csOptText(payload.sshHostFingerprint ?? payload.ssh_host_fingerprint),
    };
    const body = requests.encodeCodeStudioWorkspaceSecretSetRequest(JSON.stringify(request));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::CodeStudioBody(WorkspaceDeleteRequest). payload: { workspaceId }. */
  codeStudioWorkspaceDeleteRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const request = { workspace_id: csText(payload.workspaceId ?? payload.workspace_id) };
    const body = requests.encodeCodeStudioWorkspaceDeleteRequest(JSON.stringify(request));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::CodeStudioBody(IndexStatusRequest). payload: { workspaceId } - index state per branch. */
  codeStudioIndexStatusRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const request = { workspace_id: csText(payload.workspaceId ?? payload.workspace_id) };
    const body = requests.encodeCodeStudioIndexStatusRequest(JSON.stringify(request));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::CodeStudioBody(IndexRebuildRequest). payload: { workspaceId, branch }. */
  codeStudioIndexRebuildRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const request = {
      workspace_id: csText(payload.workspaceId ?? payload.workspace_id),
      branch: csText(payload.branch),
    };
    const body = requests.encodeCodeStudioIndexRebuildRequest(JSON.stringify(request));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::CodeStudioBody(CodeSearchRequest). payload: { workspaceId, sessionId, query, pathPrefix, limit, mode } - a semantic request may answer with grep and degraded=true. */
  codeStudioCodeSearchRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const request = {
      ...csScope(payload),
      query: csText(payload.query),
      path_prefix: csText(payload.pathPrefix ?? payload.path_prefix),
      limit: Number(payload.limit ?? 20),
      mode: csText(payload.mode, 'semantic'),
    };
    const body = requests.encodeCodeStudioCodeSearchRequest(JSON.stringify(request));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** Subscribe - live session timeline. payload: { workspaceId, sessionId, afterSeq } - chunks = CodeStudioSessionStreamEvent, end = CodeStudioSessionStreamEnd. `afterSeq` is the resume cursor: pass the last `seq` rendered and the stream continues without a gap or a repeat; 0 replays from the first event. */
  codeStudioSessionStreamRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const request = {
      ...csScope(payload),
      after_seq: Number(payload.afterSeq ?? payload.after_seq ?? 0),
    };
    const body = requests.encodeCodeStudioSessionStreamRequest(JSON.stringify(request));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** Subscribe - live terminal grid. payload: { workspaceId, sessionId, terminalId, afterRevision } - chunks = CodeStudioTerminalStreamSnapshot / CodeStudioTerminalStreamDelta, end = CodeStudioTerminalStreamEnd. Pass the revision already rendered to skip the snapshot; anything else earns a full grid first. Cells arrive parsed - the VT machine runs on the owner node. */
  codeStudioTerminalStreamRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const request = {
      ...csScope(payload),
      terminal_id: csText(payload.terminalId ?? payload.terminal_id),
      after_revision: Number(payload.afterRevision ?? payload.after_revision ?? 0),
    };
    const body = requests.encodeCodeStudioTerminalStreamRequest(JSON.stringify(request));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** Subscribe - indexing progress. payload: { workspaceId, afterSeq } - end = CodeStudioIndexStreamEnd. The semantic index is phase 7, so the stream closes with reason 'index_unavailable' rather than reporting progress nothing produces. */
  codeStudioIndexStreamRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const request = {
      workspace_id: csText(payload.workspaceId ?? payload.workspace_id),
      after_seq: Number(payload.afterSeq ?? payload.after_seq ?? 0),
    };
    const body = requests.encodeCodeStudioIndexStreamRequest(JSON.stringify(request));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::CodeStudioBody(PatchBlobGetRequest). payload: { workspaceId, sessionId, blobSha } - one CAS blob, so a partially accepted file is rebuilt whole instead of from hunk windows. */
  codeStudioPatchBlobGetRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const request = {
      ...csScope(payload),
      blob_sha: csText(payload.blobSha ?? payload.blob_sha),
    };
    const body = requests.encodeCodeStudioPatchBlobGetRequest(JSON.stringify(request));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::CodeStudioBody(TerminalsListRequest). payload: { workspaceId, sessionId } - shells already open in the session, so a reload rebuilds the dock instead of opening a second shell. */
  codeStudioTerminalsListRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const request = csScope(payload);
    const body = requests.encodeCodeStudioTerminalsListRequest(JSON.stringify(request));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::CodeStudioBody(WorkspaceMemberCandidatesRequest). payload: { workspaceId?, query, limit } - omit `workspaceId` in the creation wizard, which has no workspace whose members could be excluded yet; pass it on the member tab and the answer leaves the current members out. */
  codeStudioWorkspaceMemberCandidatesRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const request = {
      workspace_id: csOptText(payload.workspaceId ?? payload.workspace_id),
      query: csText(payload.query),
      limit: Number(payload.limit ?? 20),
    };
    const body = requests.encodeCodeStudioWorkspaceMemberCandidatesRequest(JSON.stringify(request));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::CodeStudioBody(ProjectLinkListRequest). payload: { workspaceId } - projects this workspace is linked to. */
  codeStudioProjectLinkListRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const request = { workspace_id: csText(payload.workspaceId ?? payload.workspace_id) };
    const body = requests.encodeCodeStudioProjectLinkListRequest(JSON.stringify(request));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::CodeStudioBody(ProjectLinkSetRequest). payload: { workspaceId, projectId, linked } - `linked` picks the direction; the answer is the whole CodeStudioProjectLinkListResponse, so nothing has to be merged client-side. */
  codeStudioProjectLinkSetRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const request = {
      workspace_id: csText(payload.workspaceId ?? payload.workspace_id),
      project_id: csText(payload.projectId ?? payload.project_id),
      linked: !!(payload.linked ?? false),
    };
    const body = requests.encodeCodeStudioProjectLinkSetRequest(JSON.stringify(request));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::CodeStudioBody(RepoTreeRequest). payload: { workspaceId, projectId, commit, pathPrefix, limit } - structure of a PINNED commit of a linked workspace. `commit` is a resolved object id: a branch name would let the listed code drift from the tested one, and no host path exists on this wire. */
  codeStudioRepoTreeRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const request = {
      workspace_id: csText(payload.workspaceId ?? payload.workspace_id),
      project_id: csText(payload.projectId ?? payload.project_id),
      commit: csText(payload.commit),
      path_prefix: csText(payload.pathPrefix ?? payload.path_prefix),
      limit: Number(payload.limit ?? 500),
    };
    const body = requests.encodeCodeStudioRepoTreeRequest(JSON.stringify(request));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /**
   * MessageBody::CodeStudioBody(ProcessSandboxRepairRequest). payload:
   * { sudoPassword }. Runs on the node the request is addressed to
   * (`targetNodeId` option), so a peer is repaired by its own root.
   */
  codeStudioProcessSandboxRepairRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const request = { sudo_password: String(payload.sudoPassword ?? payload.sudo_password ?? '') };
    const body = requests.encodeCodeStudioProcessSandboxRepairRequest(JSON.stringify(request));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  // -------------------------------------------------------------------------
  // Node environment identity + manual config-bundle pull (ROADMAP Z12)
  // -------------------------------------------------------------------------

  /** MessageBody::EnvironmentPromotionBody(GetKindRequest) (unit). */
  environmentGetKindRequest(correlationId, sequence = 1) {
    assertReady();
    const body = requests.encodeEnvironmentGetKindRequest();
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /**
   * MessageBody::EnvironmentPromotionBody(SetKindRequest { newKind, confirmEnvironmentName }).
   * `newKind`: "dev"|"test"|"prod". `confirmEnvironmentName` is REQUIRED
   * (must equal exactly "PROD") when switching to Prod - the server rejects
   * anything else, this is not a client-side convenience gate.
   */
  environmentSetKindRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeEnvironmentSetKindRequest(
      String(payload.newKind ?? payload.new_kind ?? ''),
      payload.confirmEnvironmentName ?? payload.confirm_environment_name ?? null,
    );
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::EnvironmentPromotionBody(SetStrictIsolationRequest { strict }). */
  environmentSetStrictIsolationRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeEnvironmentSetStrictIsolationRequest(!!payload.strict);
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::EnvironmentPromotionBody(ExportBundleRequest) (unit) - file-transport export of the local node's current config bundle. */
  environmentExportBundleRequest(correlationId, sequence = 1) {
    assertReady();
    const body = requests.encodeEnvironmentExportBundleRequest();
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /**
   * MessageBody::EnvironmentPromotionBody(ImportFromFileRequest { archiveBytes }).
   * `archiveBytes` is a Uint8Array read from a `tf-file-input` file picker.
   * Answers with a `PullStartResponse` (`pullId`) - the file path converges
   * with the QUIC pull path immediately after upload, same diff/apply steps.
   */
  environmentImportFromFileRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const bytes = payload.archiveBytes ?? payload.archive_bytes;
    const body = requests.encodeEnvironmentImportFromFileRequest(new Uint8Array(bytes));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::EnvironmentPromotionBody(PullDonorListRequest) (unit) - trusted peers eligible as a pull donor, with their declared environment. */
  environmentPullDonorListRequest(correlationId, sequence = 1) {
    assertReady();
    const body = requests.encodeEnvironmentPullDonorListRequest();
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::EnvironmentPromotionBody(PullStartRequest { donorNodeId }) - fetches the donor's bundle over QUIC, ready for preview/apply. */
  environmentPullStartRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeEnvironmentPullStartRequest(
      String(payload.donorNodeId ?? payload.donor_node_id ?? ''),
    );
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::EnvironmentPromotionBody(PullStatusRequest { pullId }). */
  environmentPullStatusRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeEnvironmentPullStatusRequest(String(payload.pullId ?? payload.pull_id ?? ''));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::EnvironmentPromotionBody(ImportPreviewDiffRequest { pullId}) - diff a fetched pull against local state, before anything is written. */
  environmentImportPreviewDiffRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeEnvironmentImportPreviewDiffRequest(String(payload.pullId ?? payload.pull_id ?? ''));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /**
   * MessageBody::EnvironmentPromotionBody(ImportApplyRequest { pullId, confirmEnvironmentName, selectedResourceKeys }).
   * `confirmEnvironmentName` is REQUIRED (must equal the TARGET environment's
   * name, uppercased) for an upward promotion (in particular onto Prod) -
   * validated server-side (D-Z12.8). `selectedResourceKeys` are
   * `"table:resourceId"` strings, one per checked diff row.
   */
  environmentImportApplyRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeEnvironmentImportApplyRequest(
      String(payload.pullId ?? payload.pull_id ?? ''),
      payload.confirmEnvironmentName ?? payload.confirm_environment_name ?? null,
      (payload.selectedResourceKeys ?? payload.selected_resource_keys ?? []).map(String),
    );
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  // ===========================================================================
  // Shared map - MessageBody::MapBody. Sites (places), scenes (one metric
  // reconstruction each) and device placement. Fields are the wire's
  // snake_case; an absent filter is `null`, never an empty string. Geometry
  // never travels here - it arrives on the `map:` stream.
  // ===========================================================================

  /** Every site of the caller's organization, with scene/device counts. */
  // wire: MapBody::SiteListRequest
  mapSiteListRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeMapSiteListRequest(JSON.stringify({}));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** Creates a site (empty site_id) or edits one in place. */
  // wire: MapBody::SiteUpsertRequest
  mapSiteUpsertRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const site = payload.site ?? payload;
    const body = requests.encodeMapSiteUpsertRequest(JSON.stringify({
      site: {
        site_id: String(site.siteId ?? site.site_id ?? ''),
        name: String(site.name ?? ''),
        description: String(site.description ?? ''),
        address: String(site.address ?? ''),
        lat: numOrNull(site.lat),
        lon: numOrNull(site.lon),
        alt: numOrNull(site.alt),
      },
    }));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  // wire: MapBody::SiteDeleteRequest
  mapSiteDeleteRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeMapSiteDeleteRequest(JSON.stringify({
      site_id: String(payload.siteId ?? payload.site_id ?? ''),
    }));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** Scenes of one site, or of every site when siteId is absent. */
  // wire: MapBody::SceneListRequest
  mapSceneListRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeMapSceneListRequest(JSON.stringify({
      site_id: strOrNull(payload.siteId ?? payload.site_id),
    }));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** Creates a scene (empty scene_id) or edits one in place. */
  // wire: MapBody::SceneUpsertRequest
  mapSceneUpsertRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const scene = payload.scene ?? payload;
    const body = requests.encodeMapSceneUpsertRequest(JSON.stringify({
      scene: {
        scene_id: String(scene.sceneId ?? scene.scene_id ?? ''),
        site_id: String(scene.siteId ?? scene.site_id ?? ''),
        name: String(scene.name ?? ''),
        voxel_res_m: Number(scene.voxelResM ?? scene.voxel_res_m ?? 0.05),
        owner_node_id: String(scene.ownerNodeId ?? scene.owner_node_id ?? ''),
        geo_lat: numOrNull(scene.geoLat ?? scene.geo_lat),
        geo_lon: numOrNull(scene.geoLon ?? scene.geo_lon),
        geo_alt: numOrNull(scene.geoAlt ?? scene.geo_alt),
        geo_heading: numOrNull(scene.geoHeading ?? scene.geo_heading),
        max_voxels: Number(scene.maxVoxels ?? scene.max_voxels ?? 0),
      },
    }));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  // wire: MapBody::SceneDeleteRequest - `force` also drops geometry on disk.
  mapSceneDeleteRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeMapSceneDeleteRequest(JSON.stringify({
      scene_id: String(payload.sceneId ?? payload.scene_id ?? ''),
      force: Boolean(payload.force ?? false),
    }));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  // wire: MapBody::SceneSetOwnerRequest
  mapSceneSetOwnerRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeMapSceneSetOwnerRequest(JSON.stringify({
      scene_id: String(payload.sceneId ?? payload.scene_id ?? ''),
      node_id: String(payload.nodeId ?? payload.node_id ?? ''),
      accept_loss: Boolean(payload.acceptLoss ?? payload.accept_loss ?? false),
    }));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  // wire: MapBody::SceneGeoAnchorSetRequest - a null component clears it.
  mapSceneGeoAnchorSetRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeMapSceneGeoAnchorSetRequest(JSON.stringify({
      scene_id: String(payload.sceneId ?? payload.scene_id ?? ''),
      lat: numOrNull(payload.lat),
      lon: numOrNull(payload.lon),
      alt: numOrNull(payload.alt),
      heading: numOrNull(payload.heading),
    }));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** Devices of one scene, or every device the map knows when sceneId is absent. */
  // wire: MapBody::DeviceListRequest
  mapDeviceListRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeMapDeviceListRequest(JSON.stringify({
      scene_id: strOrNull(payload.sceneId ?? payload.scene_id),
    }));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  // wire: MapBody::DeviceAssignRequest
  mapDeviceAssignRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeMapDeviceAssignRequest(JSON.stringify({
      scene_id: String(payload.sceneId ?? payload.scene_id ?? ''),
      node_id: String(payload.nodeId ?? payload.node_id ?? ''),
      device_id: String(payload.deviceId ?? payload.device_id ?? ''),
    }));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  // wire: MapBody::DeviceUnassignRequest
  mapDeviceUnassignRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeMapDeviceUnassignRequest(JSON.stringify({
      node_id: String(payload.nodeId ?? payload.node_id ?? ''),
      device_id: String(payload.deviceId ?? payload.device_id ?? ''),
    }));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  // ===========================================================================
  // Organizational structure - MessageBody::OrgStructureBody. Effective-dated
  // units, positions, reporting lines and assignments. Fields are the wire's
  // snake_case; a date is `YYYY-MM-DD`; an absent optional is `null`. Every
  // write needs org.admin and a change dated before today needs
  // `confirmBackdated`. A patch changes a field when it is set and clears it
  // when its name is listed in `clear`.
  // ===========================================================================

  /** The whole structure on a day (default today), the unit types and what the caller may do. */
  // wire: OrgStructureBody::StructureRequest
  orgStructureRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeOrgStructureStructureRequest(JSON.stringify({
      at: strOrNull(orgField(payload, 'at')),
    }));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** Positions above (up) or below (down) a user or position on a day; `seatScope` `all` follows secondary seats too. */
  // wire: OrgStructureBody::ReportsChainRequest
  orgReportsChainRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeOrgStructureReportsChainRequest(JSON.stringify({
      target: orgRef(orgField(payload, 'target')),
      direction: String(orgField(payload, 'direction') ?? 'up'),
      seat_scope: String(orgField(payload, 'seatScope') ?? 'primary'),
      at: strOrNull(orgField(payload, 'at')),
    }));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** Direct or transitive subordinates of a user or position on a day. */
  // wire: OrgStructureBody::SubordinatesRequest
  orgSubordinatesRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeOrgStructureSubordinatesRequest(JSON.stringify({
      target: orgRef(orgField(payload, 'target')),
      transitive: Boolean(orgField(payload, 'transitive')),
      seat_scope: String(orgField(payload, 'seatScope') ?? 'primary'),
      at: strOrNull(orgField(payload, 'at')),
    }));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** The manager of a user on a day. */
  // wire: OrgStructureBody::ManagerRequest
  orgManagerRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeOrgStructureManagerRequest(JSON.stringify({
      user_id: String(orgField(payload, 'userId') ?? ''),
      at: strOrNull(orgField(payload, 'at')),
    }));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** The positions a user holds on a day, the primary one apart. */
  // wire: OrgStructureBody::AssignmentRequest
  orgAssignmentRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeOrgStructureAssignmentRequest(JSON.stringify({
      user_id: String(orgField(payload, 'userId') ?? ''),
      at: strOrNull(orgField(payload, 'at')),
    }));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** Broken structure rules found in the stored data. */
  // wire: OrgStructureBody::IntegrityReportRequest
  orgIntegrityReportRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeOrgStructureIntegrityReportRequest(JSON.stringify({
      at: strOrNull(orgField(payload, 'at')),
    }));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  // wire: OrgStructureBody::UnitTypeCreateRequest
  orgUnitTypeCreateRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeOrgStructureUnitTypeCreateRequest(JSON.stringify(ORG_WRITE_FIELDS.unitTypeCreate(payload)));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** A field is changed when set, cleared when named in `clear`. */
  // wire: OrgStructureBody::UnitTypeUpdateRequest
  orgUnitTypeUpdateRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeOrgStructureUnitTypeUpdateRequest(JSON.stringify(ORG_WRITE_FIELDS.unitTypeUpdate(payload)));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  // wire: OrgStructureBody::UnitTypeDeleteRequest
  orgUnitTypeDeleteRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeOrgStructureUnitTypeDeleteRequest(JSON.stringify(ORG_WRITE_FIELDS.unitTypeDelete(payload)));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  // wire: OrgStructureBody::UnitCreateRequest
  orgUnitCreateRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeOrgStructureUnitCreateRequest(JSON.stringify(ORG_WRITE_FIELDS.unitCreate(payload)));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** Applied from `from`; earlier days keep the old values. */
  // wire: OrgStructureBody::UnitUpdateRequest
  orgUnitUpdateRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeOrgStructureUnitUpdateRequest(JSON.stringify(ORG_WRITE_FIELDS.unitUpdate(payload)));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** A null parent makes the unit a root. */
  // wire: OrgStructureBody::UnitMoveRequest
  orgUnitMoveRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeOrgStructureUnitMoveRequest(JSON.stringify(ORG_WRITE_FIELDS.unitMove(payload)));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  // wire: OrgStructureBody::UnitEndRequest
  orgUnitEndRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeOrgStructureUnitEndRequest(JSON.stringify(ORG_WRITE_FIELDS.unitEnd(payload)));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** A null head leaves the unit without one. */
  // wire: OrgStructureBody::HeadSetRequest
  orgHeadSetRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeOrgStructureHeadSetRequest(JSON.stringify(ORG_WRITE_FIELDS.headSet(payload)));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** The whole ordered list; an empty one removes every deputy. */
  // wire: OrgStructureBody::DeputyHeadsSetRequest
  orgDeputyHeadsSetRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeOrgStructureDeputyHeadsSetRequest(JSON.stringify(ORG_WRITE_FIELDS.deputyHeadsSet(payload)));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  // wire: OrgStructureBody::PositionCreateRequest
  orgPositionCreateRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeOrgStructurePositionCreateRequest(JSON.stringify(ORG_WRITE_FIELDS.positionCreate(payload)));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** Applied from `from`; earlier days keep the old values. */
  // wire: OrgStructureBody::PositionUpdateRequest
  orgPositionUpdateRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeOrgStructurePositionUpdateRequest(JSON.stringify(ORG_WRITE_FIELDS.positionUpdate(payload)));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** Re-points the primary reporting line; a null parent leaves no manager. */
  // wire: OrgStructureBody::PositionMoveRequest
  orgPositionMoveRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeOrgStructurePositionMoveRequest(JSON.stringify(ORG_WRITE_FIELDS.positionMove(payload)));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  // wire: OrgStructureBody::PositionEndRequest
  orgPositionEndRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeOrgStructurePositionEndRequest(JSON.stringify(ORG_WRITE_FIELDS.positionEnd(payload)));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  // wire: OrgStructureBody::ReportingLineSetRequest
  orgReportingLineSetRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeOrgStructureReportingLineSetRequest(JSON.stringify(ORG_WRITE_FIELDS.reportingLineSet(payload)));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  // wire: OrgStructureBody::ExternalPersonCreateRequest
  orgExternalPersonCreateRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeOrgStructureExternalPersonCreateRequest(JSON.stringify(ORG_WRITE_FIELDS.externalPersonCreate(payload)));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  // wire: OrgStructureBody::AssignRequest
  orgAssignRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeOrgStructureAssignRequest(JSON.stringify(ORG_WRITE_FIELDS.assign(payload)));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  // wire: OrgStructureBody::AssignmentUpdateRequest
  orgAssignmentUpdateRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeOrgStructureAssignmentUpdateRequest(JSON.stringify(ORG_WRITE_FIELDS.assignmentUpdate(payload)));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  // wire: OrgStructureBody::AssignmentEndRequest
  orgAssignmentEndRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeOrgStructureAssignmentEndRequest(JSON.stringify(ORG_WRITE_FIELDS.assignmentEnd(payload)));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /**
   * The edit mode's draft, saved in ONE call (or only tried with `dryRun`).
   * payload: { ops: [{ kind, tempId?, ...the fields of that write }], dryRun?, confirmBackdated? }
   * where `kind` is the write without "Request" and with a lower-case first
   * letter: unitTypeCreate, unitTypeUpdate, unitTypeDelete, unitCreate,
   * unitUpdate, unitMove, unitEnd, headSet, deputyHeadsSet, positionCreate,
   * positionUpdate, positionMove, positionEnd, reportingLineSet,
   * externalPersonCreate, assign, assignmentUpdate, assignmentEnd - and the
   * fields are the ones of the single request (`orgUnitCreateRequest`...).
   * `tempId` ("tmp:" + anything) names what a creating operation makes; later
   * operations may use it wherever the request takes that id.
   * Throws `too_many_ops` (over ORG_BATCH_MAX_OPS) or `batch_too_large` (over
   * ORG_IMPORT_MAX_FILE_BYTES) BEFORE encoding a frame the socket would close on.
   */
  // wire: OrgStructureBody::BatchRequest
  orgBatchRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const list = Array.isArray(payload.ops) ? payload.ops : [];
    if (list.length > ORG_BATCH_MAX_OPS) {
      const error = new Error(`org batch has ${list.length} operations; the limit is ${ORG_BATCH_MAX_OPS}`);
      error.code = 'too_many_ops';
      throw error;
    }
    const ops = orgWriteOpsToWire(list);
    const body = requests.encodeOrgStructureBatchRequest(JSON.stringify({
      ops,
      dry_run: Boolean(orgField(payload, 'dryRun')),
      confirm_backdated: Boolean(orgField(payload, 'confirmBackdated')),
    }));
    if (body.length > ORG_IMPORT_MAX_FILE_BYTES) {
      const error = new Error(`org batch is ${body.length} bytes; the limit is ${ORG_IMPORT_MAX_FILE_BYTES}`);
      error.code = 'batch_too_large';
      throw error;
    }
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** The active members of the organization, for choosing a deputy (open to every member). */
  // wire: OrgStructureBody::MemberListRequest
  orgMemberListRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeOrgStructureMemberListRequest(JSON.stringify({}));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** The administrator's unsaved draft of the structure editor on this node. */
  // wire: OrgStructureBody::DraftGetRequest
  orgDraftGetRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeOrgStructureDraftGetRequest(JSON.stringify({}));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** Keeps the draft (`payload` is a text of the screen's own); null throws it away. */
  // wire: OrgStructureBody::DraftSaveRequest
  orgDraftSaveRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeOrgStructureDraftSaveRequest(JSON.stringify({ payload: strOrNull(orgField(payload, 'payload')) }));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** The photos of up to 100 people (`subjects`: `{ kind, id }`). */
  // wire: OrgStructureBody::PhotoListRequest
  orgPhotoListRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeOrgStructurePhotoListRequest(JSON.stringify({ subjects: (orgField(payload, 'subjects') ?? []).map(orgRef) }));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** Sets a person's photo (`image`: the bytes of a square JPEG) or, without `image`, removes it. */
  // wire: OrgStructureBody::PhotoSetRequest
  orgPhotoSetRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeOrgStructurePhotoSetRequest(JSON.stringify({ subject: orgRef(orgField(payload, 'subject')) }), payload.image ?? null);
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** A person's absences, deputies and presence as the caller may see them. `userId` defaults to the caller. */
  // wire: OrgStructureBody::CoverRequest
  orgCoverRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeOrgStructureCoverRequest(JSON.stringify({
      user_id: strOrNull(orgField(payload, 'userId')),
      at: strOrNull(orgField(payload, 'at')),
      include_past: Boolean(orgField(payload, 'includePast')),
    }));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** Everybody's absences and deputies in `[from, to)` (up to 100 days) whose dates the caller may see. */
  // wire: OrgStructureBody::CoverRangeRequest
  orgCoverRangeRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeOrgStructureCoverRangeRequest(JSON.stringify({ from: String(orgField(payload, 'from') ?? ''), to: String(orgField(payload, 'to') ?? '') }));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** Who is away and which deputies are in force on a day (default today) - no reasons. */
  // wire: OrgStructureBody::AvailabilityRequest
  orgAvailabilityRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeOrgStructureAvailabilityRequest(JSON.stringify({
      at: strOrNull(orgField(payload, 'at')),
    }));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** The people to ask one after another from a person's manager up; `scope` all | approvals | escalations (default) | project:<id>. */
  // wire: OrgStructureBody::EscalationChainRequest
  orgEscalationChainRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeOrgStructureEscalationChainRequest(JSON.stringify({
      user_id: String(orgField(payload, 'userId') ?? ''),
      scope: strOrNull(orgField(payload, 'scope')),
      at: strOrNull(orgField(payload, 'at')),
    }));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** Whether a person is present on a day. */
  // wire: OrgStructureBody::IsAvailableRequest
  orgIsAvailableRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeOrgStructureIsAvailableRequest(JSON.stringify({
      user_id: String(orgField(payload, 'userId') ?? ''),
      at: strOrNull(orgField(payload, 'at')),
    }));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** Whether a viewer (default the caller) may see `kind` of a person's data: absence_dates | time_utilization | position_history. */
  // wire: OrgStructureBody::CanViewPersonDataRequest
  orgCanViewPersonDataRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeOrgStructureCanViewPersonDataRequest(JSON.stringify({
      viewer_user_id: strOrNull(orgField(payload, 'viewerUserId')),
      subject_user_id: String(orgField(payload, 'subjectUserId') ?? ''),
      kind: String(orgField(payload, 'kind') ?? ''),
      at: strOrNull(orgField(payload, 'at')),
    }));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** What a person sees, area by area, with the rule behind each answer (another person than the caller needs org.admin). */
  // wire: OrgStructureBody::VisibilityRequest
  orgVisibilityRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeOrgStructureVisibilityRequest(JSON.stringify({
      user_id: strOrNull(orgField(payload, 'userId')),
      at: strOrNull(orgField(payload, 'at')),
    }));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** Who sees the personal data of a person (another person than the caller needs org.admin). */
  // wire: OrgStructureBody::WhoSeesRequest
  orgWhoSeesRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeOrgStructureWhoSeesRequest(JSON.stringify({
      subject_user_id: strOrNull(orgField(payload, 'subjectUserId')),
      at: strOrNull(orgField(payload, 'at')),
    }));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** Appoints a deputy (org.admin). `validTo` is exclusive. */
  // wire: OrgStructureBody::DeputySetRequest
  orgDeputySetRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeOrgStructureDeputySetRequest(JSON.stringify({
      user_id: String(orgField(payload, 'userId') ?? ''),
      deputy_user_id: String(orgField(payload, 'deputyUserId') ?? ''),
      scope: String(orgField(payload, 'scope') ?? 'all'),
      valid_from: String(orgField(payload, 'validFrom') ?? ''),
      valid_to: strOrNull(orgField(payload, 'validTo')),
      confirm_backdated: Boolean(orgField(payload, 'confirmBackdated')),
    }));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** Changes a deputy (org.admin); `clear` may list valid_to. */
  // wire: OrgStructureBody::DeputyUpdateRequest
  orgDeputyUpdateRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeOrgStructureDeputyUpdateRequest(JSON.stringify({
      id: String(orgField(payload, 'id') ?? ''),
      scope: strOrNull(orgField(payload, 'scope')),
      valid_from: strOrNull(orgField(payload, 'validFrom')),
      valid_to: strOrNull(orgField(payload, 'validTo')),
      clear: orgClear(payload),
      confirm_backdated: Boolean(orgField(payload, 'confirmBackdated')),
    }));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** Ends a deputy from a day (org.admin). */
  // wire: OrgStructureBody::DeputyEndRequest
  orgDeputyEndRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeOrgStructureDeputyEndRequest(JSON.stringify({
      id: String(orgField(payload, 'id') ?? ''),
      from: String(orgField(payload, 'from') ?? ''),
      confirm_backdated: Boolean(orgField(payload, 'confirmBackdated')),
    }));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** Adds an absence - the caller's own, or anybody's for org.admin. `validTo` is exclusive; `kind` leave | training | other. */
  // wire: OrgStructureBody::AbsenceAddRequest
  orgAbsenceAddRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeOrgStructureAbsenceAddRequest(JSON.stringify({
      user_id: strOrNull(orgField(payload, 'userId')),
      valid_from: String(orgField(payload, 'validFrom') ?? ''),
      valid_to: strOrNull(orgField(payload, 'validTo')),
      kind: String(orgField(payload, 'kind') ?? 'other'),
      reason: strOrNull(orgField(payload, 'reason')),
      confirm_backdated: Boolean(orgField(payload, 'confirmBackdated')),
    }));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** Changes an absence; `clear` may list valid_to. */
  // wire: OrgStructureBody::AbsenceUpdateRequest
  orgAbsenceUpdateRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeOrgStructureAbsenceUpdateRequest(JSON.stringify({
      id: String(orgField(payload, 'id') ?? ''),
      valid_from: strOrNull(orgField(payload, 'validFrom')),
      valid_to: strOrNull(orgField(payload, 'validTo')),
      kind: strOrNull(orgField(payload, 'kind')),
      reason: strOrNull(orgField(payload, 'reason')),
      clear: orgClear(payload),
      confirm_backdated: Boolean(orgField(payload, 'confirmBackdated')),
    }));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** Deletes an absence. */
  // wire: OrgStructureBody::AbsenceDeleteRequest
  orgAbsenceDeleteRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeOrgStructureAbsenceDeleteRequest(JSON.stringify({
      id: String(orgField(payload, 'id') ?? ''),
      confirm_backdated: Boolean(orgField(payload, 'confirmBackdated')),
    }));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** What a person holds for a handover, grouped, with a proposed taker for each. reason: departure | absence | project_removal. */
  // wire: OrgStructureBody::HandoverListRequest
  orgHandoverListRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeOrgStructureHandoverListRequest(JSON.stringify({
      user_id: String(orgField(payload, 'userId') ?? ''),
      reason: String(orgField(payload, 'reason') ?? ''),
      project_id: strOrNull(orgField(payload, 'projectId')),
      date: strOrNull(orgField(payload, 'date')),
      return_date: strOrNull(orgField(payload, 'returnDate')),
    }));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** Moves the chosen items (`items: [{ key, takerUserId, share }]`) and records the handover; the note is required. */
  // wire: OrgStructureBody::HandoverApplyRequest
  orgHandoverApplyRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const items = orgField(payload, 'items');
    const body = requests.encodeOrgStructureHandoverApplyRequest(JSON.stringify({
      user_id: String(orgField(payload, 'userId') ?? ''),
      reason: String(orgField(payload, 'reason') ?? ''),
      project_id: strOrNull(orgField(payload, 'projectId')),
      date: strOrNull(orgField(payload, 'date')),
      return_date: strOrNull(orgField(payload, 'returnDate')),
      note: String(orgField(payload, 'note') ?? ''),
      items: (Array.isArray(items) ? items : []).map((item) => ({
        key: String(orgField(item, 'key') ?? ''),
        taker_user_id: strOrNull(orgField(item, 'takerUserId')),
        share: numOrNull(orgField(item, 'share')),
      })),
    }));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** Tries the failed items of a recorded handover again (all of them when `keys` is empty). */
  // wire: OrgStructureBody::HandoverRetryRequest
  orgHandoverRetryRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const keys = orgField(payload, 'keys');
    const body = requests.encodeOrgStructureHandoverRetryRequest(JSON.stringify({
      handover_id: String(orgField(payload, 'handoverId') ?? ''),
      keys: Array.isArray(keys) ? keys.map(String) : [],
    }));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** Takes a planned departure back before its day (org.admin). */
  // wire: OrgStructureBody::HandoverCancelRequest
  orgHandoverCancelRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeOrgStructureHandoverCancelRequest(JSON.stringify({ handover_id: String(orgField(payload, 'handoverId') ?? '') }));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** The planned departures, and the people whose assignment ended and who still hold work (org.admin). */
  // wire: OrgStructureBody::HandoverPendingRequest
  orgHandoverPendingRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeOrgStructureHandoverPendingRequest(JSON.stringify({}));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** The handovers made for a person (default the caller), newest first. */
  // wire: OrgStructureBody::HandoverRecordsRequest
  orgHandoverRecordsRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeOrgStructureHandoverRecordsRequest(JSON.stringify({
      user_id: strOrNull(orgField(payload, 'userId')),
    }));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  // wire: OrgStructureBody::TimezoneSetRequest
  orgTimezoneSetRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeOrgStructureTimezoneSetRequest(JSON.stringify({
      timezone: String(orgField(payload, 'timezone') ?? ''),
    }));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** Rewrites the derived profiles of the organization ("Przelicz"). */
  // wire: OrgStructureBody::RecomputeRequest
  orgRecomputeRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeOrgStructureRecomputeRequest(JSON.stringify({}));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /**
   * Tries a structure file (CSV or XLSX) without writing anything.
   * payload: { format, bytes: Uint8Array, mode?: 'upsert' | 'replace', asOf?,
   * resolutions?: [{ row, action: 'use_suggested_login' | 'leave_vacant' | 'skip_row', login? }] } -
   * `login` pins the login the administrator saw suggested.
   */
  // wire: OrgStructureBody::ImportDryRunRequest
  orgImportDryRunRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeOrgStructureImportDryRunRequest(orgFileRequestFields(payload), orgFileBytes(payload));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** The structure on a day as a file. payload: { format: 'csv' | 'xlsx', at?, unitId? }. */
  // wire: OrgStructureBody::ExportRequest
  orgExportRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeOrgStructureExportRequest(JSON.stringify({
      format: String(orgField(payload, 'format') ?? 'csv'),
      at: strOrNull(orgField(payload, 'at')),
      unit_id: strOrNull(orgField(payload, 'unitId')),
    }));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  // ===========================================================================
  // Organizational structure - history and planned reorganizations
  // (OrgStructureBody::History*, ::ChangeSet*). A planned reorganization is an
  // administrator's document: its operations are the ones of `orgBatchRequest`
  // (`{ kind, tempId?, ...fields }`), stored and run as a batch on approval.
  // ===========================================================================

  /** The changes of the structure. payload: { from?, to?, unitId?, offset?, limit? } (days `YYYY-MM-DD`). */
  // wire: OrgStructureBody::HistoryListRequest
  orgHistoryListRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeOrgStructureHistoryListRequest(JSON.stringify({
      from: strOrNull(orgField(payload, 'from')),
      to: strOrNull(orgField(payload, 'to')),
      unit_id: strOrNull(orgField(payload, 'unitId')),
      offset: Number(orgField(payload, 'offset') ?? 0),
      limit: Number(orgField(payload, 'limit') ?? 0),
    }));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** What differs between two days. payload: { from, to, unitId? }. */
  // wire: OrgStructureBody::HistoryDiffRequest
  orgHistoryDiffRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeOrgStructureHistoryDiffRequest(JSON.stringify({
      from: String(orgField(payload, 'from') ?? ''),
      to: String(orgField(payload, 'to') ?? ''),
      unit_id: strOrNull(orgField(payload, 'unitId')),
    }));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** The planned reorganizations (org.admin). */
  // wire: OrgStructureBody::ChangeSetListRequest
  orgChangeSetListRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeOrgStructureChangeSetListRequest(JSON.stringify({}));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** One reorganization with its operations. payload: { id }. */
  // wire: OrgStructureBody::ChangeSetGetRequest
  orgChangeSetGetRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeOrgStructureChangeSetGetRequest(JSON.stringify({ id: String(orgField(payload, 'id') ?? '') }));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /**
   * Creates (no `id`) or replaces a draft, and dry-runs its operations.
   * payload: { id?, name, effectiveDate, note?, ops: [{ kind, tempId?, ...fields }] } - every operation dated on or after `effectiveDate`.
   */
  // wire: OrgStructureBody::ChangeSetSaveRequest
  orgChangeSetSaveRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const list = Array.isArray(payload.ops) ? payload.ops : [];
    if (list.length > ORG_BATCH_MAX_OPS) {
      const error = new Error(`org change set has ${list.length} operations; the limit is ${ORG_BATCH_MAX_OPS}`);
      error.code = 'too_many_ops';
      throw error;
    }
    const body = requests.encodeOrgStructureChangeSetSaveRequest(JSON.stringify({
      id: strOrNull(orgField(payload, 'id')),
      name: String(orgField(payload, 'name') ?? ''),
      effective_date: String(orgField(payload, 'effectiveDate') ?? ''),
      ops: orgWriteOpsToWire(list),
      note: strOrNull(orgField(payload, 'note')),
    }));
    if (body.length > ORG_IMPORT_MAX_FILE_BYTES) {
      const error = new Error(`org change set is ${body.length} bytes; the limit is ${ORG_IMPORT_MAX_FILE_BYTES}`);
      error.code = 'batch_too_large';
      throw error;
    }
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** draft -> pending, after a clean dry run. payload: { id }. */
  // wire: OrgStructureBody::ChangeSetSubmitRequest
  orgChangeSetSubmitRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeOrgStructureChangeSetSubmitRequest(JSON.stringify({ id: String(orgField(payload, 'id') ?? '') }));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** pending -> applied by an administrator other than the author. payload: { id }. */
  // wire: OrgStructureBody::ChangeSetApproveRequest
  orgChangeSetApproveRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeOrgStructureChangeSetApproveRequest(JSON.stringify({ id: String(orgField(payload, 'id') ?? '') }));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** draft or pending -> withdrawn; the live structure is untouched. payload: { id }. */
  // wire: OrgStructureBody::ChangeSetWithdrawRequest
  orgChangeSetWithdrawRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeOrgStructureChangeSetWithdrawRequest(JSON.stringify({ id: String(orgField(payload, 'id') ?? '') }));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** pending -> draft with the reason, by an administrator other than the author. payload: { id, reason }. */
  // wire: OrgStructureBody::ChangeSetRejectRequest
  orgChangeSetRejectRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeOrgStructureChangeSetRejectRequest(JSON.stringify({
      id: String(orgField(payload, 'id') ?? ''),
      reason: String(orgField(payload, 'reason') ?? ''),
    }));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** The structure on the day of the reorganization with and without it. payload: { id, unitId? }. */
  // wire: OrgStructureBody::ChangeSetPreviewRequest
  orgChangeSetPreviewRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeOrgStructureChangeSetPreviewRequest(JSON.stringify({
      id: String(orgField(payload, 'id') ?? ''),
      unit_id: strOrNull(orgField(payload, 'unitId')),
    }));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  // ===========================================================================
  // Agent provider accounts - MessageBody::ProviderAccountBody. The fields are
  // the wire's snake_case; an ABSENT filter is `null`, never an empty string -
  // the core treats `Some("")` as a filter that matches nothing. A login id
  // names the node running its terminal, so the login exchange needs no node
  // parameter after the start.
  // ===========================================================================

  /** Robot vendor account → bound robots (serial, LAN key, discovered IP). */
  // wire: RobotCloudBody::DevicesRequest - the password is never echoed back.
  robotCloudDevicesRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeRobotCloudDevicesRequest(JSON.stringify({
      provider: String(payload.provider ?? ''),
      region: String(payload.region ?? 'global'),
      email: String(payload.email ?? ''),
      password: String(payload.password ?? ''),
    }));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** Konta agentów widoczne dla wołającego (A01; nie-admin dostaje własne + nadane). */
  // wire: AccountListRequest
  providerAccountListRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeProviderAccountListRequest(JSON.stringify({
      engine_id: csOptText(payload.engineId ?? payload.engine_id),
      scope: csOptText(payload.scope),
      query: csOptText(payload.query),
    }));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** Jedno konto z grantami, sesjami, nodami i agentami (A03/A04). */
  // wire: AccountGetRequest
  providerAccountGetRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeProviderAccountGetRequest(JSON.stringify({
      account_id: csText(payload.accountId ?? payload.account_id),
    }));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** Tworzy konto globalne (admin) albo własne konto użytkownika. */
  // wire: AccountCreateRequest
  providerAccountCreateRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeProviderAccountCreateRequest(JSON.stringify({
      engine_id: csText(payload.engineId ?? payload.engine_id),
      display_name: csText(payload.displayName ?? payload.display_name),
      scope: csText(payload.scope),
      // Konto użytkownika należy do wołającego; serwer i tak odrzuca obcego
      // właściciela, więc UI nie próbuje go wskazywać.
      owner_user_id: csOptText(payload.ownerUserId ?? payload.owner_user_id),
      credential_kind: csText(payload.credentialKind ?? payload.credential_kind),
    }));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /**
   * Zmiana nazwy, stanu albo limitu równoległych sesji konta; pominięte pole
   * zostaje bez zmian. Limit to jedyne pole, w którym 0 JEST wartością („bez
   * limitu"), więc `csOptNumber` przepuszcza je jako 0, a nie jako null -
   * `null` znaczyłoby dla serwera „nie dotykaj".
   */
  // wire: AccountUpdateRequest
  providerAccountUpdateRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeProviderAccountUpdateRequest(JSON.stringify({
      account_id: csText(payload.accountId ?? payload.account_id),
      display_name: csOptText(payload.displayName ?? payload.display_name),
      status: csOptText(payload.status),
      max_sessions: csOptNumber(payload.maxSessions ?? payload.max_sessions),
    }));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** Usuwa konto wraz z jego grantami i poświadczeniem. */
  // wire: AccountDeleteRequest
  providerAccountDeleteRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeProviderAccountDeleteRequest(JSON.stringify({
      account_id: csText(payload.accountId ?? payload.account_id),
    }));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** Zapisuje klucz API konta typu api_key. */
  // wire: CredentialSetRequest
  providerAccountCredentialSetRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeProviderAccountCredentialSetRequest(JSON.stringify({
      account_id: csText(payload.accountId ?? payload.account_id),
      material: csText(payload.material),
    }));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** Usuwa zapisane poświadczenie konta. */
  // wire: CredentialClearRequest
  providerAccountCredentialClearRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeProviderAccountCredentialClearRequest(JSON.stringify({
      account_id: csText(payload.accountId ?? payload.account_id),
    }));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /**
   * Pełna lista grantów konta - czego nie ma na liście, zostaje odebrane.
   * `display_name` i `member_count` są polami odpowiedzi; w żądaniu liczy się
   * para (subject_type, subject_id), a serwer rozwiązuje nazwy sam.
   */
  // wire: GrantsSetRequest
  providerAccountGrantsSetRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const grants = (payload.grants ?? []).map((grant) => ({
      subject_type: csText(grant.subjectType ?? grant.subject_type),
      subject_id: csText(grant.subjectId ?? grant.subject_id),
      display_name: csText(grant.displayName ?? grant.display_name),
      member_count: csOptNumber(grant.memberCount ?? grant.member_count),
    }));
    const body = requests.encodeProviderAccountGrantsSetRequest(JSON.stringify({
      account_id: csText(payload.accountId ?? payload.account_id),
      grants,
    }));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** Żywe sesje jednego konta (A03). */
  // wire: SessionListRequest
  providerAccountSessionListRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeProviderAccountSessionListRequest(JSON.stringify({
      account_id: csText(payload.accountId ?? payload.account_id),
    }));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** Własne konta wołającego plus konta globalne nadane mu grantem (U01). */
  // wire: MyAccountListRequest
  providerAccountMyListRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeProviderAccountMyListRequest(JSON.stringify({
      engine_id: csOptText(payload.engineId ?? payload.engine_id),
    }));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** Macierz node × aplikacja CLI (N01). */
  // wire: RuntimeListRequest
  providerAccountRuntimeListRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeProviderAccountRuntimeListRequest(JSON.stringify({}));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** Przełącznik „Otrzymuje konta" jednego noda (N01). */
  // wire: RuntimeSetReceivesAccountsRequest
  providerAccountRuntimeSetReceivesAccountsRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeProviderAccountRuntimeSetReceivesAccountsRequest(JSON.stringify({
      node_id: csText(payload.nodeId ?? payload.node_id),
      enabled: Boolean(payload.enabled),
    }));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /**
   * Rozpoczyna logowanie u dostawcy (A02). Bez `nodeId` konto loguje się na
   * swoim nodzie macierzystym, a gdy go nie ma - na tym, który odpowiada.
   */
  // wire: LoginStartRequest
  providerAccountLoginStartRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeProviderAccountLoginStartRequest(JSON.stringify({
      account_id: csText(payload.accountId ?? payload.account_id),
      node_id: csOptText(payload.nodeId ?? payload.node_id),
    }));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** Wpisuje kod weryfikacyjny do terminala logowania (A02 krok 3). */
  // wire: LoginInputRequest
  providerAccountLoginInputRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeProviderAccountLoginInputRequest(JSON.stringify({
      login_id: csText(payload.loginId ?? payload.login_id),
      value: csText(payload.value),
    }));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** Odpytuje stan rozpoczętego logowania. */
  // wire: LoginStatusRequest
  providerAccountLoginStatusRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeProviderAccountLoginStatusRequest(JSON.stringify({
      login_id: csText(payload.loginId ?? payload.login_id),
    }));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** Porzuca logowanie; konto zachowuje dotychczasowe poświadczenie. */
  // wire: LoginCancelRequest
  providerAccountLoginCancelRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeProviderAccountLoginCancelRequest(JSON.stringify({
      login_id: csText(payload.loginId ?? payload.login_id),
    }));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** Kończy jedną żywą sesję konta (A03). */
  // wire: SessionRevokeRequest
  providerAccountSessionRevokeRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeProviderAccountSessionRevokeRequest(JSON.stringify({
      account_id: csText(payload.accountId ?? payload.account_id),
      session_id: csText(payload.sessionId ?? payload.session_id),
    }));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** Instaluje aplikację CLI i bridge na wskazanym nodzie (N01). */
  // wire: RuntimeInstallRequest
  providerAccountRuntimeInstallRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeProviderAccountRuntimeInstallRequest(JSON.stringify({
      node_id: csText(payload.nodeId ?? payload.node_id),
      engine_id: csText(payload.engineId ?? payload.engine_id),
    }));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** Wycofuje aplikację CLI z macierzy noda i zatrzymuje jej bridge'e (N01). */
  // wire: RuntimeUninstallRequest
  providerAccountRuntimeUninstallRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeProviderAccountRuntimeUninstallRequest(JSON.stringify({
      node_id: csText(payload.nodeId ?? payload.node_id),
      engine_id: csText(payload.engineId ?? payload.engine_id),
    }));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  // ===========================================================================
  // Magazyn danych (S3) - MessageBody::S3Body. Every request names its
  // instance (`instanceId`) and goes to the node the page talks to; that node
  // passes a bucket's request on to the node that keeps it. The fields are the
  // wire's own, in camelCase.
  // ===========================================================================

  // ----- Buckets -----
  // wire: S3Body::BucketListRequest
  s3BucketListRequest(correlationId, payload = {}, sequence = 1) {
    return s3Frame(requests.encodeS3BucketListRequest, payload, correlationId, sequence);
  },
  // wire: S3Body::BucketDeleteRequest
  s3BucketDeleteRequest(correlationId, payload = {}, sequence = 1) {
    return s3Frame(requests.encodeS3BucketDeleteRequest, payload, correlationId, sequence);
  },
  // wire: S3Body::BucketQuotaSetRequest
  s3BucketQuotaSetRequest(correlationId, payload = {}, sequence = 1) {
    return s3Frame(requests.encodeS3BucketQuotaSetRequest, payload, correlationId, sequence);
  },
  // wire: S3Body::SpaceTemplateListRequest
  s3SpaceTemplateListRequest(correlationId, payload = {}, sequence = 1) {
    return s3Frame(requests.encodeS3SpaceTemplateListRequest, payload, correlationId, sequence);
  },
  // wire: S3Body::SpaceCreateRequest
  s3SpaceCreateRequest(correlationId, payload = {}, sequence = 1) {
    return s3Frame(requests.encodeS3SpaceCreateRequest, payload, correlationId, sequence);
  },
  // wire: S3Body::BucketPolicySetRequest
  s3BucketPolicySetRequest(correlationId, payload = {}, sequence = 1) {
    return s3Frame(requests.encodeS3BucketPolicySetRequest, payload, correlationId, sequence);
  },
  // wire: S3Body::BucketSecurityGetRequest
  s3BucketSecurityGetRequest(correlationId, payload = {}, sequence = 1) {
    return s3Frame(requests.encodeS3BucketSecurityGetRequest, payload, correlationId, sequence);
  },
  // wire: S3Body::BucketEventsGetRequest
  s3BucketEventsGetRequest(correlationId, payload = {}, sequence = 1) {
    return s3Frame(requests.encodeS3BucketEventsGetRequest, payload, correlationId, sequence);
  },
  // wire: S3Body::AclListRequest
  s3AclListRequest(correlationId, payload = {}, sequence = 1) {
    return s3Frame(requests.encodeS3AclListRequest, payload, correlationId, sequence);
  },

  // ----- Nodes and connection -----
  // wire: S3Body::NodeStatusRequest
  s3NodeStatusRequest(correlationId, payload = {}, sequence = 1) {
    return s3Frame(requests.encodeS3NodeStatusRequest, payload, correlationId, sequence);
  },
  // wire: S3Body::HostListRequest
  s3HostListRequest(correlationId, payload = {}, sequence = 1) {
    return s3Frame(requests.encodeS3HostListRequest, payload, correlationId, sequence);
  },
  // wire: S3Body::NodeCheckRequest
  s3NodeCheckRequest(correlationId, payload = {}, sequence = 1) {
    return s3Frame(requests.encodeS3NodeCheckRequest, payload, correlationId, sequence);
  },
  // wire: S3Body::NodeSettingsSetRequest
  s3NodeSettingsSetRequest(correlationId, payload = {}, sequence = 1) {
    return s3Frame(requests.encodeS3NodeSettingsSetRequest, payload, correlationId, sequence);
  },
  // wire: S3Body::HostSwitchRequest
  s3HostSwitchRequest(correlationId, payload = {}, sequence = 1) {
    return s3Frame(requests.encodeS3HostSwitchRequest, payload, correlationId, sequence);
  },
  // wire: S3Body::InstanceOverviewRequest
  s3InstanceOverviewRequest(correlationId, payload = {}, sequence = 1) {
    return s3Frame(requests.encodeS3InstanceOverviewRequest, payload, correlationId, sequence);
  },
  // wire: S3Body::CertificateGetRequest
  s3CertificateGetRequest(correlationId, payload = {}, sequence = 1) {
    return s3Frame(requests.encodeS3CertificateGetRequest, payload, correlationId, sequence);
  },

  // ----- Keys -----
  // wire: S3Body::KeyListRequest
  s3KeyListRequest(correlationId, payload = {}, sequence = 1) {
    return s3Frame(requests.encodeS3KeyListRequest, payload, correlationId, sequence);
  },
  // wire: S3Body::KeyCreateRequest
  s3KeyCreateRequest(correlationId, payload = {}, sequence = 1) {
    return s3Frame(requests.encodeS3KeyCreateRequest, payload, correlationId, sequence);
  },
  // wire: S3Body::KeyRotateRequest
  s3KeyRotateRequest(correlationId, payload = {}, sequence = 1) {
    return s3Frame(requests.encodeS3KeyRotateRequest, payload, correlationId, sequence);
  },
  // wire: S3Body::KeySetStatusRequest
  s3KeySetStatusRequest(correlationId, payload = {}, sequence = 1) {
    return s3Frame(requests.encodeS3KeySetStatusRequest, payload, correlationId, sequence);
  },
  // wire: S3Body::KeyDeleteRequest
  s3KeyDeleteRequest(correlationId, payload = {}, sequence = 1) {
    return s3Frame(requests.encodeS3KeyDeleteRequest, payload, correlationId, sequence);
  },
  // wire: S3Body::KeyRightsRequest
  s3KeyRightsRequest(correlationId, payload = {}, sequence = 1) {
    return s3Frame(requests.encodeS3KeyRightsRequest, payload, correlationId, sequence);
  },

  // ----- Files -----
  // wire: S3Body::ObjectListRequest
  s3ObjectListRequest(correlationId, payload = {}, sequence = 1) {
    return s3Frame(requests.encodeS3ObjectListRequest, payload, correlationId, sequence);
  },
  // wire: S3Body::ObjectVersionListRequest
  s3ObjectVersionListRequest(correlationId, payload = {}, sequence = 1) {
    return s3Frame(requests.encodeS3ObjectVersionListRequest, payload, correlationId, sequence);
  },
  // wire: S3Body::ObjectHeadRequest
  s3ObjectHeadRequest(correlationId, payload = {}, sequence = 1) {
    return s3Frame(requests.encodeS3ObjectHeadRequest, payload, correlationId, sequence);
  },
  // wire: S3Body::ObjectOpenableRequest
  s3ObjectOpenableRequest(correlationId, payload = {}, sequence = 1) {
    return s3Frame(requests.encodeS3ObjectOpenableRequest, payload, correlationId, sequence);
  },
  // wire: S3Body::ObjectPresignRequest
  s3ObjectPresignRequest(correlationId, payload = {}, sequence = 1) {
    return s3Frame(requests.encodeS3ObjectPresignRequest, payload, correlationId, sequence);
  },
  // wire: S3Body::ObjectDeleteRequest
  s3ObjectDeleteRequest(correlationId, payload = {}, sequence = 1) {
    return s3Frame(requests.encodeS3ObjectDeleteRequest, payload, correlationId, sequence);
  },
  // wire: S3Body::ObjectRestoreRequest
  s3ObjectRestoreRequest(correlationId, payload = {}, sequence = 1) {
    return s3Frame(requests.encodeS3ObjectRestoreRequest, payload, correlationId, sequence);
  },
  // wire: S3Body::ObjectPurgeRequest
  s3ObjectPurgeRequest(correlationId, payload = {}, sequence = 1) {
    return s3Frame(requests.encodeS3ObjectPurgeRequest, payload, correlationId, sequence);
  },
  // wire: S3Body::ObjectPurgeStatusRequest
  s3ObjectPurgeStatusRequest(correlationId, payload = {}, sequence = 1) {
    return s3Frame(requests.encodeS3ObjectPurgeStatusRequest, payload, correlationId, sequence);
  },
  // wire: S3Body::ObjectRetentionSetRequest
  s3ObjectRetentionSetRequest(correlationId, payload = {}, sequence = 1) {
    return s3Frame(requests.encodeS3ObjectRetentionSetRequest, payload, correlationId, sequence);
  },
  // wire: S3Body::ObjectLegalHoldSetRequest
  s3ObjectLegalHoldSetRequest(correlationId, payload = {}, sequence = 1) {
    return s3Frame(requests.encodeS3ObjectLegalHoldSetRequest, payload, correlationId, sequence);
  },
  // wire: S3Body::ObjectTagsSetRequest
  s3ObjectTagsSetRequest(correlationId, payload = {}, sequence = 1) {
    return s3Frame(requests.encodeS3ObjectTagsSetRequest, payload, correlationId, sequence);
  },
  // wire: S3Body::ObjectSearchRequest
  s3ObjectSearchRequest(correlationId, payload = {}, sequence = 1) {
    return s3Frame(requests.encodeS3ObjectSearchRequest, payload, correlationId, sequence);
  },
  // wire: S3Body::ObjectDescribeRequest
  s3ObjectDescribeRequest(correlationId, payload = {}, sequence = 1) {
    return s3Frame(requests.encodeS3ObjectDescribeRequest, payload, correlationId, sequence);
  },
  // wire: S3Body::ObjectDescribedRequest
  s3ObjectDescribedRequest(correlationId, payload = {}, sequence = 1) {
    return s3Frame(requests.encodeS3ObjectDescribedRequest, payload, correlationId, sequence);
  },

  // ----- Rights and the settings of a bucket -----
  // wire: S3Body::BucketRightsRequest
  s3BucketRightsRequest(correlationId, payload = {}, sequence = 1) {
    return s3Frame(requests.encodeS3BucketRightsRequest, payload, correlationId, sequence);
  },
  // wire: S3Body::SharedBucketListRequest
  s3SharedBucketListRequest(correlationId, payload = {}, sequence = 1) {
    return s3Frame(requests.encodeS3SharedBucketListRequest, payload, correlationId, sequence);
  },
  // wire: S3Body::BucketConfigGetRequest
  s3BucketConfigGetRequest(correlationId, payload = {}, sequence = 1) {
    return s3Frame(requests.encodeS3BucketConfigGetRequest, payload, correlationId, sequence);
  },
  // wire: S3Body::BucketVersioningSetRequest
  s3BucketVersioningSetRequest(correlationId, payload = {}, sequence = 1) {
    return s3Frame(requests.encodeS3BucketVersioningSetRequest, payload, correlationId, sequence);
  },
  // wire: S3Body::BucketLockSetRequest
  s3BucketLockSetRequest(correlationId, payload = {}, sequence = 1) {
    return s3Frame(requests.encodeS3BucketLockSetRequest, payload, correlationId, sequence);
  },
  // wire: S3Body::BucketCleanupSetRequest
  s3BucketCleanupSetRequest(correlationId, payload = {}, sequence = 1) {
    return s3Frame(requests.encodeS3BucketCleanupSetRequest, payload, correlationId, sequence);
  },
  // wire: S3Body::BucketCorsSetRequest
  s3BucketCorsSetRequest(correlationId, payload = {}, sequence = 1) {
    return s3Frame(requests.encodeS3BucketCorsSetRequest, payload, correlationId, sequence);
  },
  // wire: S3Body::BucketTagsSetRequest
  s3BucketTagsSetRequest(correlationId, payload = {}, sequence = 1) {
    return s3Frame(requests.encodeS3BucketTagsSetRequest, payload, correlationId, sequence);
  },
  // wire: S3Body::BucketFieldsSetRequest
  s3BucketFieldsSetRequest(correlationId, payload = {}, sequence = 1) {
    return s3Frame(requests.encodeS3BucketFieldsSetRequest, payload, correlationId, sequence);
  },
  // wire: S3Body::BucketTransferSetRequest
  s3BucketTransferSetRequest(correlationId, payload = {}, sequence = 1) {
    return s3Frame(requests.encodeS3BucketTransferSetRequest, payload, correlationId, sequence);
  },
  // wire: S3Body::BucketNamingSetRequest
  s3BucketNamingSetRequest(correlationId, payload = {}, sequence = 1) {
    return s3Frame(requests.encodeS3BucketNamingSetRequest, payload, correlationId, sequence);
  },
  // wire: S3Body::BucketKeepingGetRequest
  s3BucketKeepingGetRequest(correlationId, payload = {}, sequence = 1) {
    return s3Frame(requests.encodeS3BucketKeepingGetRequest, payload, correlationId, sequence);
  },
  // wire: S3Body::BucketKeepingSetRequest
  s3BucketKeepingSetRequest(correlationId, payload = {}, sequence = 1) {
    return s3Frame(requests.encodeS3BucketKeepingSetRequest, payload, correlationId, sequence);
  },
  // wire: S3Body::TransferListRequest
  s3TransferListRequest(correlationId, payload = {}, sequence = 1) {
    return s3Frame(requests.encodeS3TransferListRequest, payload, correlationId, sequence);
  },
  // wire: S3Body::BucketSumsRequest
  s3BucketSumsRequest(correlationId, payload = {}, sequence = 1) {
    return s3Frame(requests.encodeS3BucketSumsRequest, payload, correlationId, sequence);
  },
  // wire: S3Body::OccupancyRequest
  s3OccupancyRequest(correlationId, payload = {}, sequence = 1) {
    return s3Frame(requests.encodeS3OccupancyRequest, payload, correlationId, sequence);
  },
  // wire: S3Body::SpareListRequest
  s3SpareListRequest(correlationId, payload = {}, sequence = 1) {
    return s3Frame(requests.encodeS3SpareListRequest, payload, correlationId, sequence);
  },
  // wire: S3Body::BucketAccessGetRequest
  s3BucketAccessGetRequest(correlationId, payload = {}, sequence = 1) {
    return s3Frame(requests.encodeS3BucketAccessGetRequest, payload, correlationId, sequence);
  },
  // wire: S3Body::BucketAccessSetRequest
  s3BucketAccessSetRequest(correlationId, payload = {}, sequence = 1) {
    return s3Frame(requests.encodeS3BucketAccessSetRequest, payload, correlationId, sequence);
  },
  // wire: S3Body::AccessLogRequest - of every instance of the organization, so it names none
  s3AccessLogRequest(correlationId, payload = {}, sequence = 1) {
    return s3Frame(requests.encodeS3AccessLogRequest, payload, correlationId, sequence);
  },
  // wire: S3Body::SubjectFindRequest
  s3SubjectFindRequest(correlationId, payload = {}, sequence = 1) {
    return s3Frame(requests.encodeS3SubjectFindRequest, payload, correlationId, sequence);
  },

  // ===========================================================================
  // Tabele i zapytania - MessageBody::TablesBody. The app works on one node;
  // a page sends its requests there (`targetNodeId`). The fields are the
  // wire's own, in camelCase.
  // ===========================================================================
  // wire: TablesBody::StatusRequest
  tablesStatusRequest(correlationId, payload = {}, sequence = 1) {
    return s3Frame(requests.encodeTablesStatusRequest, payload, correlationId, sequence);
  },
  // wire: TablesBody::EnableRequest
  tablesEnableRequest(correlationId, payload = {}, sequence = 1) {
    return s3Frame(requests.encodeTablesEnableRequest, payload, correlationId, sequence);
  },
  // wire: TablesBody::DisableRequest
  tablesDisableRequest(correlationId, payload = {}, sequence = 1) {
    return s3Frame(requests.encodeTablesDisableRequest, payload, correlationId, sequence);
  },
  // wire: TablesBody::CopyRequest
  tablesCopyRequest(correlationId, payload = {}, sequence = 1) {
    return s3Frame(requests.encodeTablesCopyRequest, payload, correlationId, sequence);
  },
  // wire: TablesBody::CopyListRequest
  tablesCopyListRequest(correlationId, payload = {}, sequence = 1) {
    return s3Frame(requests.encodeTablesCopyListRequest, payload, correlationId, sequence);
  },
  // wire: TablesBody::RestoreRequest
  tablesRestoreRequest(correlationId, payload = {}, sequence = 1) {
    return s3Frame(requests.encodeTablesRestoreRequest, payload, correlationId, sequence);
  },
  // wire: TablesBody::TakeNewerRequest
  tablesTakeNewerRequest(correlationId, payload = {}, sequence = 1) {
    return s3Frame(requests.encodeTablesTakeNewerRequest, payload, correlationId, sequence);
  },
  // wire: TablesBody::LeaveNewerRequest
  tablesLeaveNewerRequest(correlationId, payload = {}, sequence = 1) {
    return s3Frame(requests.encodeTablesLeaveNewerRequest, payload, correlationId, sequence);
  },
  // wire: TablesBody::CollectionListRequest
  tablesCollectionListRequest(correlationId, payload = {}, sequence = 1) {
    return s3Frame(requests.encodeTablesCollectionListRequest, payload, correlationId, sequence);
  },
  // wire: TablesBody::CollectionAddRequest
  tablesCollectionAddRequest(correlationId, payload = {}, sequence = 1) {
    return s3Frame(requests.encodeTablesCollectionAddRequest, payload, correlationId, sequence);
  },
  // wire: TablesBody::CollectionChangeRequest
  tablesCollectionChangeRequest(correlationId, payload = {}, sequence = 1) {
    return s3Frame(requests.encodeTablesCollectionChangeRequest, payload, correlationId, sequence);
  },
  // wire: TablesBody::CollectionRemoveRequest
  tablesCollectionRemoveRequest(correlationId, payload = {}, sequence = 1) {
    return s3Frame(requests.encodeTablesCollectionRemoveRequest, payload, correlationId, sequence);
  },
  // wire: TablesBody::AccessListRequest
  tablesAccessListRequest(correlationId, payload = {}, sequence = 1) {
    return s3Frame(requests.encodeTablesAccessListRequest, payload, correlationId, sequence);
  },
  // wire: TablesBody::AccessSetRequest
  tablesAccessSetRequest(correlationId, payload = {}, sequence = 1) {
    return s3Frame(requests.encodeTablesAccessSetRequest, payload, correlationId, sequence);
  },
  // wire: TablesBody::TableListRequest
  tablesTableListRequest(correlationId, payload = {}, sequence = 1) {
    return s3Frame(requests.encodeTablesTableListRequest, payload, correlationId, sequence);
  },
  // wire: TablesBody::TableRequest
  tablesTableRequest(correlationId, payload = {}, sequence = 1) {
    return s3Frame(requests.encodeTablesTableRequest, payload, correlationId, sequence);
  },
  // wire: TablesBody::QueryRequest
  tablesQueryRequest(correlationId, payload = {}, sequence = 1) {
    return s3Frame(requests.encodeTablesQueryRequest, payload, correlationId, sequence);
  },
  // wire: TablesBody::QueryPartRequest
  tablesQueryPartRequest(correlationId, payload = {}, sequence = 1) {
    return s3Frame(requests.encodeTablesQueryPartRequest, payload, correlationId, sequence);
  },
  // wire: TablesBody::QueryStopRequest
  tablesQueryStopRequest(correlationId, payload = {}, sequence = 1) {
    return s3Frame(requests.encodeTablesQueryStopRequest, payload, correlationId, sequence);
  },
  // wire: TablesBody::SavedListRequest
  tablesSavedListRequest(correlationId, payload = {}, sequence = 1) {
    return s3Frame(requests.encodeTablesSavedListRequest, payload, correlationId, sequence);
  },
  // wire: TablesBody::SavedPutRequest
  tablesSavedPutRequest(correlationId, payload = {}, sequence = 1) {
    return s3Frame(requests.encodeTablesSavedPutRequest, payload, correlationId, sequence);
  },
  // wire: TablesBody::SavedRemoveRequest
  tablesSavedRemoveRequest(correlationId, payload = {}, sequence = 1) {
    return s3Frame(requests.encodeTablesSavedRemoveRequest, payload, correlationId, sequence);
  },
  // wire: TablesBody::JournalRequest
  tablesJournalRequest(correlationId, payload = {}, sequence = 1) {
    return s3Frame(requests.encodeTablesJournalRequest, payload, correlationId, sequence);
  },
  // wire: TablesBody::LimitsRequest
  tablesLimitsRequest(correlationId, payload = {}, sequence = 1) {
    return s3Frame(requests.encodeTablesLimitsRequest, payload, correlationId, sequence);
  },
  // wire: TablesBody::LimitsSetRequest
  tablesLimitsSetRequest(correlationId, payload = {}, sequence = 1) {
    return s3Frame(requests.encodeTablesLimitsSetRequest, payload, correlationId, sequence);
  },
  // wire: TablesBody::WhoFindRequest
  tablesWhoFindRequest(correlationId, payload = {}, sequence = 1) {
    return s3Frame(requests.encodeTablesWhoFindRequest, payload, correlationId, sequence);
  },

  // ===========================================================================
  // TentaNas - MessageBody::TentaNasBody. Every request except NodesList is
  // forwarded to the node picked in the header (`targetNodeId`), the fields
  // are the wire's snake_case; `sudoPassword` rides the encrypted mesh in the
  // body and the core wipes it after the request.
  // ===========================================================================

  /** Odczytuje dostępne funkcje i wolne dyski Elastic. */
  tentaNasElasticCapabilitiesRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeTentaNasElasticCapabilitiesRequest(JSON.stringify({}));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** Wylicza plan i odmowy bez tworzenia macierzy. */
  tentaNasElasticArrayPlanRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const request = {
      name: csText(payload.name),
      filesystem: csText(payload.filesystem),
      data_disk_ids: payload.dataDiskIds ?? payload.data_disk_ids ?? [],
      parity_disk_ids: payload.parityDiskIds ?? payload.parity_disk_ids ?? [],
      cache_disk_ids: payload.cacheDiskIds ?? payload.cache_disk_ids ?? [],
    };
    const body = requests.encodeTentaNasElasticArrayPlanRequest(JSON.stringify(request));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** Tworzy macierz po jawnym przepisaniu nazwy; odpowiedzią jest job lub approval. */
  tentaNasElasticArrayCreateRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const request = {
      name: csText(payload.name),
      filesystem: csText(payload.filesystem),
      data_disk_ids: payload.dataDiskIds ?? payload.data_disk_ids ?? [],
      parity_disk_ids: payload.parityDiskIds ?? payload.parity_disk_ids ?? [],
      cache_disk_ids: payload.cacheDiskIds ?? payload.cache_disk_ids ?? [],
      confirm_name: csText(payload.confirmName ?? payload.confirm_name),
      sudo_password: csOptText(payload.sudoPassword ?? payload.sudo_password),
    };
    const body = requests.encodeTentaNasElasticArrayCreateRequest(JSON.stringify(request));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** Odczytuje macierze należące do bieżącej instancji. */
  tentaNasElasticArraysListRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeTentaNasElasticArraysListRequest(JSON.stringify({}));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** Odczytuje jedną macierz wraz ze zmierzonym stanem. */
  tentaNasElasticArrayGetRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeTentaNasElasticArrayGetRequest(JSON.stringify({ name: csText(payload.name) }));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** Uruchamia restore istniejącej konfiguracji bez formatowania. */
  tentaNasElasticArrayRestoreRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const request = {
      name: csText(payload.name),
      sudo_password: csOptText(payload.sudoPassword ?? payload.sudo_password),
    };
    const body = requests.encodeTentaNasElasticArrayRestoreRequest(JSON.stringify(request));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /**
   * `acknowledgeParityFault` is the admin's confirm of a Sync over a recorded
   * Scrub or Repair fault: the id of THAT fault (`syncFaultId` of the array),
   * never shown. Absent means not acknowledged, and the node refuses such a
   * Sync over a fault - as it refuses one that names another fault.
   */
  tentaNasElasticArraySyncRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const request = {
      name: csText(payload.name),
      acknowledge_parity_fault: csOptText(payload.acknowledgeParityFault ?? payload.acknowledge_parity_fault),
      sudo_password: csOptText(payload.sudoPassword ?? payload.sudo_password),
    };
    const body = requests.encodeTentaNasElasticArraySyncRequest(JSON.stringify(request));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  tentaNasElasticArrayScrubRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const request = { name: csText(payload.name), sudo_password: csOptText(payload.sudoPassword ?? payload.sudo_password) };
    const body = requests.encodeTentaNasElasticArrayScrubRequest(JSON.stringify(request));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** Jeden ręczny przebieg movera (E2-09). */
  tentaNasElasticArrayMoverRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const request = { name: csText(payload.name), sudo_password: csOptText(payload.sudoPassword ?? payload.sudo_password) };
    const body = requests.encodeTentaNasElasticArrayMoverRequest(JSON.stringify(request));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /**
   * Harmonogram movera RAZEM z jego regułami - okno n15 jest jednym
   * formularzem, więc jest też jednym żądaniem.
   */
  tentaNasElasticMoverScheduleSetRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const request = {
      name: csText(payload.name),
      enabled: Boolean(payload.enabled),
      schedule: csSchedule(payload.schedule),
      // Absent stays ABSENT. A toggle that only flips `enabled` sends no
      // rules, and a `0` here would be stored as "no age limit, never trigger".
      min_age_secs: csOptNumber(payload.minAgeSecs ?? payload.min_age_secs),
      cache_min_free_pct: csOptNumber(payload.cacheMinFreePct ?? payload.cache_min_free_pct),
      coupled_sync: csOptBool(payload.coupledSync ?? payload.coupled_sync),
    };
    const body = requests.encodeTentaNasElasticMoverScheduleSetRequest(JSON.stringify(request));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /**
   * Polityka cache jednego folderu (kolumna „Cache" w n11). Wszystkie trzy
   * pola są wymagane: „yes" to powrót do domyślnej, a nie brak wartości.
   */
  tentaNasElasticFolderCacheSetRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const request = {
      name: csText(payload.name),
      folder: csText(payload.folder),
      cache_policy: csText(payload.cachePolicy ?? payload.cache_policy),
    };
    const body = requests.encodeTentaNasElasticFolderCacheSetRequest(JSON.stringify(request));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /**
   * MessageBody::TentaNasBody(SharingStopRequest) - n18d "Wyłącz i zatrzymaj
   * udostępnianie…" (wave 10): a four-eyes request for the answering node.
   * No fields; answers with ApprovalPendingResponse.
   */
  tentaNasSharingStopRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeTentaNasSharingStopRequest(JSON.stringify({}));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /**
   * MessageBody::TentaNasBody(DiskWipePlanRequest) - read-only, but privileged:
   * the refusals name this node's pools, arrays and journal owners.
   */
  tentaNasDiskWipePlanRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const request = {
      disk_id: csText(payload.diskId ?? payload.disk_id),
      sudo_password: csOptText(payload.sudoPassword ?? payload.sudo_password),
    };
    const body = requests.encodeTentaNasDiskWipePlanRequest(JSON.stringify(request));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /**
   * MessageBody::TentaNasBody(DiskWipeRequest). `releaseJournalArray` is the
   * SECOND acknowledgement and an empty string means "not acknowledged", so it
   * goes through `csText` (which defaults to '') and never `csOptText`: a null
   * there would read as the field being absent rather than withheld.
   */
  tentaNasDiskWipeRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const request = {
      disk_id: csText(payload.diskId ?? payload.disk_id),
      confirm_device: csText(payload.confirmDevice ?? payload.confirm_device),
      release_journal_array: csText(payload.releaseJournalArray ?? payload.release_journal_array),
      sudo_password: csOptText(payload.sudoPassword ?? payload.sudo_password),
    };
    const body = requests.encodeTentaNasDiskWipeRequest(JSON.stringify(request));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::TentaNasBody(ElasticArrayImportScanRequest). */
  tentaNasElasticArrayImportScanRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const request = {
      sudo_password: csOptText(payload.sudoPassword ?? payload.sudo_password),
    };
    const body = requests.encodeTentaNasElasticArrayImportScanRequest(JSON.stringify(request));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::TentaNasBody(ElasticArrayImportRequest). */
  tentaNasElasticArrayImportRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const request = {
      array_id: csText(payload.arrayId ?? payload.array_id),
      confirm_name: csText(payload.confirmName ?? payload.confirm_name),
      sudo_password: csOptText(payload.sudoPassword ?? payload.sudo_password),
    };
    const body = requests.encodeTentaNasElasticArrayImportRequest(JSON.stringify(request));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /**
   * MessageBody::TentaNasBody(ElasticArrayFixRequest). The retyped
   * confirmation is the DISK, not the array: picking the wrong disk is the
   * hazard a repair carries.
   */
  tentaNasElasticArrayFixRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const request = {
      name: csText(payload.name),
      disk: csText(payload.disk),
      confirm_disk: csText(payload.confirmDisk ?? payload.confirm_disk),
      sudo_password: csOptText(payload.sudoPassword ?? payload.sudo_password),
    };
    const body = requests.encodeTentaNasElasticArrayFixRequest(JSON.stringify(request));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::TentaNasBody(ElasticArrayAddDiskRequest). */
  tentaNasElasticArrayAddDiskRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const request = {
      name: csText(payload.name),
      disk_id: csText(payload.diskId ?? payload.disk_id),
      confirm_name: csText(payload.confirmName ?? payload.confirm_name),
      sudo_password: csOptText(payload.sudoPassword ?? payload.sudo_password),
    };
    const body = requests.encodeTentaNasElasticArrayAddDiskRequest(JSON.stringify(request));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /**
   * MessageBody::TentaNasBody(ElasticArrayAddDiskAbortRequest). Undoes the
   * unfinished add of `diskId`; the retype is the array's name, as for the
   * add itself.
   */
  tentaNasElasticArrayAddDiskAbortRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const request = {
      name: csText(payload.name),
      disk_id: csText(payload.diskId ?? payload.disk_id),
      confirm_name: csText(payload.confirmName ?? payload.confirm_name),
      sudo_password: csOptText(payload.sudoPassword ?? payload.sudo_password),
    };
    const body = requests.encodeTentaNasElasticArrayAddDiskAbortRequest(JSON.stringify(request));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /**
   * MessageBody::TentaNasBody(ElasticArrayReplaceDiskRequest).
   *
   * WITHDRAWN: the node refuses this request before it writes anything
   * (`dispatch::tentanas::elastic_replace_disk`), nothing in the UI sends it,
   * and the entry stays only so the variant keeps its encoder. Elastic Array
   * disk replacement is its own task.
   */
  tentaNasElasticArrayReplaceDiskRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const request = {
      name: csText(payload.name),
      disk: csText(payload.disk),
      confirm_disk: csText(payload.confirmDisk ?? payload.confirm_disk),
      replacement_disk_id: csText(payload.replacementDiskId ?? payload.replacement_disk_id),
      accept_stale_parity: Boolean(payload.acceptStaleParity ?? payload.accept_stale_parity ?? false),
      sudo_password: csOptText(payload.sudoPassword ?? payload.sudo_password),
    };
    const body = requests.encodeTentaNasElasticArrayReplaceDiskRequest(JSON.stringify(request));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::TentaNasBody(ElasticArrayDestroyRequest). */
  tentaNasElasticArrayDestroyRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const request = {
      name: csText(payload.name),
      confirm_name: csText(payload.confirmName ?? payload.confirm_name),
      sudo_password: csOptText(payload.sudoPassword ?? payload.sudo_password),
    };
    const body = requests.encodeTentaNasElasticArrayDestroyRequest(JSON.stringify(request));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** Nocny sync parity, niezależny od sprzężonego sync movera. */
  tentaNasElasticSyncScheduleSetRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const request = { name: csText(payload.name), enabled: Boolean(payload.enabled), schedule: csSchedule(payload.schedule) };
    const body = requests.encodeTentaNasElasticSyncScheduleSetRequest(JSON.stringify(request));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  tentaNasElasticScrubScheduleSetRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const request = { name: csText(payload.name), enabled: Boolean(payload.enabled), schedule: csSchedule(payload.schedule) };
    const body = requests.encodeTentaNasElasticScrubScheduleSetRequest(JSON.stringify(request));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::TentaNasBody(NodesListRequest). payload: {} */
  tentaNasNodesListRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeTentaNasNodesListRequest(JSON.stringify({}));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::TentaNasBody(EnvironmentRequest). payload: { refresh? } - true re-probes instead of answering from cache. */
  tentaNasEnvironmentRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const request = { refresh: Boolean(payload.refresh) };
    const body = requests.encodeTentaNasEnvironmentRequest(JSON.stringify(request));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::TentaNasBody(ElevationPlanRequest). payload: {} */
  tentaNasElevationPlanRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeTentaNasElevationPlanRequest(JSON.stringify({}));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::TentaNasBody(ElevationProvisionRequest). payload: { sudoPassword } - answers with JobResponse. */
  tentaNasElevationProvisionRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const request = { sudo_password: csText(payload.sudoPassword ?? payload.sudo_password) };
    const body = requests.encodeTentaNasElevationProvisionRequest(JSON.stringify(request));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::TentaNasBody(ElevationArmRequest). payload: { sudoPassword, ttlSecs? } - 0 = the node's configured TTL. */
  tentaNasElevationArmRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const request = {
      sudo_password: csText(payload.sudoPassword ?? payload.sudo_password),
      ttl_secs: Number(payload.ttlSecs ?? payload.ttl_secs ?? 0),
    };
    const body = requests.encodeTentaNasElevationArmRequest(JSON.stringify(request));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::TentaNasBody(ElevationDisarmRequest). payload: {} */
  tentaNasElevationDisarmRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeTentaNasElevationDisarmRequest(JSON.stringify({}));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::TentaNasBody(ElevationRemoveRequest). payload: { sudoPassword } - answers with JobResponse. */
  tentaNasElevationRemoveRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const request = { sudo_password: csText(payload.sudoPassword ?? payload.sudo_password) };
    const body = requests.encodeTentaNasElevationRemoveRequest(JSON.stringify(request));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::TentaNasBody(PackagesInstallRequest). payload: { featureId, sudoPassword? } - answers with JobResponse. */
  tentaNasPackagesInstallRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const request = {
      feature_id: csText(payload.featureId ?? payload.feature_id),
      sudo_password: csOptText(payload.sudoPassword ?? payload.sudo_password),
    };
    const body = requests.encodeTentaNasPackagesInstallRequest(JSON.stringify(request));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::TentaNasBody(JobsListRequest). payload: { limit? } - 0 = server default. */
  tentaNasJobsListRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const request = { limit: Number(payload.limit ?? 0) };
    const body = requests.encodeTentaNasJobsListRequest(JSON.stringify(request));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::TentaNasBody(JobGetRequest). payload: { jobId } */
  tentaNasJobGetRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const request = { job_id: csText(payload.jobId ?? payload.job_id) };
    const body = requests.encodeTentaNasJobGetRequest(JSON.stringify(request));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::TentaNasBody(JobCancelRequest). payload: { jobId } */
  tentaNasJobCancelRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const request = { job_id: csText(payload.jobId ?? payload.job_id) };
    const body = requests.encodeTentaNasJobCancelRequest(JSON.stringify(request));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::TentaNasBody(DisksListRequest). payload: {} */
  tentaNasDisksListRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeTentaNasDisksListRequest(JSON.stringify({}));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::TentaNasBody(DiskGetRequest). payload: { diskId } */
  tentaNasDiskGetRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const request = { disk_id: csText(payload.diskId ?? payload.disk_id) };
    const body = requests.encodeTentaNasDiskGetRequest(JSON.stringify(request));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::TentaNasBody(DiskSmartTestRequest). payload: { diskId, kind: 'short'|'long', sudoPassword? } - answers with JobResponse. */
  tentaNasDiskSmartTestRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const request = {
      disk_id: csText(payload.diskId ?? payload.disk_id),
      kind: csText(payload.kind, 'short'),
      sudo_password: csOptText(payload.sudoPassword ?? payload.sudo_password),
    };
    const body = requests.encodeTentaNasDiskSmartTestRequest(JSON.stringify(request));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::TentaNasBody(DiskSmartTestBatchRequest). payload: { diskIds: string[], kind: 'short'|'long', sudoPassword? } - one job over every disk; answers with JobResponse. */
  tentaNasDiskSmartTestBatchRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const ids = payload.diskIds ?? payload.disk_ids;
    const request = {
      disk_ids: csTextList(ids),
      kind: csText(payload.kind, 'short'),
      sudo_password: csOptText(payload.sudoPassword ?? payload.sudo_password),
    };
    const body = requests.encodeTentaNasDiskSmartTestBatchRequest(JSON.stringify(request));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::TentaNasBody(DiskLocateRequest). payload: { diskId, enable } */
  tentaNasDiskLocateRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const request = {
      disk_id: csText(payload.diskId ?? payload.disk_id),
      enable: Boolean(payload.enable),
    };
    const body = requests.encodeTentaNasDiskLocateRequest(JSON.stringify(request));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::TentaNasBody(AlertsListRequest). payload: { includeAcked? } */
  tentaNasAlertsListRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const request = { include_acked: Boolean(payload.includeAcked ?? payload.include_acked) };
    const body = requests.encodeTentaNasAlertsListRequest(JSON.stringify(request));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::TentaNasBody(AlertAckRequest). payload: { alertId } */
  tentaNasAlertAckRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const request = { alert_id: csText(payload.alertId ?? payload.alert_id) };
    const body = requests.encodeTentaNasAlertAckRequest(JSON.stringify(request));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::TentaNasBody(PoolsListRequest). payload: {} */
  tentaNasPoolsListRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeTentaNasPoolsListRequest(JSON.stringify({}));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::TentaNasBody(PoolGetRequest). */
  tentaNasPoolGetRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const request = { name: csText(payload.name) };
    const body = requests.encodeTentaNasPoolGetRequest(JSON.stringify(request));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::TentaNasBody(PoolPlanRequest). */
  tentaNasPoolPlanRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const request = { disk_ids: csTextList(payload.diskIds ?? payload.disk_ids) };
    const body = requests.encodeTentaNasPoolPlanRequest(JSON.stringify(request));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::TentaNasBody(PoolCreateRequest). */
  tentaNasPoolCreateRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const request = {
      name: csText(payload.name),
      layout: csText(payload.layout),
      disk_ids: csTextList(payload.diskIds ?? payload.disk_ids),
      compression: csText(payload.compression),
      encryption: Boolean(payload.encryption),
      ashift: Number(payload.ashift ?? 0),
      autotrim: Boolean(payload.autotrim),
      sudo_password: csOptText(payload.sudoPassword ?? payload.sudo_password),
    };
    const body = requests.encodeTentaNasPoolCreateRequest(JSON.stringify(request));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::TentaNasBody(PoolDestroyRequest). */
  tentaNasPoolDestroyRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const request = {
      name: csText(payload.name),
      confirm_name: csText(payload.confirmName ?? payload.confirm_name),
      sudo_password: csOptText(payload.sudoPassword ?? payload.sudo_password),
    };
    const body = requests.encodeTentaNasPoolDestroyRequest(JSON.stringify(request));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::TentaNasBody(PoolScrubRequest). */
  tentaNasPoolScrubRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const request = {
      name: csText(payload.name),
      action: csText(payload.action, 'start'),
      sudo_password: csOptText(payload.sudoPassword ?? payload.sudo_password),
    };
    const body = requests.encodeTentaNasPoolScrubRequest(JSON.stringify(request));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::TentaNasBody(PoolExportRequest). */
  tentaNasPoolExportRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const request = {
      name: csText(payload.name),
      force: Boolean(payload.force),
      sudo_password: csOptText(payload.sudoPassword ?? payload.sudo_password),
    };
    const body = requests.encodeTentaNasPoolExportRequest(JSON.stringify(request));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::TentaNasBody(PoolImportScanRequest). */
  tentaNasPoolImportScanRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const request = { sudo_password: csOptText(payload.sudoPassword ?? payload.sudo_password) };
    const body = requests.encodeTentaNasPoolImportScanRequest(JSON.stringify(request));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::TentaNasBody(PoolImportRequest). */
  tentaNasPoolImportRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const request = {
      guid: csText(payload.guid),
      new_name: csText(payload.newName ?? payload.new_name),
      force: Boolean(payload.force),
      sudo_password: csOptText(payload.sudoPassword ?? payload.sudo_password),
    };
    const body = requests.encodeTentaNasPoolImportRequest(JSON.stringify(request));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::TentaNasBody(PoolAddVdevRequest). */
  tentaNasPoolAddVdevRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const request = {
      name: csText(payload.name),
      role: csText(payload.role, 'data'),
      layout: csText(payload.layout),
      disk_ids: csTextList(payload.diskIds ?? payload.disk_ids),
      sudo_password: csOptText(payload.sudoPassword ?? payload.sudo_password),
    };
    const body = requests.encodeTentaNasPoolAddVdevRequest(JSON.stringify(request));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::TentaNasBody(PoolExpandVdevRequest). */
  tentaNasPoolExpandVdevRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const request = {
      name: csText(payload.name),
      vdev_id: csText(payload.vdevId ?? payload.vdev_id),
      disk_id: csText(payload.diskId ?? payload.disk_id),
      sudo_password: csOptText(payload.sudoPassword ?? payload.sudo_password),
    };
    const body = requests.encodeTentaNasPoolExpandVdevRequest(JSON.stringify(request));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::TentaNasBody(PoolRemoveVdevRequest). */
  tentaNasPoolRemoveVdevRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const request = {
      name: csText(payload.name),
      vdev_id: csText(payload.vdevId ?? payload.vdev_id),
      sudo_password: csOptText(payload.sudoPassword ?? payload.sudo_password),
    };
    const body = requests.encodeTentaNasPoolRemoveVdevRequest(JSON.stringify(request));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::TentaNasBody(PoolReplaceDiskRequest). */
  tentaNasPoolReplaceDiskRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const request = {
      name: csText(payload.name),
      old: csText(payload.old),
      disk_id: csText(payload.diskId ?? payload.disk_id),
      sudo_password: csOptText(payload.sudoPassword ?? payload.sudo_password),
    };
    const body = requests.encodeTentaNasPoolReplaceDiskRequest(JSON.stringify(request));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::TentaNasBody(PoolDeviceStateRequest). */
  tentaNasPoolDeviceStateRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const request = {
      name: csText(payload.name),
      device: csText(payload.device),
      action: csText(payload.action),
      sudo_password: csOptText(payload.sudoPassword ?? payload.sudo_password),
    };
    const body = requests.encodeTentaNasPoolDeviceStateRequest(JSON.stringify(request));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::TentaNasBody(PoolDetachRequest) - `zpool detach` of the disk a hot
   *  spare replaced (`NasVdevDisk.detachable`). payload: { name, device, sudoPassword? } */
  tentaNasPoolDetachRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const request = {
      name: csText(payload.name),
      device: csText(payload.device),
      sudo_password: csOptText(payload.sudoPassword ?? payload.sudo_password),
    };
    const body = requests.encodeTentaNasPoolDetachRequest(JSON.stringify(request));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::TentaNasBody(PoolSetPropertiesRequest). */
  tentaNasPoolSetPropertiesRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const request = {
      name: csText(payload.name),
      changes: csPropertyChanges(payload.changes),
      sudo_password: csOptText(payload.sudoPassword ?? payload.sudo_password),
    };
    const body = requests.encodeTentaNasPoolSetPropertiesRequest(JSON.stringify(request));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::TentaNasBody(ScrubScheduleSetRequest). */
  tentaNasScrubScheduleSetRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const request = {
      name: csText(payload.name),
      enabled: Boolean(payload.enabled),
      schedule: csSchedule(payload.schedule),
    };
    const body = requests.encodeTentaNasScrubScheduleSetRequest(JSON.stringify(request));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::TentaNasBody(DatasetsListRequest). */
  tentaNasDatasetsListRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const request = { pool: csText(payload.pool) };
    const body = requests.encodeTentaNasDatasetsListRequest(JSON.stringify(request));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::TentaNasBody(DatasetGetRequest). */
  tentaNasDatasetGetRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const request = { name: csText(payload.name) };
    const body = requests.encodeTentaNasDatasetGetRequest(JSON.stringify(request));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::TentaNasBody(DatasetCreateRequest). */
  tentaNasDatasetCreateRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const request = {
      name: csText(payload.name),
      kind: csText(payload.kind, 'filesystem'),
      compression: csText(payload.compression),
      block_size: csText(payload.blockSize ?? payload.block_size),
      quota_bytes: Number(payload.quotaBytes ?? payload.quota_bytes ?? 0),
      volsize_bytes: Number(payload.volsizeBytes ?? payload.volsize_bytes ?? 0),
      thin: Boolean(payload.thin),
      atime: csText(payload.atime),
      sync: csText(payload.sync),
      encryption: Boolean(payload.encryption),
      mountpoint: csText(payload.mountpoint),
      sudo_password: csOptText(payload.sudoPassword ?? payload.sudo_password),
    };
    const body = requests.encodeTentaNasDatasetCreateRequest(JSON.stringify(request));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::TentaNasBody(DatasetSetPropertiesRequest). */
  tentaNasDatasetSetPropertiesRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const request = {
      name: csText(payload.name),
      changes: csPropertyChanges(payload.changes),
      sudo_password: csOptText(payload.sudoPassword ?? payload.sudo_password),
    };
    const body = requests.encodeTentaNasDatasetSetPropertiesRequest(JSON.stringify(request));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::TentaNasBody(DatasetDestroyRequest). */
  tentaNasDatasetDestroyRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const request = {
      name: csText(payload.name),
      confirm_name: csText(payload.confirmName ?? payload.confirm_name),
      recursive: Boolean(payload.recursive),
      sudo_password: csOptText(payload.sudoPassword ?? payload.sudo_password),
    };
    const body = requests.encodeTentaNasDatasetDestroyRequest(JSON.stringify(request));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::TentaNasBody(DatasetKeyRequest). */
  tentaNasDatasetKeyRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const request = {
      name: csText(payload.name),
      action: csText(payload.action),
      sudo_password: csOptText(payload.sudoPassword ?? payload.sudo_password),
    };
    const body = requests.encodeTentaNasDatasetKeyRequest(JSON.stringify(request));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::TentaNasBody(DatasetMountRequest). */
  tentaNasDatasetMountRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const request = {
      name: csText(payload.name),
      action: csText(payload.action),
      sudo_password: csOptText(payload.sudoPassword ?? payload.sudo_password),
    };
    const body = requests.encodeTentaNasDatasetMountRequest(JSON.stringify(request));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::TentaNasBody(SnapshotsListRequest). */
  tentaNasSnapshotsListRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const request = {
      pool: csText(payload.pool),
      dataset: csText(payload.dataset),
      recursive: Boolean(payload.recursive),
      origin: csText(payload.origin),
      limit: Number(payload.limit ?? 0),
    };
    const body = requests.encodeTentaNasSnapshotsListRequest(JSON.stringify(request));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::TentaNasBody(SnapshotCreateRequest). */
  tentaNasSnapshotCreateRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const request = {
      dataset: csText(payload.dataset),
      short_name: csText(payload.shortName ?? payload.short_name),
      recursive: Boolean(payload.recursive),
      protect_days: Number(payload.protectDays ?? payload.protect_days ?? 0),
      sudo_password: csOptText(payload.sudoPassword ?? payload.sudo_password),
    };
    const body = requests.encodeTentaNasSnapshotCreateRequest(JSON.stringify(request));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::TentaNasBody(SnapshotDestroyRequest). */
  tentaNasSnapshotDestroyRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const request = {
      names: csTextList(payload.names),
      sudo_password: csOptText(payload.sudoPassword ?? payload.sudo_password),
    };
    const body = requests.encodeTentaNasSnapshotDestroyRequest(JSON.stringify(request));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::TentaNasBody(SnapshotRollbackRequest). */
  tentaNasSnapshotRollbackRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const request = {
      name: csText(payload.name),
      confirm_name: csText(payload.confirmName ?? payload.confirm_name),
      destroy_newer: Boolean(payload.destroyNewer ?? payload.destroy_newer),
      sudo_password: csOptText(payload.sudoPassword ?? payload.sudo_password),
    };
    const body = requests.encodeTentaNasSnapshotRollbackRequest(JSON.stringify(request));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::TentaNasBody(SnapshotCloneRequest). */
  tentaNasSnapshotCloneRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const request = {
      name: csText(payload.name),
      target: csText(payload.target),
      sudo_password: csOptText(payload.sudoPassword ?? payload.sudo_password),
    };
    const body = requests.encodeTentaNasSnapshotCloneRequest(JSON.stringify(request));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::TentaNasBody(SnapshotScheduleSetRequest). */
  tentaNasSnapshotScheduleSetRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const request = {
      schedule_id: csText(payload.scheduleId ?? payload.schedule_id),
      dataset: csText(payload.dataset),
      enabled: Boolean(payload.enabled),
      recursive: Boolean(payload.recursive),
      schedule: csSchedule(payload.schedule),
      keep_frequent: Number(payload.keepFrequent ?? payload.keep_frequent ?? 0),
      keep_hourly: Number(payload.keepHourly ?? payload.keep_hourly ?? 0),
      keep_daily: Number(payload.keepDaily ?? payload.keep_daily ?? 0),
      keep_weekly: Number(payload.keepWeekly ?? payload.keep_weekly ?? 0),
      keep_monthly: Number(payload.keepMonthly ?? payload.keep_monthly ?? 0),
      protect_days: Number(payload.protectDays ?? payload.protect_days ?? 0),
    };
    const body = requests.encodeTentaNasSnapshotScheduleSetRequest(JSON.stringify(request));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::TentaNasBody(SnapshotScheduleDeleteRequest). */
  tentaNasSnapshotScheduleDeleteRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const request = { schedule_id: csText(payload.scheduleId ?? payload.schedule_id) };
    const body = requests.encodeTentaNasSnapshotScheduleDeleteRequest(JSON.stringify(request));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::TentaNasBody(SnapshotSchedulesListRequest). payload: {} */
  tentaNasSnapshotSchedulesListRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeTentaNasSnapshotSchedulesListRequest(JSON.stringify({}));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::TentaNasBody(SchedulesListRequest). payload: {} */
  tentaNasSchedulesListRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeTentaNasSchedulesListRequest(JSON.stringify({}));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::TentaNasBody(SmartScheduleSetRequest). */
  tentaNasSmartScheduleSetRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const request = {
      enabled: Boolean(payload.enabled),
      short: csSchedule(payload.short),
      long: csSchedule(payload.long),
    };
    const body = requests.encodeTentaNasSmartScheduleSetRequest(JSON.stringify(request));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::TentaNasBody(SharesListRequest). payload: {} */
  tentaNasSharesListRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeTentaNasSharesListRequest(JSON.stringify({}));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::TentaNasBody(ShareGetRequest). */
  tentaNasShareGetRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const request = { share_id: csText(payload.shareId ?? payload.share_id) };
    const body = requests.encodeTentaNasShareGetRequest(JSON.stringify(request));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::TentaNasBody(ShareCreateRequest). */
  tentaNasShareCreateRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const request = {
      name: csText(payload.name),
      protocol: csText(payload.protocol),
      source_path: csText(payload.sourcePath ?? payload.source_path),
      smb: csSmbOptions(payload.smb),
      nfs: csNfsOptions(payload.nfs),
      fleet_mount: Boolean(payload.fleetMount ?? payload.fleet_mount),
      enabled: payload.enabled == null ? true : Boolean(payload.enabled),
      sudo_password: csOptText(payload.sudoPassword ?? payload.sudo_password),
    };
    const body = requests.encodeTentaNasShareCreateRequest(JSON.stringify(request));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::TentaNasBody(ShareUpdateRequest). */
  tentaNasShareUpdateRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const request = {
      share_id: csText(payload.shareId ?? payload.share_id),
      smb: csSmbOptions(payload.smb),
      nfs: csNfsOptions(payload.nfs),
      fleet_mount: Boolean(payload.fleetMount ?? payload.fleet_mount),
      enabled: payload.enabled == null ? true : Boolean(payload.enabled),
      sudo_password: csOptText(payload.sudoPassword ?? payload.sudo_password),
    };
    const body = requests.encodeTentaNasShareUpdateRequest(JSON.stringify(request));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::TentaNasBody(ShareDeleteRequest). */
  tentaNasShareDeleteRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const request = {
      share_id: csText(payload.shareId ?? payload.share_id),
      confirm_name: csText(payload.confirmName ?? payload.confirm_name),
      sudo_password: csOptText(payload.sudoPassword ?? payload.sudo_password),
    };
    const body = requests.encodeTentaNasShareDeleteRequest(JSON.stringify(request));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::TentaNasBody(ShareBrowseRequest). */
  tentaNasShareBrowseRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const request = { path: csText(payload.path) };
    const body = requests.encodeTentaNasShareBrowseRequest(JSON.stringify(request));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::TentaNasBody(ShareMountsRefreshRequest). */
  tentaNasShareMountsRefreshRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const request = { share_id: csText(payload.shareId ?? payload.share_id) };
    const body = requests.encodeTentaNasShareMountsRefreshRequest(JSON.stringify(request));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::TentaNasBody(ShareUsersListRequest). payload: {} */
  tentaNasShareUsersListRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeTentaNasShareUsersListRequest(JSON.stringify({}));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::TentaNasBody(ShareUserSetRequest). */
  tentaNasShareUserSetRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const request = {
      name: csText(payload.name),
      password: csOptText(payload.password),
      description: csText(payload.description),
      sudo_password: csOptText(payload.sudoPassword ?? payload.sudo_password),
    };
    const body = requests.encodeTentaNasShareUserSetRequest(JSON.stringify(request));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::TentaNasBody(ShareUserDeleteRequest). */
  tentaNasShareUserDeleteRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const request = {
      name: csText(payload.name),
      sudo_password: csOptText(payload.sudoPassword ?? payload.sudo_password),
    };
    const body = requests.encodeTentaNasShareUserDeleteRequest(JSON.stringify(request));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::TentaNasBody(TargetsListRequest). payload: { summary? } - the block
   *  targets of n12 plus what this node can serve (LIO, nvmet, iSER, NVMe-oF/RDMA,
   *  DH-HMAC-CHAP), its interfaces and the zvols the wizard may export. `summary: true` is
   *  the fleet poll's light answer: targets and service rows, no capabilities. */
  tentaNasTargetsListRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeTentaNasTargetsListRequest(JSON.stringify({ summary: payload.summary === true }));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::TentaNasBody(TargetGetRequest). */
  tentaNasTargetGetRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const request = { target_id: csText(payload.targetId ?? payload.target_id) };
    const body = requests.encodeTentaNasTargetGetRequest(JSON.stringify(request));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::TentaNasBody(TargetCreateRequest) - the n14 wizard. */
  tentaNasTargetCreateRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const request = {
      name: csText(payload.name),
      protocol: csText(payload.protocol, 'iscsi'),
      source: csText(payload.source),
      // > 0 creates the zvol first ("+ Nowy zvol" in n14 step 2).
      create_size_bytes: Number(payload.createSizeBytes ?? payload.create_size_bytes ?? 0),
      thin: Boolean(payload.thin),
      // Empty means every interface, which the node refuses without the
      // confirmation below - 0.0.0.0 is never a default (§5.5a).
      portal_interface: csText(payload.portalInterface ?? payload.portal_interface),
      transports: csTextList(payload.transports),
      auth: csTargetAuth(payload.auth),
      // nvmet keeps its DH-HMAC-CHAP keys on the HOST objects of the
      // allowlist, so an authenticated subsystem carries its host NQNs from
      // the very first request - dropping them here would make every
      // authenticated NVMe-oF target impossible to create.
      initiators: csTextList(payload.initiators),
      // "Opis" per entry (wave 12); a key off the list is refused by the node.
      initiator_descriptions: csTextMap(payload.initiatorDescriptions ?? payload.initiator_descriptions) ?? {},
      confirm_all_interfaces: Boolean(payload.confirmAllInterfaces ?? payload.confirm_all_interfaces),
      enabled: payload.enabled == null ? true : Boolean(payload.enabled),
      sudo_password: csOptText(payload.sudoPassword ?? payload.sudo_password),
    };
    const body = requests.encodeTentaNasTargetCreateRequest(JSON.stringify(request));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::TentaNasBody(TargetUpdateRequest) - portals, auth, the IQN/NQN allowlist
   *  and the ALUA/ANA port groups.
   *
   *  `repick_portal` is the only way a portal's ADDRESS ever changes (owner
   *  decision 2026-09-04): the node keeps the address the admin picked unless
   *  the request asks for it to move, and only the wizard's step 2 asks. It
   *  has to be carried here - a field this codec drops is a field the node
   *  never sees, and the wizard would silently lose the ability to re-pick an
   *  interface, which is the one repair the drift alert tells an admin to
   *  make. */
  tentaNasTargetUpdateRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const request = {
      target_id: csText(payload.targetId ?? payload.target_id),
      portals: csTargetPortals(payload.portals),
      repick_portal: Boolean(payload.repickPortal ?? payload.repick_portal),
      auth: csTargetAuth(payload.auth),
      initiators: csTextList(payload.initiators),
      // "Opis" (wave 12): absent → null, which the node reads as "keep the
      // stored descriptions"; a map replaces them.
      initiator_descriptions: csTextMap(payload.initiatorDescriptions ?? payload.initiator_descriptions),
      port_groups: csTargetPortGroups(payload.portGroups ?? payload.port_groups),
      confirm_all_interfaces: Boolean(payload.confirmAllInterfaces ?? payload.confirm_all_interfaces),
      enabled: payload.enabled == null ? true : Boolean(payload.enabled),
      sudo_password: csOptText(payload.sudoPassword ?? payload.sudo_password),
    };
    const body = requests.encodeTentaNasTargetUpdateRequest(JSON.stringify(request));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::TentaNasBody(TargetSessionResetRequest) - n19 "Rozłącz" (wave 12): reset
   *  the iSCSI session of ONE allowlisted initiator, named by its IQN (no session id
   *  exists on the wire); `revoke` also takes it off the allowlist. JobResponse. */
  tentaNasTargetSessionResetRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const request = {
      target_id: csText(payload.targetId ?? payload.target_id),
      initiator: csText(payload.initiator),
      revoke: Boolean(payload.revoke),
      sudo_password: csOptText(payload.sudoPassword ?? payload.sudo_password),
    };
    const body = requests.encodeTentaNasTargetSessionResetRequest(JSON.stringify(request));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::TentaNasBody(TargetOpenRequest) - "Otwórz dla wszystkich" (wave 14): the one
   *  deliberate road from an allowlisted target to an open one; retype-gated like the
   *  delete (`confirm_name` is the target's name). JobResponse. */
  tentaNasTargetOpenRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const request = {
      target_id: csText(payload.targetId ?? payload.target_id),
      confirm_name: csText(payload.confirmName ?? payload.confirm_name),
      // The window's reading of the target (critic wave 14, NIT-7): a target
      // changed since is refused instead of overridden. Empty skips the check.
      expected_updated_at: csText(payload.expectedUpdatedAt ?? payload.expected_updated_at),
      sudo_password: csOptText(payload.sudoPassword ?? payload.sudo_password),
    };
    const body = requests.encodeTentaNasTargetOpenRequest(JSON.stringify(request));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::TentaNasBody(TargetDeleteRequest) - retype-gated; the zvol and its data stay. */
  tentaNasTargetDeleteRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const request = {
      target_id: csText(payload.targetId ?? payload.target_id),
      confirm_name: csText(payload.confirmName ?? payload.confirm_name),
      sudo_password: csOptText(payload.sudoPassword ?? payload.sudo_password),
    };
    const body = requests.encodeTentaNasTargetDeleteRequest(JSON.stringify(request));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::TentaNasBody(FleetMountsListRequest). payload: {} */
  tentaNasFleetMountsListRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeTentaNasFleetMountsListRequest(JSON.stringify({}));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::TentaNasBody(FleetMountRetryRequest). */
  tentaNasFleetMountRetryRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const request = {
      share_id: csText(payload.shareId ?? payload.share_id),
      sudo_password: csOptText(payload.sudoPassword ?? payload.sudo_password),
    };
    const body = requests.encodeTentaNasFleetMountRetryRequest(JSON.stringify(request));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::TentaNasBody(ConfigExportRequest). payload: {} */
  tentaNasConfigExportRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeTentaNasConfigExportRequest(JSON.stringify({}));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::TentaNasBody(ConfigImportPlanRequest). */
  tentaNasConfigImportPlanRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const request = { json: csText(payload.json) };
    const body = requests.encodeTentaNasConfigImportPlanRequest(JSON.stringify(request));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::TentaNasBody(ConfigImportApplyRequest). */
  tentaNasConfigImportApplyRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const request = {
      json: csText(payload.json),
      sudo_password: csOptText(payload.sudoPassword ?? payload.sudo_password),
    };
    const body = requests.encodeTentaNasConfigImportApplyRequest(JSON.stringify(request));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::TentaNasBody(ArcStatsRequest). payload: {} */
  tentaNasArcStatsRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeTentaNasArcStatsRequest(JSON.stringify({}));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::TentaNasBody(ArcLimitSetRequest). */
  tentaNasArcLimitSetRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const request = {
      max_bytes: Number(payload.maxBytes ?? payload.max_bytes ?? 0),
      sudo_password: csOptText(payload.sudoPassword ?? payload.sudo_password),
    };
    const body = requests.encodeTentaNasArcLimitSetRequest(JSON.stringify(request));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::TentaNasBody(ElevationCatalogRequest). payload: {} */
  tentaNasElevationCatalogRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeTentaNasElevationCatalogRequest(JSON.stringify({}));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::TentaNasBody(SnapshotBrowseRequest). */
  tentaNasSnapshotBrowseRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const request = {
      snapshot: csText(payload.snapshot),
      path: csText(payload.path),
    };
    const body = requests.encodeTentaNasSnapshotBrowseRequest(JSON.stringify(request));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /**
   * MessageBody::TentaNasBody(SnapshotProtectionReleaseRequest).
   * payload: { snapshot, reason?, confirmSnapshot?, sudoPassword? }
   * The NODE decides which path it takes: with a second admin it parks and
   * answers ApprovalPendingResponse; on a single-admin fleet it runs as an
   * ordinary red path and answers JobResponse - which is why the retyped name
   * and the password travel even though most fleets never use them.
   */
  tentaNasSnapshotProtectionReleaseRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const request = {
      snapshot: csText(payload.snapshot),
      reason: csText(payload.reason),
      confirm_snapshot: csText(payload.confirmSnapshot ?? payload.confirm_snapshot),
      sudo_password: csOptText(payload.sudoPassword ?? payload.sudo_password),
    };
    const body = requests.encodeTentaNasSnapshotProtectionReleaseRequest(JSON.stringify(request));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::TentaNasBody(AccessLogRequest). payload: { share?, user?, operation?, result?, since?, limit? } */
  tentaNasAccessLogRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const request = {
      share: csText(payload.share),
      user: csText(payload.user),
      operation: csText(payload.operation),
      result: csText(payload.result),
      since: csText(payload.since),
      limit: Number(payload.limit ?? 0),
    };
    const body = requests.encodeTentaNasAccessLogRequest(JSON.stringify(request));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::TentaNasBody(AlertForwardSetRequest). payload: { enabled, syslogTarget?, webhookUrl?, includeAccess?, nodeWide? } - nodeWide false sets the asking organisation's own target. */
  tentaNasAlertForwardSetRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const request = {
      enabled: Boolean(payload.enabled),
      syslog_target: csText(payload.syslogTarget ?? payload.syslog_target),
      webhook_url: csText(payload.webhookUrl ?? payload.webhook_url),
      include_access: Boolean(payload.includeAccess ?? payload.include_access),
      node_wide: Boolean(payload.nodeWide ?? payload.node_wide),
    };
    const body = requests.encodeTentaNasAlertForwardSetRequest(JSON.stringify(request));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::TentaNasBody(PoolTrimRequest). payload: { name, action, sudoPassword? } - 'start' answers JobResponse, the rest PoolResponse. */
  tentaNasPoolTrimRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const request = {
      name: csText(payload.name),
      action: csText(payload.action, 'start'),
      sudo_password: csOptText(payload.sudoPassword ?? payload.sudo_password),
    };
    const body = requests.encodeTentaNasPoolTrimRequest(JSON.stringify(request));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::TentaNasBody(TrimScheduleSetRequest). payload: { name, enabled, schedule } */
  tentaNasTrimScheduleSetRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const request = {
      name: csText(payload.name),
      enabled: Boolean(payload.enabled),
      schedule: csSchedule(payload.schedule),
    };
    const body = requests.encodeTentaNasTrimScheduleSetRequest(JSON.stringify(request));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::TentaNasBody(ApprovalsListRequest). payload: { includeClosed? } */
  tentaNasApprovalsListRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const request = { include_closed: Boolean(payload.includeClosed ?? payload.include_closed) };
    const body = requests.encodeTentaNasApprovalsListRequest(JSON.stringify(request));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::TentaNasBody(ApprovalDecideRequest). payload: { requestId, approve, note?, sudoPassword? } - the APPROVER's password, never the author's. */
  tentaNasApprovalDecideRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const request = {
      request_id: csText(payload.requestId ?? payload.request_id),
      approve: Boolean(payload.approve),
      note: csText(payload.note),
      sudo_password: csOptText(payload.sudoPassword ?? payload.sudo_password),
    };
    const body = requests.encodeTentaNasApprovalDecideRequest(JSON.stringify(request));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::TentaNasBody(ApprovalSettingsSetRequest). payload: { enabled, ttlHours? } - 0 keeps the current TTL. */
  tentaNasApprovalSettingsSetRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const request = {
      enabled: Boolean(payload.enabled),
      ttl_hours: Number(payload.ttlHours ?? payload.ttl_hours ?? 0),
    };
    const body = requests.encodeTentaNasApprovalSettingsSetRequest(JSON.stringify(request));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  // ===========================================================================
  // TentaQuant - MessageBody::TentaQuantBody. The package is multi-instance:
  // one instance is one laboratory, so every request but LabList carries
  // `instanceId` (the instance addon_id) and the server evaluates THAT
  // laboratory's permission matrix. Fields go on the wire in snake_case.
  // ===========================================================================

  /** MessageBody::TentaQuantBody(LabListRequest). payload: {} - the laboratories the caller may enter. */
  tentaQuantLabListRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeTentaQuantLabListRequest(JSON.stringify({}));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::TentaQuantBody(LabOverviewRequest). payload: { instanceId } - dashboard counters of one laboratory. */
  tentaQuantLabOverviewRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeTentaQuantLabOverviewRequest(JSON.stringify(tqLab(payload)));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::TentaQuantBody(LabPeopleRequest). payload: { instanceId } - the matrix expansion; `quant.instruct` only. */
  tentaQuantLabPeopleRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeTentaQuantLabPeopleRequest(JSON.stringify(tqLab(payload)));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /**
   * MessageBody::TentaQuantBody(PeopleCandidatesRequest).
   * payload: { instanceId, query, limit? } - the organization's accounts matching
   * `query`, each flagged `inLab` for this laboratory. Every member may ask: the
   * share picker belongs to the project owner, not to the supervisor.
   */
  tentaQuantPeopleCandidatesRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const request = {
      ...tqLab(payload),
      query: csText(payload.query),
      // 0 lets the server apply its own ceiling, which is the only place the
      // maximum is decided.
      limit: Number(payload.limit ?? 0),
    };
    const body = requests.encodeTentaQuantPeopleCandidatesRequest(JSON.stringify(request));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::TentaQuantBody(SettingsGetRequest). payload: { instanceId } */
  tentaQuantSettingsGetRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeTentaQuantSettingsGetRequest(JSON.stringify(tqLab(payload)));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::TentaQuantBody(SettingsSetRequest). payload: { instanceId, settings, admin? } - whole documents; the server decides per field who may change what, and `admin` is `quant.admin` only. */
  tentaQuantSettingsSetRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const request = {
      ...tqLab(payload),
      settings: tqSettings(payload.settings),
      admin: tqAdminSettings(payload.admin),
    };
    const body = requests.encodeTentaQuantSettingsSetRequest(JSON.stringify(request));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::TentaQuantBody(ProjectListRequest). payload: { instanceId, includeArchived? } - own ∪ shared ∪ published to the lab. */
  tentaQuantProjectListRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const request = {
      ...tqLab(payload),
      include_archived: Boolean(payload.includeArchived ?? payload.include_archived),
    };
    const body = requests.encodeTentaQuantProjectListRequest(JSON.stringify(request));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::TentaQuantBody(ProjectGetRequest). payload: { instanceId, projectId } - the share list travels only to the owner. */
  tentaQuantProjectGetRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeTentaQuantProjectGetRequest(JSON.stringify(tqProject(payload)));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::TentaQuantBody(ProjectCreateRequest). payload: { instanceId, name, description?, visibility, linkedProjectId? } - `visibility: 'lab'` needs `quant.instruct`. */
  tentaQuantProjectCreateRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const request = {
      ...tqLab(payload),
      name: csText(payload.name),
      description: csText(payload.description),
      visibility: csText(payload.visibility, 'private'),
      linked_project_id: csOptText(payload.linkedProjectId ?? payload.linked_project_id),
    };
    const body = requests.encodeTentaQuantProjectCreateRequest(JSON.stringify(request));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::TentaQuantBody(ProjectUpdateRequest). payload: { instanceId, projectId, name, description?, visibility, linkedProjectId? } */
  tentaQuantProjectUpdateRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const request = {
      ...tqProject(payload),
      name: csText(payload.name),
      description: csText(payload.description),
      visibility: csText(payload.visibility, 'private'),
      linked_project_id: csOptText(payload.linkedProjectId ?? payload.linked_project_id),
    };
    const body = requests.encodeTentaQuantProjectUpdateRequest(JSON.stringify(request));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::TentaQuantBody(ProjectArchiveRequest). payload: { instanceId, projectId, archived } - an archived project is read-only. */
  tentaQuantProjectArchiveRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const request = { ...tqProject(payload), archived: Boolean(payload.archived) };
    const body = requests.encodeTentaQuantProjectArchiveRequest(JSON.stringify(request));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::TentaQuantBody(ProjectTransferRequest). payload: { instanceId, projectId, newOwnerUserId } */
  tentaQuantProjectTransferRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const request = {
      ...tqProject(payload),
      new_owner_user_id: csText(payload.newOwnerUserId ?? payload.new_owner_user_id),
    };
    const body = requests.encodeTentaQuantProjectTransferRequest(JSON.stringify(request));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::TentaQuantBody(ProjectDeleteRequest). payload: { instanceId, projectId } - owner only. */
  tentaQuantProjectDeleteRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeTentaQuantProjectDeleteRequest(JSON.stringify(tqProject(payload)));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::TentaQuantBody(ProjectShareSetRequest). payload: { instanceId, projectId, userId, role } - role `editor` or `viewer`. */
  tentaQuantProjectShareSetRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const request = {
      ...tqProject(payload),
      user_id: csText(payload.userId ?? payload.user_id),
      role: csText(payload.role, 'viewer'),
    };
    const body = requests.encodeTentaQuantProjectShareSetRequest(JSON.stringify(request));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::TentaQuantBody(ProjectShareRemoveRequest). payload: { instanceId, projectId, userId } */
  tentaQuantProjectShareRemoveRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const request = { ...tqProject(payload), user_id: csText(payload.userId ?? payload.user_id) };
    const body = requests.encodeTentaQuantProjectShareRemoveRequest(JSON.stringify(request));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::TentaQuantBody(FileListRequest). payload: { instanceId, projectId } */
  tentaQuantFileListRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeTentaQuantFileListRequest(JSON.stringify(tqProject(payload)));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::TentaQuantBody(FileDeleteRequest). payload: { instanceId, projectId, fileId } */
  tentaQuantFileDeleteRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const request = { ...tqProject(payload), file_id: csText(payload.fileId ?? payload.file_id) };
    const body = requests.encodeTentaQuantFileDeleteRequest(JSON.stringify(request));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /**
   * MessageBody::TentaQuantBody(FileUploadChunkRequest).
   * payload: { instanceId, projectId, uploadId, path, kind, seq, totalChunks, bytes }
   * Chunks are at most 4 MiB and must arrive in order; `seq === 0` restarts the
   * stream, and the last chunk answers with the stored file.
   */
  tentaQuantFileUploadChunkRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const raw = payload.bytes;
    const bytes = raw instanceof Uint8Array ? raw : new Uint8Array(raw ?? []);
    const body = requests.encodeTentaQuantFileUploadChunkRequest(
      csText(payload.instanceId ?? payload.instance_id),
      csText(payload.projectId ?? payload.project_id),
      csText(payload.uploadId ?? payload.upload_id),
      csText(payload.path),
      csText(payload.kind, 'data'),
      Number(payload.seq ?? 0),
      Number(payload.totalChunks ?? payload.total_chunks ?? 0),
      bytes,
    );
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::TentaQuantBody(NotebookListRequest). payload: { instanceId, projectId } */
  tentaQuantNotebookListRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeTentaQuantNotebookListRequest(JSON.stringify(tqProject(payload)));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::TentaQuantBody(NotebookCreateRequest). payload: { instanceId, projectId, name, cellsJson? } - `cellsJson` is a JSON array. */
  tentaQuantNotebookCreateRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const request = {
      ...tqProject(payload),
      name: csText(payload.name),
      cells_json: csText(payload.cellsJson ?? payload.cells_json),
    };
    const body = requests.encodeTentaQuantNotebookCreateRequest(JSON.stringify(request));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::TentaQuantBody(NotebookGetRequest). payload: { instanceId, projectId, notebookId, version? } - absent version = the head. */
  tentaQuantNotebookGetRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const version = payload.version ?? null;
    const request = {
      ...tqNotebook(payload),
      version: version === null || version === '' ? null : Number(version),
    };
    const body = requests.encodeTentaQuantNotebookGetRequest(JSON.stringify(request));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::TentaQuantBody(NotebookSaveRequest). payload: { instanceId, projectId, notebookId, cellsJson, expectedVersion } - a stale version answers Conflict. */
  tentaQuantNotebookSaveRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const request = {
      ...tqNotebook(payload),
      cells_json: csText(payload.cellsJson ?? payload.cells_json, '[]'),
      expected_version: Number(payload.expectedVersion ?? payload.expected_version ?? 0),
    };
    const body = requests.encodeTentaQuantNotebookSaveRequest(JSON.stringify(request));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::TentaQuantBody(NotebookVersionsRequest). payload: { instanceId, projectId, notebookId } - the append-only history. */
  tentaQuantNotebookVersionsRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeTentaQuantNotebookVersionsRequest(JSON.stringify(tqNotebook(payload)));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::TentaQuantBody(CircuitValidateRequest). payload: { instanceId, qasm3, inputsJson? } - the IR, or the diagnostic with its line. */
  tentaQuantCircuitValidateRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const request = {
      ...tqLab(payload),
      qasm3: csText(payload.qasm3),
      inputs_json: csText(payload.inputsJson ?? payload.inputs_json),
    };
    const body = requests.encodeTentaQuantCircuitValidateRequest(JSON.stringify(request));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::TentaQuantBody(CircuitExportRequest). payload: { instanceId, qasm3, format, inputsJson? } - format `qasm3`, `qiskit` or `ir`. */
  tentaQuantCircuitExportRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const request = {
      ...tqLab(payload),
      qasm3: csText(payload.qasm3),
      format: csText(payload.format, 'qasm3'),
      inputs_json: csText(payload.inputsJson ?? payload.inputs_json),
    };
    const body = requests.encodeTentaQuantCircuitExportRequest(JSON.stringify(request));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /**
   * MessageBody::TentaQuantBody(CircuitSimulateRequest).
   * payload: { instanceId, qasm3, options?, projectId?, notebookId?, cellId? }
   * Starts a T1 run on the node that receives it and answers with the row;
   * outputs arrive through `tentaQuantRunSubscribeRequest`.
   */
  tentaQuantCircuitSimulateRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const request = {
      ...tqLab(payload),
      qasm3: csText(payload.qasm3),
      options: tqSimulateOptions(payload.options),
      project_id: csOptText(payload.projectId ?? payload.project_id),
      notebook_id: csOptText(payload.notebookId ?? payload.notebook_id),
      cell_id: csOptText(payload.cellId ?? payload.cell_id),
    };
    const body = requests.encodeTentaQuantCircuitSimulateRequest(JSON.stringify(request));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::TentaQuantBody(RunListRequest). payload: { instanceId, projectId?, pinnedOnly?, limit? } */
  tentaQuantRunListRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const request = {
      ...tqLab(payload),
      project_id: csOptText(payload.projectId ?? payload.project_id),
      pinned_only: Boolean(payload.pinnedOnly ?? payload.pinned_only),
      limit: Number(payload.limit ?? 0),
    };
    const body = requests.encodeTentaQuantRunListRequest(JSON.stringify(request));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::TentaQuantBody(RunGetRequest). payload: { instanceId, runId } - the row with its stored outputs. */
  tentaQuantRunGetRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeTentaQuantRunGetRequest(JSON.stringify(tqRun(payload)));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::TentaQuantBody(RunCancelRequest). payload: { instanceId, runId } - stops a live run between gates or shots. */
  tentaQuantRunCancelRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeTentaQuantRunCancelRequest(JSON.stringify(tqRun(payload)));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::TentaQuantBody(RunPinRequest). payload: { instanceId, runId, pinned } - the results gallery. */
  tentaQuantRunPinRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const request = { ...tqRun(payload), pinned: Boolean(payload.pinned) };
    const body = requests.encodeTentaQuantRunPinRequest(JSON.stringify(request));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::TentaQuantBody(RunKeyframesRequest). payload: { instanceId, runId } - the recorded evolution. */
  tentaQuantRunKeyframesRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeTentaQuantRunKeyframesRequest(JSON.stringify(tqRun(payload)));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::TentaQuantBody(RunArtifactRequest). payload: { instanceId, runId, sha256 } - a signed download URL. */
  tentaQuantRunArtifactRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const request = { ...tqRun(payload), sha256: csText(payload.sha256) };
    const body = requests.encodeTentaQuantRunArtifactRequest(JSON.stringify(request));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /**
   * MessageBody::TentaQuantBody(RunCompareRequest). payload: { instanceId, runIds }
   * - up to 8 runs on one aligned axis, with TVD and Hellinger fidelity
   * against the FIRST id of the list. One run the caller may not read refuses
   * the whole request.
   */
  tentaQuantRunCompareRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const request = {
      ...tqLab(payload),
      run_ids: (payload.runIds ?? payload.run_ids ?? []).map((id) => csText(id)),
    };
    const body = requests.encodeTentaQuantRunCompareRequest(JSON.stringify(request));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /**
   * MessageBody::TentaQuantBody(RunExportRequest). payload: { instanceId, runId, parts? }
   * - builds the scientific package as one .zip and answers with its signed
   * URL. `parts` empty means every part the run has data for.
   */
  tentaQuantRunExportRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const request = {
      ...tqRun(payload),
      parts: (payload.parts ?? []).map((part) => csText(part)),
    };
    const body = requests.encodeTentaQuantRunExportRequest(JSON.stringify(request));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /**
   * MessageBody::TentaQuantBody(RunStateQueryRequest). payload: { instanceId, runId, pairs?, topK? }
   * - reduced density matrices, mutual information and concurrence on demand.
   * `pairs` is a list of [i, j]; empty asks for every pair of the register.
   */
  tentaQuantRunStateQueryRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const request = {
      ...tqRun(payload),
      pairs: (payload.pairs ?? []).map((pair) => [Number(pair[0]), Number(pair[1])]),
      top_k: Number(payload.topK ?? payload.top_k ?? 0),
    };
    const body = requests.encodeTentaQuantRunStateQueryRequest(JSON.stringify(request));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::TentaQuantBody(RunSubscribeRequest). payload: { instanceId, runId, afterSeq? } - a stream; `afterSeq` resumes it. */
  tentaQuantRunSubscribeRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const request = { ...tqRun(payload), after_seq: Number(payload.afterSeq ?? payload.after_seq ?? 0) };
    const body = requests.encodeTentaQuantRunSubscribeRequest(JSON.stringify(request));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::TentaQuantBody(TargetListRequest). payload: { instanceId } - tiers and nodes, with the reason a tier is missing. */
  tentaQuantTargetListRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeTentaQuantTargetListRequest(JSON.stringify(tqLab(payload)));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::TentaQuantBody(TargetResolveRequest). payload: { instanceId, numQubits, fromBrowser?, needsKernel? } - the `auto` rule before the run. */
  tentaQuantTargetResolveRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const request = {
      ...tqLab(payload),
      num_qubits: Number(payload.numQubits ?? payload.num_qubits ?? 0),
      from_browser: Boolean(payload.fromBrowser ?? payload.from_browser),
      needs_kernel: Boolean(payload.needsKernel ?? payload.needs_kernel),
    };
    const body = requests.encodeTentaQuantTargetResolveRequest(JSON.stringify(request));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::TentaQuantBody(KataListRequest). payload: { instanceId } - the course in its fixed order with the caller's progress. */
  tentaQuantKataListRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeTentaQuantKataListRequest(JSON.stringify(tqLab(payload)));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::TentaQuantBody(KataGetRequest). payload: { instanceId, kataId } - task text and starter code; a locked kata answers NotFound. */
  tentaQuantKataGetRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const request = { ...tqLab(payload), kata_id: csText(payload.kataId ?? payload.kata_id) };
    const body = requests.encodeTentaQuantKataGetRequest(JSON.stringify(request));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::TentaQuantBody(KataSubmitRequest). payload: { instanceId, kataId, qasm3 } - graded in Core, deterministic. */
  tentaQuantKataSubmitRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const request = {
      ...tqLab(payload),
      kata_id: csText(payload.kataId ?? payload.kata_id),
      qasm3: csText(payload.qasm3),
    };
    const body = requests.encodeTentaQuantKataSubmitRequest(JSON.stringify(request));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::TentaQuantBody(KataRankingRequest). payload: { instanceId } - top five with names plus the caller's own place; empty when a supervisor switched it off. */
  tentaQuantKataRankingRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeTentaQuantKataRankingRequest(JSON.stringify(tqLab(payload)));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::TentaQuantBody(ExampleListRequest). payload: { instanceId } - the shipped examples in their fixed order. */
  tentaQuantExampleListRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeTentaQuantExampleListRequest(JSON.stringify(tqLab(payload)));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::TentaQuantBody(ExampleGetRequest). payload: { instanceId, exampleId, qubits? } - README, circuit and reference outcome; `qubits` picks the width of a parametric example. */
  tentaQuantExampleGetRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const request = {
      ...tqLab(payload),
      example_id: csText(payload.exampleId ?? payload.example_id),
      qubits: csOptNumber(payload.qubits),
    };
    const body = requests.encodeTentaQuantExampleGetRequest(JSON.stringify(request));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::TentaQuantBody(ExampleForkRequest). payload: { instanceId, exampleId, qubits?, language } - a new private project holding the example as a notebook. */
  tentaQuantExampleForkRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const request = {
      ...tqLab(payload),
      example_id: csText(payload.exampleId ?? payload.example_id),
      qubits: csOptNumber(payload.qubits),
      language: csText(payload.language),
    };
    const body = requests.encodeTentaQuantExampleForkRequest(JSON.stringify(request));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /** MessageBody::SlaBody(PolicyListRequest). payload: { orgId? } (orgId only for the platform administrator). */
  slaPolicyListRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    return slaFrame(correlationId, sequence, requests.encodeSlaPolicyListRequest(slaOrg(payload)));
  },

  /** MessageBody::SlaBody(PolicyGetRequest). payload: { policyId, orgId? }. */
  slaPolicyGetRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    return slaFrame(correlationId, sequence, requests.encodeSlaPolicyGetRequest(String(payload.policyId ?? payload.policy_id ?? ''), slaOrg(payload)));
  },

  /** MessageBody::SlaBody(PolicyUpsertRequest). payload: { policyId? (absent = create), spec }; a spec limit left null/undefined means no such limit. */
  slaPolicyUpsertRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const policyId = payload.policyId ?? payload.policy_id;
    return slaFrame(correlationId, sequence, requests.encodeSlaPolicyUpsertRequest(policyId == null ? null : String(policyId), payload.spec ?? {}));
  },

  /** MessageBody::SlaBody(PolicyDeleteRequest). payload: { policyId }. */
  slaPolicyDeleteRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    return slaFrame(correlationId, sequence, requests.encodeSlaPolicyDeleteRequest(String(payload.policyId ?? payload.policy_id ?? '')));
  },

  /** MessageBody::SlaBody(AssignRequest). payload: { flowId, policyId }. */
  slaAssignRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    return slaFrame(correlationId, sequence, requests.encodeSlaAssignRequest(
      String(payload.flowId ?? payload.flow_id ?? ''),
      String(payload.policyId ?? payload.policy_id ?? ''),
    ));
  },

  /** MessageBody::SlaBody(UnassignRequest). payload: { flowId }. */
  slaUnassignRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    return slaFrame(correlationId, sequence, requests.encodeSlaUnassignRequest(String(payload.flowId ?? payload.flow_id ?? '')));
  },

  /** MessageBody::SlaBody(StatusRequest). payload: { flowId?, orgId? } - no flowId answers for every governed flow. */
  slaStatusRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const flowId = payload.flowId ?? payload.flow_id;
    return slaFrame(correlationId, sequence, requests.encodeSlaStatusRequest(flowId == null ? null : String(flowId), slaOrg(payload)));
  },

  /** MessageBody::SlaBody(BreachListRequest). payload: { flowId?, openOnly?, offset?, limit?, orgId? } - newest first; limit 0 = the default page. */
  slaBreachListRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const flowId = payload.flowId ?? payload.flow_id;
    return slaFrame(correlationId, sequence, requests.encodeSlaBreachListRequest(
      flowId == null ? null : String(flowId),
      Boolean(payload.openOnly ?? payload.open_only),
      Number(payload.offset ?? 0),
      Number(payload.limit ?? 0),
      slaOrg(payload),
    ));
  },


  // ----- TentaBus bridges (M5-0e) -----

  /** A field a bridge request cannot go without, under its camelCase or snake_case name; never `undefined` turned into text. */
  _busBridgeRequired(payload, camel) {
    const value = payload?.[camel] ?? payload?.[camel.replace(/[A-Z]/g, (ch) => `_${ch.toLowerCase()}`)];
    if (value == null || value === '') {
      throw new Error(`bus bridge request requires a non-empty payload.${camel}`);
    }
    return value;
  },

  /**
   * BusPayload::BridgeListRequest (bus.bridge + org Admin) - every bridge of the organisation with its state, plus the nodes that block creating one. payload: { instanceId }. Answers BusBridgeListResponse { bridges, blockers, statusComplete }.
   */
  busBridgeListRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeBusBridgeListRequest(
      encode._busInstanceId(payload),
    );
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /**
   * BusPayload::BridgeGetRequest (bus.bridge + org Admin) - one bridge: configuration (open sections as `*Json` text), key, secret names and dates (never values), per-node status. payload: { instanceId, bridgeId }. Answers BusBridgeGetResponse { bridge }.
   */
  busBridgeGetRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeBusBridgeGetRequest(
      encode._busInstanceId(payload),
      encode._busBridgeRequired(payload, 'bridgeId'),
    );
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /**
   * BusPayload::BridgeCreateRequest (bus.bridge + org Admin) - creates a bridge and its no-token key, and grants the key the topic rights its routes need. payload: { instanceId, config, confirmUnencrypted } - config { name, kind, environment, endpoint, tls, auth, limits, routes } with objects or JSON text. Refusals: bus.bridge_nodes_not_ready, bus.bridge_name_taken, bus.bridge_unencrypted_unconfirmed, bus.bridge_invalid.
   */
  busBridgeCreateRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeBusBridgeCreateRequest(
      encode._busInstanceId(payload),
      encode._busBridgeRequired(payload, 'config'),
      Boolean(payload.confirmUnencrypted ?? payload.confirm_unencrypted),
    );
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /**
   * BusPayload::BridgeUpdateRequest (bus.bridge + org Admin) - replaces the configuration (name and kind stay). payload: { instanceId, bridgeId, config, expectedUpdatedAtMs, confirmUnencrypted }. Another writer in between: bus.bridge_changed.
   */
  busBridgeUpdateRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeBusBridgeUpdateRequest(
      encode._busInstanceId(payload),
      encode._busBridgeRequired(payload, 'bridgeId'),
      encode._busBridgeRequired(payload, 'config'),
      Number(encode._busBridgeRequired(payload, 'expectedUpdatedAtMs')),
      Boolean(payload.confirmUnencrypted ?? payload.confirm_unencrypted),
    );
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /**
   * BusPayload::BridgeDeleteRequest (bus.bridge + org Admin) - deletes the bridge, its key's rights and rules. payload: { instanceId, bridgeId, confirmName } - the typed name must match. Answers BusBridgeDeleteResponse { removal }.
   */
  busBridgeDeleteRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeBusBridgeDeleteRequest(
      encode._busInstanceId(payload),
      encode._busBridgeRequired(payload, 'bridgeId'),
      encode._busBridgeRequired(payload, 'confirmName'),
    );
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /**
   * BusPayload::BridgeSetEnabledRequest (bus.bridge + org Admin) - pauses or resumes a bridge. payload: { instanceId, bridgeId, enabled }.
   */
  busBridgeSetEnabledRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeBusBridgeSetEnabledRequest(
      encode._busInstanceId(payload),
      encode._busBridgeRequired(payload, 'bridgeId'),
      Boolean(payload.enabled),
    );
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /**
   * BusPayload::BridgeSecretSetRequest (bus.bridge + org Admin) - writes one secret (write-only; no answer carries a value). payload: { instanceId, bridgeId, name, value }. Answers BusBridgeSecretSetResponse { secrets } with names and dates.
   */
  busBridgeSecretSetRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeBusBridgeSecretSetRequest(
      encode._busInstanceId(payload),
      encode._busBridgeRequired(payload, 'bridgeId'),
      encode._busBridgeRequired(payload, 'name'),
      encode._busBridgeRequired(payload, 'value'),
    );
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /**
   * BusPayload::BridgeSecretClearRequest (bus.bridge + org Admin) - removes one secret. payload: { instanceId, bridgeId, name }.
   */
  busBridgeSecretClearRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeBusBridgeSecretClearRequest(
      encode._busInstanceId(payload),
      encode._busBridgeRequired(payload, 'bridgeId'),
      encode._busBridgeRequired(payload, 'name'),
    );
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /**
   * BusPayload::BridgeRouteSetRequest (bus.bridge + org Admin) - adds or replaces one route (an empty routeId adds). payload: { instanceId, bridgeId, route, expectedUpdatedAtMs }. Answers { bridge, routeId }.
   */
  busBridgeRouteSetRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeBusBridgeRouteSetRequest(
      encode._busInstanceId(payload),
      encode._busBridgeRequired(payload, 'bridgeId'),
      encode._busBridgeRequired(payload, 'route'),
      Number(encode._busBridgeRequired(payload, 'expectedUpdatedAtMs')),
    );
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /**
   * BusPayload::BridgeRouteRemoveRequest (bus.bridge + org Admin) - removes one route and the right it alone needed. payload: { instanceId, bridgeId, routeId, expectedUpdatedAtMs }.
   */
  busBridgeRouteRemoveRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeBusBridgeRouteRemoveRequest(
      encode._busInstanceId(payload),
      encode._busBridgeRequired(payload, 'bridgeId'),
      encode._busBridgeRequired(payload, 'routeId'),
      Number(encode._busBridgeRequired(payload, 'expectedUpdatedAtMs')),
    );
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /**
   * BusPayload::BridgeStatusRequest (bus.bridge + org Admin) - the status of every node, optionally the 24 h chart of this node and the journal. payload: { instanceId, bridgeId, includeHistory, includeJournal }.
   */
  busBridgeStatusRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeBusBridgeStatusRequest(
      encode._busInstanceId(payload),
      encode._busBridgeRequired(payload, 'bridgeId'),
      Boolean(payload.includeHistory ?? payload.include_history),
      Boolean(payload.includeJournal ?? payload.include_journal),
    );
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /**
   * BusPayload::BridgeTestRequest (bus.bridge + org Admin) - tries the connection step by step from this node. payload: { instanceId, bridgeId } for a stored bridge, or { instanceId, draft, secrets: [{ name, value }] } for one not saved yet. Answers { ok, nodeId, nodeLabel, steps: [{ step, ok, ms, messageCode, hintCode, detail }] }.
   */
  busBridgeTestRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeBusBridgeTestRequest(
      encode._busInstanceId(payload),
      payload.bridgeId ?? payload.bridge_id ?? null,
      payload.draft ?? null,
      payload.secrets ?? [],
    );
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /**
   * BusPayload::BridgeKeySetActiveRequest (bus.bridge + org Admin) - switches the key of a bridge off or on (the "Wyłącz klucz" / "Włącz klucz" action). payload: { instanceId, bridgeId, active }. Off: the bridge reports key_disabled and stops; on: it starts again by itself. Answers BusBridgeKeySetActiveResponse { bridge } (the detail, key_active included).
   */
  busBridgeKeySetActiveRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeBusBridgeKeySetActiveRequest(
      encode._busInstanceId(payload),
      encode._busBridgeRequired(payload, 'bridgeId'),
      Boolean(payload.active),
    );
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /**
   * BusPayload::BridgeCursorResetRequest (bus.bridge + org Admin) - moves the read position of an `in` route of a Kafka bridge, all its partitions at once. payload: { instanceId, bridgeId, routeId, to: 'earliest' | 'latest' | 'timestamp', atMs, preview } (atMs, in ms, only with 'timestamp'; preview = a dry run that writes nothing and answers epoch 0). Answers { routeId, epoch, positions: [{ topic, partition, nextOffset, highWatermark, lastTsMs }], previous: [the same shape: where the route read from before] }. Refused with bus.bridge_cursor_unreachable when Kafka cannot be reached (nothing is moved). The status of the route then carries sourcePositions and cursorReset { atMs, userLabel, to }.
   */
  busBridgeCursorResetRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const to = encode._busBridgeRequired(payload, 'to');
    const atMs = payload.atMs ?? payload.at_ms ?? null;
    if (to === 'timestamp' && (atMs == null || !Number.isFinite(Number(atMs)))) throw new Error('busBridgeCursorResetRequest: atMs is required for a move to a time');
    const body = requests.encodeBusBridgeCursorResetRequest(
      encode._busInstanceId(payload),
      encode._busBridgeRequired(payload, 'bridgeId'),
      encode._busBridgeRequired(payload, 'routeId'),
      to,
      to === 'timestamp' ? Number(atMs) : null,
      Boolean(payload.preview),
    );
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /**
   * BusPayload::LogQueryRequest (bus.log in the instance matrix; an org Admin does not get it for free) - one page of the message journal of a bridge. payload: { instanceId, bridgeId, topic, fromMs, toMs, partition, offset, correlationId, key, payloadState, limit, direction: 'older' | 'newer', cursor, includeContent } - no range = the last hour; limit 0 = 25, at most 100; `key` is the key in clear (the server hashes it, nothing of it is stored or audited); `cursor` is the older/newer cursor of the previous answer (required for 'newer'); payloadState one of none, masked, full, truncated, omitted_binary, omitted_error (full: content the route stores with nothing hidden, masked or hashed). Rows of a topic the caller may not read are not returned; a key is searched among the rows written since the last rotation of the organisation's hash key. Answers { rows: [{ publishedAtMs, topic, generation, partition, offset, sourceId, loggedBy, nodeLabel, keyHash (hex), sizeBytes, contentType, schemaId, correlationId, traceId, producer, headers (JSON text), payloadState, content, contentHidden, contentCut }], older, newer (cursors; null = no further page that way), backend: 'postgres' | 'sqlite', nodesAnswered, nodesMissing: [{ nodeId, nodeLabel, reason }] (SQLite: a non-empty list means a partial answer; reason one of unsupported, unreachable, no_answer, refused, query_failed, key_unavailable, membership_unknown, rights_mismatch (the node answered rows the caller may not read here: its page is left out)), duplicatesRemoved, fromMs, toMs }. Refused with bus.log_environment_mismatch (the journal is of another environment than the node asked), bus.log_node_unsupported (an explicit forward to a node whose build does not vet the rows), bus.log_audit_failed (the browse could not be audited: no page), bus.log_rights_mismatch (PostgreSQL: every node answered rows the caller may not read here), bus.log_secret_unavailable (no node can open the password of the database), bus.log_key_unavailable (no node asked has the key that hashes message keys), bus.log_topic_denied (the topic filter names a topic the caller may not read), bus.log_timeout, bus.log_backend_error, bus.log_journal_config, bus.log_node_timeout, bus.log_not_a_journal, bus.log_invalid_query.
   */
  busLogQueryRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeBusLogQueryRequest(encode._busInstanceId(payload), {
      bridgeId: encode._busBridgeRequired(payload, 'bridgeId'),
      topic: payload.topic,
      fromMs: payload.fromMs ?? payload.from_ms,
      toMs: payload.toMs ?? payload.to_ms,
      partition: payload.partition,
      offset: payload.offset,
      correlationId: payload.correlationId ?? payload.correlation_id,
      key: payload.key,
      payloadState: payload.payloadState ?? payload.payload_state,
      limit: payload.limit,
      direction: payload.direction,
      cursor: payload.cursor,
      includeContent: payload.includeContent ?? payload.include_content,
    });
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /**
   * BusPayload::LogExternalScriptRequest (bus.bridge + org Admin) - the SQL script a database administrator runs for a journal in `external` schema mode. payload: { instanceId, schema ('' = tentabus), table ('' = message_log), role }. Answers { script }. Changes nothing; works for a draft that is not saved yet.
   */
  busLogExternalScriptRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeBusLogExternalScriptRequest(
      encode._busInstanceId(payload),
      payload.schema,
      payload.table,
      encode._busBridgeRequired(payload, 'role'),
    );
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /**
   * BusPayload::LogSourcesRequest - the journal bridges of the instance. payload: { instanceId,
   * topic? }. Without a topic it needs bus.log; with one bus.bridge + org Admin, and each source
   * then says in contentRule whether the topic's content may be stored: ok, needs_rule,
   * conceals_nothing, key_refused or binary. Answers { sources: [{ bridgeId, name,
   * backend: 'postgres' | 'sqlite', enabled, contentRule? }], readableTopics?, keySearchSinceMs? }:
   * readableTopics only without a topic; keySearchSinceMs only while the organization has a hashing key.
   */
  busLogSourcesRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeBusLogSourcesRequest(encode._busInstanceId(payload), payload.topic);
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /**
   * BusPayload::StatsQueryRequest - traffic statistics of the whole cluster over a range.
   * payload: { instanceId, fromMs, toMs, scope?: { kinds?, subjectPrefix?, nodes?, groupByNode?,
   * series?, seriesOf?: [{ kind, subject }] } }. The answer's coveredFromMs is null when the
   * whole range is kept, else where the kept rows of the range start (older ones are deleted).
   */
  busStatsQueryRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeBusStatsQueryRequest(
      encode._busInstanceId(payload),
      payload.scope,
      payload.fromMs,
      payload.toMs,
    );
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /**
   * BusPayload::StatsSubscribeRequest - a stream of `StatsEvent` chunks (use
   * `ApiBinary.subscribe`; the node the browser is connected to only, it cannot be forwarded).
   * payload: { instanceId, intervalMs? (1000-10000), overview?, live?: { scope?, windowMs? } }.
   * Refused with bus.stats_too_many_live (the instance answers 8 different live questions at a
   * time); ends with bus.stats_instance_gone (the instance stopped on this node) or
   * bus.stats_membership_revoked (the caller left the organization).
   */
  busStatsSubscribeRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeBusStatsSubscribeRequest(encode._busInstanceId(payload), payload);
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /**
   * BusPayload::StatsExternalScriptRequest - the SQL of the shared statistics history for a
   * database the node does not manage. payload: { instanceId, schema?, role }.
   */
  busStatsExternalScriptRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeBusStatsExternalScriptRequest(
      encode._busInstanceId(payload),
      payload.schema,
      encode._busBridgeRequired(payload, 'role'),
    );
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /**
   * BusPayload::StatsSettingsGetRequest - where the traffic statistics are kept and how the
   * sending to PostgreSQL goes (bus.admin + org.admin). payload: { instanceId }.
   */
  busStatsSettingsGetRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeBusStatsSettingsGetRequest(encode._busInstanceId(payload));
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },

  /**
   * BusPayload::StatsSettingsSetRequest - saves them for every node (platform administrator).
   * payload: { instanceId, enabled, storage, pgBridgeId?, minuteRetentionHours, hourRetentionDays }.
   */
  busStatsSettingsSetRequest(correlationId, payload = {}, sequence = 1) {
    assertReady();
    const body = requests.encodeBusStatsSettingsSetRequest(encode._busInstanceId(payload), payload);
    return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
  },
};

// =============================================================================
// Decode helpery
// =============================================================================

/**
 * Dekoduje binary WebSocket frame.
 * Zwraca `{envelope, body}` gdzie:
 *  - envelope: widok primitives (correlation_id BigInt, sequence u32, flags, ...)
 *  - body: plain JS object z pole `variant` i polami wariantu
 *
 * Rzuca Error na malformed frame - call site powinien logowac i disconnectowac.
 */
export function decodeFrame(bytes) {
  assertReady();
  const view = _wasm.decodeEnvelope(bytes);
  const body = _wasm.decodeMessageBody(view.body);
  return {
    envelope: {
      schemaVersion: view.schema_version,
      correlationId: view.correlation_id,
      sequence: view.sequence,
      messageKind: view.message_kind,
      flags: view.flags,
      isForward: view.is_forward,
      targetNodeId: view.targetNodeId,
      isError: view.isError,
      isStreamChunk: view.isStreamChunk,
      isStreamEnd: view.isStreamEnd,
    },
    body,
  };
}

/**
 * Szybka walidacja frame bez deserializacji body (early reject malformed input).
 */
export function validateFrame(bytes) {
  assertReady();
  return _wasm.validateFrame(bytes);
}

/**
 * Dekoduje SUROWE kanoniczne bajty klatki LiDAR niesione w `StreamFrame.data`
 * (strumień PUSH `streamId = "lidar:<robotId>"`) do projekcji JS:
 * `{ hasFrame, frameSeq, pointCount, layout, resolution, origin, timestampUs,
 * raw, points }`. Layout 36-bajtowego nagłówka pochodzi z sdk-spec (jedno źródło
 * prawdy) - JS nie powiela parsowania. Zniekształcona/za krótka klatka zwraca
 * `{ hasFrame: false }`.
 */
export function decodeLidarFrame(bytes) {
  assertReady();
  return _wasm.decodeLidarFrame(bytes);
}

// =============================================================================
// Helpers
// =============================================================================

/**
 * Konwersja kluczy camelCase → snake_case dla JSON-encoded payload'ów
 * które backend parsuje przez serde (struktury z snake_case fields).
 * Zachowuje wartości bez zmian, mapuje tylko klucze pierwszego poziomu
 * obiektu (rekursja niepotrzebna dla naszych payloadów które są płaskie).
 */
function camelToSnakePayload(obj) {
  // i64 fields (e.g. service_id) decode to JS BigInt, which JSON.stringify
  // cannot serialize. Coerce to Number - these ids are well within the safe
  // integer range, and the wasm decoder parses them back into i64.
  if (typeof obj === 'bigint') return Number(obj);
  if (obj == null || typeof obj !== 'object') return obj;
  if (Array.isArray(obj)) return obj.map(camelToSnakePayload);
  const out = {};
  for (const [k, v] of Object.entries(obj)) {
    const sk = k.replace(/[A-Z]/g, (c) => '_' + c.toLowerCase());
    out[sk] = camelToSnakePayload(v);
  }
  return out;
}

/**
 * Code Studio requests address a workspace and, apart from the workspace-level
 * ones, a session. Both ids are read from either casing here so fifty encoders
 * do not repeat the same fallback chain.
 */
function csScope(payload) {
  return {
    workspace_id: csText(payload.workspaceId ?? payload.workspace_id),
    session_id: csText(payload.sessionId ?? payload.session_id),
  };
}

/** The laboratory a TentaQuant request means - every one of them but LabList carries it. */
function tqLab(payload) {
  return { instance_id: csText(payload.instanceId ?? payload.instance_id) };
}

/** Laboratory + project, the addressing of every project-scoped request. */
function tqProject(payload) {
  return { ...tqLab(payload), project_id: csText(payload.projectId ?? payload.project_id) };
}

/** Laboratory + project + notebook. */
function tqNotebook(payload) {
  return { ...tqProject(payload), notebook_id: csText(payload.notebookId ?? payload.notebook_id) };
}

/**
 * One field of a settings document, under either casing. There is deliberately
 * no default: the defaults live in `LabSettings::default()` and reach the form
 * through `SettingsGetRequest`, so a second copy here would drift the moment
 * either side changes. A missing field is a bug in the caller, and saying so
 * beats sending a silently wrong document.
 */
function tqField(source, camel, snake) {
  const value = source[camel] ?? source[snake];
  if (value == null) {
    throw new Error(`TentaQuant settings: field '${snake}' is required`);
  }
  return value;
}

/**
 * The operational half of the settings, every field present: serde has no
 * defaults on `LabSettings`, so a partial object fails to decode rather than
 * merge. Edit the document the server returned.
 */
function tqSettings(value) {
  const s = value || {};
  return {
    ranking_enabled: Boolean(tqField(s, 'rankingEnabled', 'ranking_enabled')),
    max_qubits_browser: Number(tqField(s, 'maxQubitsBrowser', 'max_qubits_browser')),
    max_qubits_core: Number(tqField(s, 'maxQubitsCore', 'max_qubits_core')),
    max_qubits_python: Number(tqField(s, 'maxQubitsPython', 'max_qubits_python')),
    max_qubits_gpu: Number(tqField(s, 'maxQubitsGpu', 'max_qubits_gpu')),
    default_tier: csText(tqField(s, 'defaultTier', 'default_tier')),
    kernel_idle_ttl_secs: Number(tqField(s, 'kernelIdleTtlSecs', 'kernel_idle_ttl_secs')),
    cell_timeout_secs: Number(tqField(s, 'cellTimeoutSecs', 'cell_timeout_secs')),
    gpu_cell_timeout_secs: Number(tqField(s, 'gpuCellTimeoutSecs', 'gpu_cell_timeout_secs')),
    max_concurrent_core_runs: Number(
      tqField(s, 'maxConcurrentCoreRuns', 'max_concurrent_core_runs'),
    ),
  };
}

/**
 * Laboratory + run, the addressing of every run-scoped request.
 */
function tqRun(payload) {
  return { ...tqLab(payload), run_id: csText(payload.runId ?? payload.run_id) };
}

/**
 * Simulation options. Unlike the settings document these DO default: the
 * struct carries `#[serde(default)]`, so a caller that only sets `shots` gets
 * the server's defaults for everything else instead of zeros.
 */
function tqSimulateOptions(value) {
  const o = value || {};
  const out = {};
  const put = (key, camel, snake, cast) => {
    const raw = o[camel] ?? o[snake];
    if (raw != null) out[key] = cast(raw);
  };
  put('shots', 'shots', 'shots', Number);
  put('seed', 'seed', 'seed', Number);
  put('method', 'method', 'method', String);
  put('precision', 'precision', 'precision', String);
  // Three-valued on the wire: omitted lets the server apply the rule of plan
  // §13.6 (recorded up to 24 qubits, opt-in above), while `true`/`false` are
  // the user's own choice and are obeyed at any size.
  put('record_evolution', 'recordEvolution', 'record_evolution', Boolean);
  put('want_state', 'wantState', 'want_state', Boolean);
  put('want_probabilities', 'wantProbabilities', 'want_probabilities', Boolean);
  put('inputs_json', 'inputsJson', 'inputs_json', String);
  put('keyframe_top_k', 'keyframeTopK', 'keyframe_top_k', Number);
  put('keyframe_probs_top', 'keyframeProbsTop', 'keyframe_probs_top', Number);
  put('keyframe_pairs', 'keyframePairs', 'keyframe_pairs', String);
  return out;
}

/**
 * The admin half - isolation, retention, the trusted-native acknowledgement.
 * Absent means "not edited": only `quant.admin` receives it in the response,
 * and only an admin form sends it back.
 */
function tqAdminSettings(value) {
  if (value == null) return null;
  return {
    isolation_mode: csText(tqField(value, 'isolationMode', 'isolation_mode')),
    retention_days: Number(tqField(value, 'retentionDays', 'retention_days')),
    trusted_native_ack: csOptText(value.trustedNativeAck ?? value.trusted_native_ack),
  };
}

/** Required snake_case string field: absent becomes `fallback`, never `undefined`. */
function csText(value, fallback = '') {
  return value == null ? fallback : String(value);
}

/** Optional field: absent or empty becomes JSON null, which serde reads as None. */
function csOptText(value) {
  return value == null || value === '' ? null : String(value);
}

function csTextList(value) {
  return Array.isArray(value) ? value.map((v) => String(v)) : [];
}

/** Optional string→string map: absent becomes JSON null (serde `None`). */
function csTextMap(value) {
  if (value == null || typeof value !== 'object' || Array.isArray(value)) return null;
  return Object.fromEntries(Object.entries(value).map(([k, v]) => [String(k), v == null ? '' : String(v)]));
}

/** Optional numeric field: absent becomes JSON null, which serde reads as None. */
function csOptNumber(value) {
  return value == null || value === '' || !Number.isFinite(Number(value)) ? null : Number(value);
}

/** Optional bool: absent becomes JSON null rather than `false`. */
function csOptBool(value) {
  return value == null ? null : Boolean(value);
}

/** NasSchedule with every field present - serde has no defaults for the cadence struct. */
function csSchedule(value) {
  const s = value || {};
  return {
    every: csText(s.every, 'daily'),
    hour: Number(s.hour ?? 0),
    minute: Number(s.minute ?? 0),
    weekday: Number(s.weekday ?? 0),
    day: Number(s.day ?? 1),
  };
}

/** NasSmbOptions or null; `users` are `{ user, mode }` grants. */
function csSmbOptions(value) {
  if (!value) return null;
  return {
    guests: Boolean(value.guests),
    previous_versions: Boolean(value.previousVersions ?? value.previous_versions),
    recycle_bin: Boolean(value.recycleBin ?? value.recycle_bin),
    time_machine: Boolean(value.timeMachine ?? value.time_machine),
    users: Array.isArray(value.users) ? value.users.map((u) => ({ user: csText(u.user), mode: csText(u.mode, 'rw') })) : [],
    // "SMB Direct (RDMA)": the share is additionally served by ksmbd on the
    // node's RDMA interfaces (§5.4b).
    smb_direct: Boolean(value.smbDirect ?? value.smb_direct),
    // "Audytuj dostęp" (§5.10): all four fields travel, because an audit with
    // no groups or no result is an audit that logs nothing and the node
    // refuses it rather than generating a silent share.
    audit: Boolean(value.audit),
    audit_groups: csTextList(value.auditGroups ?? value.audit_groups),
    audit_success: Boolean(value.auditSuccess ?? value.audit_success),
    audit_failure: Boolean(value.auditFailure ?? value.audit_failure),
  };
}

/** NasNfsOptions or null. */
function csNfsOptions(value) {
  if (!value) return null;
  return {
    networks: csTextList(value.networks),
    read_only: Boolean(value.readOnly ?? value.read_only),
    root_squash: value.rootSquash == null && value.root_squash == null ? true : Boolean(value.rootSquash ?? value.root_squash),
    async_writes: Boolean(value.asyncWrites ?? value.async_writes),
    // "Transport: TCP + RDMA" (§5.5a). Without it the wizard's choice would
    // be dropped here and every share would reach the node as TCP-only.
    rdma: Boolean(value.rdma),
    // "Audytuj dostęp" for an export: auditd watches on its path (§5.10).
    audit: Boolean(value.audit),
  };
}

/**
 * NasTargetAuth or null (§5.5).
 *
 * The two secrets travel OUTWARD only, and only when the user typed one: an
 * absent secret means "keep the stored one", which is what lets an admin edit
 * a portal without re-typing the CHAP password. `secretSet`/`mutualSecretSet`
 * are answers from the node and are never sent back - the node knows.
 */
function csTargetAuth(value) {
  if (!value) return null;
  return {
    method: csText(value.method, 'none'),
    username: csText(value.username),
    secret: csOptText(value.secret),
    mutual_username: csText(value.mutualUsername ?? value.mutual_username),
    mutual_secret: csOptText(value.mutualSecret ?? value.mutual_secret),
    secret_set: Boolean(value.secretSet ?? value.secret_set),
    mutual_secret_set: Boolean(value.mutualSecretSet ?? value.mutual_secret_set),
    // DH-HMAC-CHAP only; the node defaults them for an NVMe-oF target.
    dhchap_hash: csText(value.dhchapHash ?? value.dhchap_hash),
    dhchap_dhgroup: csText(value.dhchapDhgroup ?? value.dhchap_dhgroup),
  };
}

/** NasTargetPortal list. `interface` empty = every interface (0.0.0.0). */
function csTargetPortals(value) {
  if (!Array.isArray(value)) return [];
  return value.map((p) => ({
    interface: csText(p.interface),
    address: csText(p.address),
    port: Number(p.port ?? 0),
    transport: csText(p.transport, 'tcp'),
  }));
}

/** NasTargetPortGroup list - the ALUA/ANA state the target carries (R8). */
function csTargetPortGroups(value) {
  if (!Array.isArray(value)) return [];
  return value.map((g) => ({
    group_id: Number(g.groupId ?? g.group_id ?? 1),
    state: csText(g.state, 'optimized'),
    preferred: Boolean(g.preferred),
  }));
}

/** NasPropertyChange list: `{ name, value, inherit? }` in either naming. */
function csPropertyChanges(value) {
  if (!Array.isArray(value)) return [];
  return value.map((c) => ({
    name: csText(c.name),
    value: csText(c.value),
    inherit: Boolean(c.inherit),
  }));
}

/**
 * The S3 and Tables messages carry no map with keys of its own: a key is a field name in camelCase, or the name of an
 * enum variant (`{ Sql: { sql } }`), which starts with a capital and goes as it is.
 */
function s3Fields(value) {
  if (Array.isArray(value)) return value.map(s3Fields);
  if (value === null || typeof value !== 'object') return value;
  return Object.fromEntries(Object.entries(value)
    .map(([k, v]) => [/^[A-Z]/.test(k) ? k : k.replace(/[A-Z]/g, (c) => `_${c.toLowerCase()}`), s3Fields(v)]));
}

function s3Frame(encodeRequest, payload, correlationId, sequence) {
  assertReady();
  const body = encodeRequest(JSON.stringify(s3Fields(payload)));
  return _wasm.encodeEnvelopeDirect(BigInt(correlationId), BigInt(sequence), _messageKind.META_HEARTBEAT, body);
}

function assertReady() {
  if (!_wasm) {
    throw new Error('codec not ready - await codecReady before calling codec functions');
  }
}

/**
 * Generator monotonicznych correlation_id dla pojedynczego connectiona.
 * Rozpoczyna od losowej wartosci zeby odroznic reconnecty w logach serwera.
 */
export function makeCorrelationIdGenerator(start = null) {
  let next = start !== null ? BigInt(start) : BigInt(Math.floor(Math.random() * 0xffff)) << 32n;
  return () => {
    const value = next;
    next = next + 1n;
    return value;
  };
}

function eventsFilter(payload) {
  const rawCursor = payload?.cursor ?? null;
  const cursor = rawCursor
    ? {
        at_ms: Number(rawCursor.atMs ?? rawCursor.at_ms ?? 0),
        run_id: String(rawCursor.runId ?? rawCursor.run_id ?? ''),
        seq: Number(rawCursor.seq ?? 0),
      }
    : null;
  const origins = payload?.origins ?? null;
  return {
    origins: Array.isArray(origins) ? origins.map(String) : null,
    actor_id: payload?.actorId ?? payload?.actor_id ?? null,
    org_id: payload?.orgId ?? payload?.org_id ?? null,
    session_id: payload?.sessionId ?? payload?.session_id ?? null,
    correlation_id: payload?.correlationId ?? payload?.correlation_id ?? null,
    from_ms: payload?.fromMs ?? payload?.from_ms ?? null,
    to_ms: payload?.toMs ?? payload?.to_ms ?? null,
    search: payload?.search ?? null,
    cursor,
    limit: payload?.limit ?? 0,
  };
}
