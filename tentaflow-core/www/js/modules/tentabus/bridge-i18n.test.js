// =============================================================================
// File: modules/tentabus/bridge-i18n.test.js
// Description: The `tentabus_bridges` namespace: the same keys and
// placeholders in all five locales, no em dash, every key the bridge screens
// ask for exists in Polish, and every refusal code and state word has text.
// =============================================================================

import './_test-setup.js';
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync, readdirSync } from 'node:fs';
import { fileURLToPath } from 'node:url';
import { dirname, resolve } from 'node:path';

const M = await import('./bridge-model.js');
const here = dirname(fileURLToPath(import.meta.url));
const I18N = resolve(here, '..', '..', '..', 'i18n');
const LOCALES = ['pl', 'en', 'de', 'fr', 'es'];
const NS = 'tentabus_bridges';

const load = (lang) => JSON.parse(readFileSync(resolve(I18N, `${lang}.json`), 'utf8'))[NS];
const flatten = (node, prefix = '', out = new Map()) => {
  for (const [k, v] of Object.entries(node)) {
    if (v && typeof v === 'object') flatten(v, `${prefix}${k}.`, out);
    else out.set(`${prefix}${k}`, String(v));
  }
  return out;
};
const placeholders = (text) => [...text.matchAll(/\{(\w+)(?:\|[^}]*)?\}/g)].map((m) => m[1]).sort().join(',');
const texts = Object.fromEntries(LOCALES.map((l) => [l, flatten(load(l))]));

test('every locale has the same keys and the same placeholders', () => {
  const pl = texts.pl;
  for (const lang of LOCALES.slice(1)) {
    assert.deepEqual([...texts[lang].keys()].sort(), [...pl.keys()].sort(), `${lang} keys differ from pl`);
    for (const [key, text] of pl) assert.equal(placeholders(texts[lang].get(key)), placeholders(text), `${lang}: ${key}`);
  }
});

test('no text uses an em dash or is empty', () => {
  for (const lang of LOCALES) {
    for (const [key, text] of texts[lang]) {
      assert.ok(text.trim() !== '', `${lang}: ${key} is empty`);
      assert.ok(!text.includes('—'), `${lang}: ${key} has an em dash`);
    }
  }
});

test('Polish plural forms are given three ways', () => {
  for (const [key, text] of texts.pl) {
    for (const m of text.matchAll(/\{n\|([^}]*)\}/g)) assert.equal(m[1].split('|').length, 3, `pl: ${key}`);
  }
});

test('every literal key the bridge screens ask for exists', () => {
  const files = [...readdirSync(here).filter((f) => /^bridge.*\.js$/.test(f) && !f.endsWith('.test.js')), 'overview.js', 'consumers.js', 'consumer-detail.js', 'topic-access.js', '../access-keys.js'];
  const missing = [];
  for (const file of files) {
    const source = readFileSync(resolve(here, file), 'utf8');
    for (const m of source.matchAll(/\bTBB?\(\s*'([a-z0-9_.]+)'/g)) if (!texts.pl.has(m[1])) missing.push(`${file}: ${m[1]}`);
    for (const m of source.matchAll(/\bTBB?\(\s*\w[^'`]*\?\s*'([a-z0-9_.]+)'\s*:\s*'([a-z0-9_.]+)'/g)) for (const k of [m[1], m[2]]) if (!texts.pl.has(k)) missing.push(`${file}: ${k}`);
  }
  assert.deepEqual(missing, []);
});

test('every refusal code, state, journal action and test word has text', () => {
  const need = [];
  for (const code of M.BRIDGE_ERROR_CODES) need.push(M.bridgeErrorKey(code));
  for (const s of ['running', 'idle', 'reconnecting', 'access_refused', 'key_disabled', 'key_missing', 'paused_by_admin', 'bridge_disabled', 'environment_mismatch', 'config_invalid', 'driver_unavailable', 'waiting_for_replication', 'no_report', 'unknown']) need.push(`state.${s}`);
  for (const r of ['lacks_bridge_support', 'not_answering', 'unchecked', 'membership_unknown', 'unknown']) need.push(`blocker.${r}`);
  for (const a of [...M.JOURNAL_ACTIONS, 'other']) need.push(`journal.${a}`);
  for (const k of M.JOURNAL_FACT_KEYS) need.push(`journal_key.${k}`);
  need.push('route.from_newest', 'journal_key.count_changes', 'journal_key.count_lost', 'state.starting', 'integ.consumers.stop_bridge_paused', 'integ.consumers.stop_key_disabled', 'route.remove_impact_consumer', 'delete.impact_consumers');
  for (const w of ['schema_violation', 'schema_check_too_complex', 'payload_too_large', 'invalid_json', 'field_policy', 'dedup_key_required', 'mapping']) need.push(`dlq_origin.why.${w}`);
  for (const v of ['yes', 'no', 'none', 'in', 'out', 'both', 'ok', 'skipped']) need.push(`journal_val.${v}`);
  for (const s of ['password', 'client_key_pem', 'client_key_password', 'sasl_password', 'other']) need.push(`secret.name_${s}`);
  for (const c of [...M.DETAIL_CODES, 'other']) need.push(`detail_code.${c}`);
  for (const c of ['ok', 'skipped', 'config_invalid', 'driver_unavailable', 'address_unresolved', 'address_not_allowed', 'tls_invalid', 'auth_refused', 'connect_failed', 'unknown']) need.push(`test.msg.${c}`);
  for (const s of [...M.TEST_STEPS, 'other']) need.push(`test.step.${s}`, `test.ok.${s}`);
  for (const h of ['fix_configuration', 'driver_unavailable', 'fix_hosts', 'check_address', 'check_certificates', 'check_login', 'check_server']) need.push(`test.hint.${h}`);
  for (const e of [...M.KNOWN_ERRORS, 'other']) need.push(`last_error.${e}`);
  for (const k of ['mqtt', 'kafka', 'amqp']) need.push(`kind.${k}_blurb`);
  for (const f of ['all', 'problems', 'paused']) need.push(`list.filter_${f}`);
  for (const d of ['out', 'in', 'both']) need.push(`direction.${d}`, `route.dir_${d}`, `route.dir_${d}_desc`);
  for (const [group, values] of [['route.out', M.CONFIRM_OUT], ['route.in', M.CONFIRM_IN], ['route.reject', M.REJECT_MODES]]) for (const v of values) need.push(`${group}.${v}`, `${group}.${v}_desc`, `${group}.label`);
  for (const v of M.MQTT_VERSIONS) need.push(`form.version_${v}`);
  for (const v of M.SECURITY_MODES) need.push(`form.security_${v}`, `form.security_${v}_desc`);
  for (const v of Object.values(M.LOGIN_MODES).flat()) need.push(`form.login_${v}`, `form.login_${v}_desc`);
  for (const v of M.RETAIN_MODES) need.push(`route.retain_opt.${v}`);
  for (const v of M.RETAINED_MODES) need.push(`route.retained_opt.${v}`);
  for (const v of M.HEADER_MODES) need.push(`route.headers_opt.${v}`);
  for (const [, field] of [...Object.values(M.ADVANCED_ENDPOINT).flat(), ...M.LIMIT_KEYS]) need.push(`form.adv.${field}`, `form.adv.${field}_hint`);
  for (const o of ['out', 'in']) for (const k of ['none', 'once', 'exact', 'stored']) if (o === 'out' ? k !== 'stored' : k === 'stored' || k === 'none') need.push(`confirm.${o}.${k}`);
  for (const s of ['kind', 'connection', 'routes', 'access', 'summary']) need.push(`wizard.${s}_title`, `wizard.${s}_sub`, `wizard.step_${s}`);
  need.push('wizard.step_created', 'wizard.name_invalid', 'wizard.name_taken');
  for (const s of ['state', 'connection', 'routes', 'access', 'dlq', 'log', 'advanced']) need.push(`detail.section.${s}`);
  for (const a of ['refused', 'key_disabled', 'key_missing', 'reconnecting', 'config_invalid', 'driver', 'environment', 'replication', 'admin', 'disabled', 'secret_missing', 'stale']) need.push(`attention.${a}_title`, `attention.${a}_text`);
  for (const a of ['refused', 'reconnecting']) need.push(`attention.${a}_text_now`);
  for (const k of ['paused', 'enabled', 'connection', 'password', 'certificate', 'route_added', 'route_changed', 'route_removed', 'key_disabled', 'key_enabled', 'deleted', 'partial']) need.push(`notice.${k}`, `notice.${k}_text`);
  need.push('notice.connection_cleared', 'notice.consumers_removed');
  for (const k of ['route_out', 'route_in', 'connection', 'certificate', 'client_key_pem', 'password', 'client_key_password']) need.push(`partial.what.${k}`);
  for (const k of ['host_empty', 'host_invalid', 'port_invalid', 'username_empty', 'password_empty', 'pin_invalid', 'range']) need.push(`form.err.${k}`);
  for (const k of ['topic_empty', 'topic_reserved', 'topic_unknown', 'place_empty', 'place_invalid', 'filters_empty', 'filters_too_many', 'filters_shared', 'filters_invalid', 'headerList_empty', 'contentFixed_empty', 'hopsMax_range']) need.push(`route.err.${k}`);
  for (const k of ['topic', 'place', 'filters', 'headerList', 'contentFixed', 'hopsMax', 'loop']) need.push(`route.lacks.${k}`);
  for (const k of ['host', 'port', 'username', 'password', 'login', 'cert', 'clientKey', 'pin', 'other', 'plain']) need.push(`connection.lacks.${k}`);
  for (const k of ['file_empty', 'file_encrypted', 'file_not_a_key', 'file_not_a_certificate', 'file_is_a_key']) need.push(`form.${k}`);
  for (const k of ['tls', 'mapping', 'driver', 'other']) need.push(`test.config_section.${k}`);
  for (const k of ['ok', 'err', 'skip']) need.push(`test.result_${k}`);
  for (const k of ['in_qos2_unsupported', 'route_id_required']) need.push(`errors.invalid.${k}`);
  for (const k of [1, 2, 3]) need.push(`denied.step${k}_label`, `denied.step${k}_value`, `denied.step${k}_hint`);
  for (const k of ['out', 'in', 'access']) need.push(`empty.${k}_label`, `empty.${k}_value`, `empty.${k}_hint`);
  for (const lang of LOCALES) assert.deepEqual(need.filter((k) => !texts[lang].has(k)), [], lang);
});

test('every word the RabbitMQ screens ask for has text, and the new refusals are known errors', () => {
  const need = [];
  for (const k of ['host_hint_amqp', 'vhost', 'vhost_hint', 'err.host_invalid_amqp', 'err.vhost_invalid']) need.push(`form.${k}`);
  for (const k of ['exchange', 'exchange_hint', 'routing_key', 'routing_key_hint', 'mandatory', 'mandatory_desc', 'queue', 'queue_hint', 'create_queue', 'create_queue_desc', 'queue_type', 'queue_type_hint', 'prefetch', 'prefetch_hint', 'default_exchange']) need.push(`route.${k}`);
  for (const t of M.QUEUE_TYPES) need.push(`route.queue_type_opt.${t}`);
  for (const k of ['name_invalid', 'routing_key_empty', 'queue_empty', 'queue_reserved', 'queue_duplicate', 'prefetch_range']) need.push(`route.err.${k}`);
  for (const k of ['queue', 'routingKey', 'prefetch']) need.push(`route.lacks.${k}`);
  for (const code of ['exchange_not_found', 'queue_not_found', 'declare_mismatch', 'vhost_not_allowed', 'queue_locked', 'broker_blocked']) {
    assert.ok(M.KNOWN_ERRORS.has(code), code);
    need.push(`last_error.${code}`);
  }
  for (const k of ['key', 'key_hint_amqp', 'key_hint_mqtt', 'key_opt.record_amqp', 'key_opt.record_mqtt', 'key_opt.none', 'key_opt.cel', 'key_expr', 'key_expr_hint', 'err.keyExpr_empty', 'lacks.keyExpr']) need.push(`route.${k}`);
  need.push('wizard.probe', 'test.ok.places_none', 'test.ok.places_create', 'test.step.places', 'test.ok.places', 'test.msg.place_missing', 'test.msg.place_refused', 'test.hint.check_places');
  for (const lang of LOCALES) assert.deepEqual(need.filter((k) => !texts[lang].has(k)), [], lang);
});

test('every error key a route field can produce has text', () => {
  const fields = [['exchange', 'invalid'], ['routingKey', 'invalid'], ['routingKey', 'empty'], ['queue', 'empty'], ['queue', 'invalid'], ['queue', 'reserved'], ['queue', 'duplicate'], ['prefetch', 'range']];
  for (const [field, code] of fields) assert.ok(texts.pl.has(`route.err.${M.routeErrorKey(field, code)}`), `${field} ${code}`);
});

test('every word of the host list, the TLS version, the route destination, added headers and the new codes has text in all locales', () => {
  const need = [];
  for (const k of ['extra_host', 'extra_host_hint', 'hosts_add', 'hosts_lead', 'hosts_remove', 'hosts_remove_short', 'err.extra_host_empty', 'err.extra_host_invalid', 'err.extra_host_invalid_amqp', 'min_version', 'min_version_hint', 'min_version_opt.default', 'min_version_opt.1_2', 'min_version_opt.1_3']) need.push(`form.${k}`);
  need.push('connection.lacks.extraHosts', 'connection.row_addresses', 'connection.row_addresses_hint');
  for (const k of ['destination', 'destination_hint_mqtt', 'destination_hint_amqp', 'extra_headers', 'extra_headers_hint_mqtt', 'extra_headers_hint_amqp', 'include_provenance', 'include_provenance_hint', 'err.extraHeaders_format', 'err.extraHeaders_reserved', 'err.extraHeaders_duplicate', 'lacks.extraHeaders', 'by_destination', 'extra_destination', 'extra_headers_line', 'extra_provenance', 'enable_resumes']) need.push(`route.${k}`);
  need.push('delete.impact_queues', 'test.route_named', 'test.hint.check_rights', 'test.msg.queue_locked', 'wizard.route_pending');
  for (const lang of LOCALES) assert.deepEqual(need.filter((k) => !texts[lang].has(k)), [], lang);
  for (const code of ['queue_locked']) assert.ok(M.KNOWN_ERRORS.has(code), code);
});

test('the AMQP key hint says the message id comes from the publisher and that no id means no key, in every locale', () => {
  for (const lang of LOCALES) assert.doesNotMatch(texts[lang].get('route.key_hint_amqp'), /nadany w RabbitMQ|assigned in RabbitMQ|vergebene|asignado en RabbitMQ|attribué dans RabbitMQ/, lang);
  assert.match(texts.pl.get('route.key_hint_amqp'), /ustawiony przez nadawcę/);
  assert.match(texts.pl.get('route.key_hint_amqp'), /bez identyfikatora nie dostaje klucza/);
  assert.match(texts.en.get('route.key_hint_amqp'), /no key|gets no key/);
});

test('every word of the Kafka screens and the read position has text in all locales', () => {
  const need = [];
  for (const k of ['cursor_unreachable', 'cursor_unavailable', 'cursor_failed', 'cursor_conflict', 'cursor_access_refused']) need.push(M.bridgeErrorKey(`bridge_${k}`));
  for (const c of ['clock_skew', 'topic_required', 'partition_not_found', 'invalid_topic_name', 'cursor_lost', 'cursor_read', 'cursor_write', 'source_gap', 'source_reset', 'epoch_regressed', 'stream_id_collision']) {
    assert.ok(M.KNOWN_ERRORS.has(c), c);
    need.push(`last_error.${c}`);
  }
  for (const c of M.COMPRESSIONS) need.push(`form.compression_opt.${c}`);
  need.push('state.routes_deduplicated', 'state.routes_fenced', 'test.hint.check_places_kafka', 'test.hint.check_rights_kafka', 'route.key_opt.record_key_kafka', 'route.key_opt.record_out_kafka', 'journal.cursor_reset', 'journal_val.earliest', 'journal_val.latest', 'journal_val.timestamp', 'delete.cursor_kafka', 'cursor.title', 'cursor.move', 'cursor.none_routes', 'cursor.none_mqtt', 'cursor.none_amqp');
  for (const lang of LOCALES) assert.deepEqual(need.filter((k) => !texts[lang].has(k)), [], lang);
});
