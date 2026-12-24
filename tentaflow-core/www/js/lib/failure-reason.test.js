// ===== File: lib/failure-reason.test.js - a failed call of an external service in the reader's words =====

import '../modules/tentabus/_test-setup.js';
import test from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';

const { failureReason, serviceStop } = await import('/js/lib/failure-reason.js');

const OTHER = 'Wywołanie usługi zewnętrznej się nie udało.';

test('every reason the server gives for an external service has a sentence', () => {
  const root = new URL('../../../src/', import.meta.url);
  const source = ['external_services/mod.rs', 'external_services/waits.rs', 'external_services/client.rs', 'external_services/soap.rs', 'flow_engine/node_adapters/external_service.rs']
    .map((name) => readFileSync(new URL(name, root), 'utf8')).join('\n');
  const codes = new Set([
    ...source.matchAll(/external_service\.([a-z_]+): /g),
    ...source.matchAll(/\breason\(\s*"([a-z_]+)"/g),
    ...source.matchAll(/\bcode: "([a-z_]+)"\.into\(\)/g),
    ...source.matchAll(/\b(?:refused|failed)\(\s*"([a-z_]+)"/g),
    ...source.matchAll(/=> "(soap_[a-z]+)",/g),
    ...source.matchAll(/Fault::\w+ => "([a-z_]+)",/g),
  ].map((found) => found[1]));
  assert.ok(codes.size > 20, [...codes].join(' '));
  for (const code of codes) assert.notEqual(serviceStop(`external_service.${code}: text`), OTHER, code);
});

test('the answer of the service is told by its number', () => {
  assert.match(serviceStop('node s: external_service.status_503: the service answered with an error (503)'), /błędem 503\.$/);
  assert.match(serviceStop('external_service.status_403: refused'), /odrzuciła logowanie/);
  assert.equal(serviceStop('external_service.new_one: a newer server'), OTHER);
  assert.equal(failureReason('model unavailable'), '');
});
