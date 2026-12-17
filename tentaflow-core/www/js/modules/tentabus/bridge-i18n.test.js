// =============================================================================
// File: modules/tentabus/bridge-i18n.test.js
// Description: The `tentabus_bridges` namespace: every word of the Kafka
// screens and of the read position has text in all five locales.
// =============================================================================

import './_test-setup.js';
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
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
const texts = Object.fromEntries(LOCALES.map((l) => [l, flatten(load(l))]));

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

test('a journal refusal and a journal content action are worded, not passed through', () => {
  assert.equal(M.bridgeErrorCode('bus.log_topic_denied: no right'), 'log_topic_denied');
  const need = [M.bridgeErrorKey('log_topic_denied'), 'errors.log_key_unavailable', 'errors.invalid.full_content_topic_mismatch', 'errors.invalid.table_reserved', 'journal_key.previous_topic', 'journal_val.metadata', 'journal_val.content_masked'];
  // A journal table under a name of the traffic statistics: the server names the field and the code.
  // The whole refusal of the server (`journal::check_table_name`): the list in the middle is not the code.
  const reserved = M.bridgeErrorText("bus.bridge_invalid: table: 'traffic_minute' is a name of the traffic statistics (traffic_minute, traffic_hour, traffic_stats_minute, traffic_stats_hour, schema_version and names that start with them and '_'): choose another name for the table of the journal (table_reserved)");
  assert.equal(reserved, texts.pl.get('errors.invalid.table_reserved'));
  assert.ok(M.JOURNAL_ACTIONS.has('full_content_confirmed'));
  for (const code of ['log_environment_mismatch', 'log_node_unsupported', 'log_audit_failed', 'log_rights_mismatch']) {
    assert.equal(M.bridgeErrorCode(`bus.${code}: detail`), code);
    need.push(M.bridgeErrorKey(code));
  }
  for (const lang of LOCALES) assert.deepEqual(need.filter((k) => !texts[lang].has(k)), [], lang);
});
