// =============================================================================
// File: modules/tentabus.request-builders.test.js
// Description: Unit tests for tentabus.js's pure helpers - request builders
//       (replica list, leader transfer, the per-partition
//       `buildFromOffsetsForNextPage` cursor of the unprocessed-message
//       pages), the stats join
//       (`findTopicStats`) and the server-error-code mapper
//       (`busErrorCode`/`mapBusErrorMessage`).
//       tentabus.js imports DOM-only custom-element modules at load time
//       (`customElements.define(...)` has no global under plain Node), so -
//       exactly like `services.row-lifecycle.test.js` and `ml-studio.derive-
//       targets.test.js` - the functions under test are cut out of the real
//       source file by brace matching and evaluated in isolation. The code
//       tested here is the code that ships, not a reimplementation of it.
// =============================================================================

import { test } from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { fileURLToPath } from 'node:url';
import { dirname, join } from 'node:path';

const here = dirname(fileURLToPath(import.meta.url));
const source = readFileSync(join(here, 'tentabus.js'), 'utf8');
const pl = JSON.parse(readFileSync(join(here, '../../i18n/pl.json'), 'utf8'));
const en = JSON.parse(readFileSync(join(here, '../../i18n/en.json'), 'utf8'));
const de = JSON.parse(readFileSync(join(here, '../../i18n/de.json'), 'utf8'));
const es = JSON.parse(readFileSync(join(here, '../../i18n/es.json'), 'utf8'));
const fr = JSON.parse(readFileSync(join(here, '../../i18n/fr.json'), 'utf8'));

function cut(src, name) {
  const start = src.indexOf(`function ${name}(`);
  if (start < 0) throw new Error(`no definition: ${name}`);
  let depth = 0;
  let i = src.indexOf('{', start);
  for (; i < src.length; i += 1) {
    if (src[i] === '{') depth += 1;
    else if (src[i] === '}') {
      depth -= 1;
      if (depth === 0) break;
    }
  }
  return src.slice(start, i + 1);
}

// A handful of pure helpers close over a module-level `const` (a regex or a
// lookup table) instead of a literal - those constants have to be cut out
// and prepended too, or the extracted function throws a ReferenceError the
// moment it runs.
function cutConst(src, name) {
  const marker = `const ${name} =`;
  const start = src.indexOf(marker);
  if (start < 0) throw new Error(`no const definition: ${name}`);
  let j = start + marker.length;
  while (/\s/.test(src[j])) j += 1;
  if (src[j] === '{') {
    let depth = 0;
    let i = j;
    for (; i < src.length; i += 1) {
      if (src[i] === '{') depth += 1;
      else if (src[i] === '}') {
        depth -= 1;
        if (depth === 0) break;
      }
    }
    const end = src[i + 1] === ';' ? i + 2 : i + 1;
    return src.slice(start, end);
  }
  const semi = src.indexOf(';', j);
  return src.slice(start, semi + 1);
}

const CONSTS = ['NO_CAPABILITIES'];

const NAMES = [
  'requireInstanceId',
  'busErrorCode', 'mapBusErrorMessage', 'findTopicStats', 'buildFromOffsetsForNextPage',
  'unwrapCapabilities',
  'isInternalGroupId',
  // Replication request builders and the `not_leader` hint extractor.
  'buildReplicaListRequest', 'buildLeaderTransferRequest',
  'extractNotLeaderHint',
];

const consts = CONSTS.map((n) => cutConst(source, n)).join('\n');
const body = NAMES.map((n) => cut(source, n)).join('\n');
// eslint-disable-next-line no-new-func
const helpers = new Function(`${consts}\n${body}\nreturn { ${NAMES.join(', ')}, NO_CAPABILITIES };`)();

// ---------------------------------------------------------------------------
// requireInstanceId (W9, SUM/tentabus/PLAN-APP-PLATFORM.md §3.1/§6.1) - the
// one guard every request builder below routes its instance id through.
// ---------------------------------------------------------------------------

// ---------------------------------------------------------------------------
// The broker's internal `tf-*` consumer groups, left out again client-side
// on top of the server hiding them.
// ---------------------------------------------------------------------------

// ---------------------------------------------------------------------------
// findTopicStats - M01/M03's join between a topic row and
// `BusStatsSnapshotWire.topics` (tor U task 3).
// ---------------------------------------------------------------------------

// ---------------------------------------------------------------------------
// buildFromOffsetsForNextPage - the per-partition cursor of the next page of
// a topic's unprocessed messages.
// ---------------------------------------------------------------------------

// ---------------------------------------------------------------------------
// unwrapCapabilities (P1-1) - `busCapabilitiesRequest` decodes to the
// ENVELOPE `tentaflow-protocol-wasm/src/lib.rs`'s `decode_bus_payload`
// builds for `BP::CapabilitiesResponse`: `{ variant: 'BusCapabilitiesResponse',
// capabilities: { canRead, canWrite, canAdmin, isSiteAdmin } }`. Reading
// that object flat (the P1-1 bug) always yields `undefined` for every
// field, so `canAdmin()`/`isSiteAdmin()` fail closed for EVERY session
// including a site admin, hiding "Nowy topik"/edit/delete/moving leadership
// everywhere at once.
// ---------------------------------------------------------------------------

test('unwrapCapabilities fails closed to NO_CAPABILITIES for null/undefined/garbage', () => {
  assert.deepEqual(helpers.unwrapCapabilities(null), helpers.NO_CAPABILITIES);
  assert.deepEqual(helpers.unwrapCapabilities(undefined), helpers.NO_CAPABILITIES);
  assert.deepEqual(helpers.unwrapCapabilities({}), helpers.NO_CAPABILITIES);
  assert.deepEqual(helpers.unwrapCapabilities({ variant: 'BusCapabilitiesResponse' }), helpers.NO_CAPABILITIES);
});

// ---------------------------------------------------------------------------
// Server error code mapping (dispatch/bus.rs::map_bus_error's "bus.<code>"
// convention) - every code this test exercises must have a translation in
// ALL FIVE locales, guarding the same "raw i18n key leaked to the user"
// regression `services.row-lifecycle.test.js` guards for its own module.
// ---------------------------------------------------------------------------

function makeTranslate(dict) {
  return (path) => {
    const [, key] = path.split('.'); // 'errors.<code>'
    const value = dict?.tentabus?.errors?.[key];
    return value === undefined ? `tentabus.${path}` : value;
  };
}

const ERROR_CODES = [
  'not_initialized', 'db_error', 'fjall_error', 'codec_error', 'io_error', 'engine_error',
  'invalid_topic_name', 'invalid_topic_config', 'corrupt_topic_row', 'topic_already_exists', 'topic_created_again',
  'topic_not_found', 'group_not_found', 'permission_denied', 'quota_exceeded',
  'quota_request_too_large', 'max_topics_exceeded', 'max_partitions_exceeded',
  'max_bytes_total_exceeded', 'throttled',
  'payload_too_large', 'dedup_key_required', 'producer_fenced', 'environment_mismatch',
  'invalid_argument', 'invalid_field', 'not_subscribed', 'offset_regression',
  'offset_out_of_range', 'offset_reset_mode_unsupported', 'group_paused',
  'dlq_of_dlq_not_allowed', 'dlq_record_handled', 'dlq_retry_deduplicated',
  'dlq_retry_source_not_leader', 'dlq_retry_requarantine_failed', 'partition_poisoned', 'partial_publish',
  'blocking_task_failed', 'max_groups_exceeded',
  'key_needs_topic_wide_rule', 'subject_is_addon', 'subject_not_found', 'org_mismatch',
  // What a data-hiding rule or its preview can be refused with.
  'record_not_found', 'partition_out_of_range', 'field_not_allowed', 'required_field_missing', 'field_policy_payload_malformed', 'field_policy_changed', 'field_hash_key_not_found', 'field_hash_key_changed',
  // The hash key can be made or rotated on an operator node only, and not before it has reached this one.
  'operator_node_required', 'hash_key_not_synced',
  // "Uzupełnij kopie" only adds copies, to the row it was planned at, and only once it is audited;
  // one at a time, agreed to by enough of the copies there now.
  'replica_plan_stale', 'replica_removal_unsupported', 'replica_audit_failed', 'replica_add_too_many',
  'replica_add_copies_not_ready', 'replica_add_node_outdated', 'replica_add_node_outdated_hint', 'replica_add_unconfirmed',
  // A node without a mesh holds one copy; the guarantee of a dead-letter topic is fixed.
  'replication_needs_mesh', 'dlq_guarantee_fixed',
];

for (const [locName, dict] of [['pl', pl], ['en', en], ['de', de], ['es', es], ['fr', fr]]) {
  test(`mapBusErrorMessage translates every known bus.* code in ${locName}.json (no raw key leaks)`, () => {
    const translate = makeTranslate(dict);
    for (const code of ERROR_CODES) {
      const mapped = helpers.mapBusErrorMessage(`bus.${code}: some server detail`, translate);
      assert.notEqual(mapped, `tentabus.errors.${code}`, `${locName} is missing errors.${code}`);
      assert.ok(mapped.length > 0);
    }
  });
}

test('a change of copies stopped by an older node names that node', () => {
  const text = helpers.mapBusErrorMessage(
    "protocol error Conflict: bus.replica_add_node_outdated: 'n2' holds a copy of 'orders'/0 and runs a version that cannot take part in changing the copies; upgrade it first",
    (path, vars) => (path.endsWith('_hint') ? `Starsza wersja: ${vars.node}.` : makeTranslate(pl)(path)),
    (id) => `Serwer ${id}`,
  );
  assert.equal(text, `${pl.tentabus.errors.replica_add_node_outdated} Starsza wersja: Serwer n2.`);
});

test('a topic refused before replication on this node started says why and what to do', () => {
  // Regression (TB-08): a node whose mesh did not start said only "Partycja jest tymczasowo niedostępna."
  const translate = makeTranslate(pl);
  const text = helpers.mapBusErrorMessage(
    'protocol error NotAvailable: bus.partition_unavailable: replication on this node has not started yet; create the topic again once it runs',
    translate,
  );
  assert.equal(text, pl.tentabus.errors.replication_not_started);
  assert.match(text, /nie połączył się z pozostałymi węzłami/);
  assert.equal(
    helpers.mapBusErrorMessage("protocol error NotAvailable: bus.partition_unavailable: no partition assignment for 'orders'/0", translate),
    pl.tentabus.errors.partition_unavailable,
  );
});

// ---------------------------------------------------------------------------
// M2 (PLAN-M2.md §1f) - M06 replication/failover request builders
// ---------------------------------------------------------------------------

// ---------------------------------------------------------------------------
// extractNotLeaderHint - best-effort leader-node extraction from a
// `bus.not_leader` server message
// ---------------------------------------------------------------------------

// ---------------------------------------------------------------------------
// mapBusErrorMessage - M2's not_leader hint appended when both the code
// resolves AND a hint node id is extractable
// ---------------------------------------------------------------------------

// ---------------------------------------------------------------------------
// resolveInstanceGate - the Playwright critic pass (05.09.2026) opened
// `?instance=<id of an uninstalled instance>` from a stale sidebar entry and
// was shown ANOTHER instance's data under that URL. The gate is async and
// closes over `fetchTentaBusInstances`, so it is cut out and evaluated with
// that one dependency injected, rather than through the shared `helpers`
// bundle above.
// ---------------------------------------------------------------------------

function makeGate(instances) {
  // eslint-disable-next-line no-new-func
  return new Function(
    'fetchTentaBusInstances',
    // `cut` matches on `function <name>(`, so the `async` keyword in front of
    // the real declaration is left behind - put it back, or the extracted
    // body's `await` is a SyntaxError.
    `async ${cut(source, 'resolveInstanceGate')}\nreturn resolveInstanceGate;`,
  )(async () => instances);
}

const INST_TEST = { addonId: 'tentabus-1111aaaa', title: 'test', enabled: true };
const INST_PROD = { addonId: 'tentabus-2222bbbb', title: 'prod', enabled: true };

test('resolveInstanceGate refuses an unknown ?instance= even when exactly one instance is enabled', async () => {
  const gate = await makeGate([INST_PROD])('tentabus-1111aaaa');
  assert.equal(gate.target, null, 'must not fall through to the single-enabled shortcut');
  assert.equal(gate.unknownRequestedId, 'tentabus-1111aaaa');
});

test('resolveInstanceGate refuses an unknown ?instance= with several enabled instances', async () => {
  const gate = await makeGate([INST_TEST, INST_PROD])('tentabus-9999ffff');
  assert.equal(gate.target, null);
  assert.equal(gate.unknownRequestedId, 'tentabus-9999ffff');
});

// A source scan, not a behaviour test, because the gate is spread across six
// render sites and a wrong one is invisible until someone with exactly the
// wrong session opens exactly that panel.
//
// `dispatch/bus.rs` no longer has a separate site-admin tier: all eleven former
// admin variants sit on the plain `UserSession` dispatch and each opens with
// `gate_admin` (`bus.admin` in the instance matrix AND the `org.admin` role),
// which is precisely what `capabilities_v1` folds into `can_admin`. Gating any
// control on `isSiteAdmin` instead hides working controls from the delegated
// org operator the double lock exists for, and shows them to a site admin
// acting in an org where `gate_admin` refuses.
test('no control in tentabus.js is gated on isSiteAdmin', () => {
  const code = source
    .split('\n')
    .filter((line) => !line.trimStart().startsWith('//'))
    .join('\n');
  const calls = code.match(/isSiteAdmin\s*\(/g) || [];
  assert.deepEqual(
    calls,
    [],
    'every admin control must gate on canAdmin() - the site-admin dispatch tier is gone',
  );
});

// ---------------------------------------------------------------------------
// loadTopicHiding - the shell's loader of a topic's rules. Only the newest
// answer for the open topic of the open instance may land: a slow answer for
// an earlier call, or for a topic left in the meantime, must not paint over it.
// ---------------------------------------------------------------------------

const KEY_INFO = { exists: true, keyVersion: 3, createdAtMs: 1, rotatedAtMs: 2, hashingRules: 3, hashingTopics: 2, hashingInstances: 1 };

function makeKeyWindow(world) {
  // eslint-disable-next-line no-new-func
  return new Function('world', `
    const { state, requireInstanceId, describeBusError, renderPanel, canAdmin, capabilityOrgName, busCall, T, openHashKeyRotate, rotatedNotice, loadTopicHiding } = world;
    async ${cut(source, 'openHashKeyWindow')}
    return openHashKeyWindow;`)(world);
}

function keyWorld({ info = KEY_INFO, infoError = null, admin = true } = {}) {
  const calls = { opened: [], loaded: 0, painted: 0, rotated: [] };
  const world = {
    state: { instanceId: 'tentabus-a1b2c3d4', view: { name: 'wizyty' }, capabilities: { orgName: 'Przychodnia Zdrowie' }, detailNotice: null },
    requireInstanceId: (id) => id,
    describeBusError: (e) => `błąd: ${e.message}`,
    renderPanel: () => { calls.painted += 1; },
    canAdmin: () => admin,
    capabilityOrgName: () => world.state.capabilities.orgName,
    busCall: async (kind, request) => {
      if (kind === 'busFieldHashKeyInfoRequest') {
        if (infoError) throw new Error(infoError);
        return { key: info };
      }
      calls.rotated.push({ kind, request });
      return { key: { ...KEY_INFO, keyVersion: request.expectedKeyVersion + 1 } };
    },
    T: (key) => key,
    openHashKeyRotate: (args) => { calls.opened.push(args); },
    rotatedNotice: ({ key, orgName }) => ({ title: `rotated ${key.keyVersion}`, text: orgName }),
    loadTopicHiding: async () => { calls.loaded += 1; },
  };
  return { world, calls };
}

test('"Zmień klucz haszowania": somebody rotating first reloads the section; nobody but the instance administrator gets a window', async () => {
  const { world, calls } = keyWorld();
  await makeKeyWindow(world)('wizyty');
  const [args] = calls.opened;
  assert.equal(args.describeError(new Error('protocol error Conflict: bus.field_hash_key_changed: organization')), 'błąd: protocol error Conflict: bus.field_hash_key_changed: organization');
  assert.equal(calls.loaded, 1, 'a refusal because the key changed shows the key as it is now');
  args.describeError(new Error('bus.permission_denied'));
  assert.equal(calls.loaded, 1, 'any other refusal changes nothing');

  const notAdmin = keyWorld({ admin: false });
  await makeKeyWindow(notAdmin.world)('wizyty');
  assert.deepEqual(notAdmin.calls.opened, []);

  const left = keyWorld();
  left.world.state.view = { name: 'inny' };
  await makeKeyWindow(left.world)('wizyty');
  assert.deepEqual(left.calls.opened, [], 'a page that is no longer open gets no window');
});
