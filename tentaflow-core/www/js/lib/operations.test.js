import { test } from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { aboutOperation } from './operations.js';

const read = (path) => readFileSync(new URL(path, import.meta.url), 'utf8');
const requests = [...new Set([...read('../protocol/codec.js').matchAll(/^ {2}([a-z]\w*Request)\s*[(:]/gm)].map(([, kind]) => kind))];

test('every request of the console has a place, and every language has a word for it', () => {
  assert.ok(requests.length > 1000, `only ${requests.length} requests were read`);
  assert.deepEqual(requests.filter((kind) => !aboutOperation(kind).place), []);
  const places = new Set(requests.map((kind) => aboutOperation(kind).place));
  for (const language of ['pl', 'en', 'de', 'es', 'fr']) {
    const locale = JSON.parse(read(`../../i18n/${language}.json`));
    const missing = [...places].filter((key) => typeof key.split('.').reduce((at, part) => at?.[part], locale) !== 'string');
    assert.deepEqual(missing, [], language);
  }
});

test('the console and the audit log name the same place and the same attempt', () => {
  assert.deepEqual(aboutOperation('serviceListRequest'), { place: 'nav.services', tried: 'view' });
  assert.deepEqual(aboutOperation('ServiceListRequest'), aboutOperation('serviceListRequest'));
  assert.deepEqual(aboutOperation('iamDeleteUserRequest'), { place: 'nav.users', tried: 'change' });
  assert.deepEqual(aboutOperation('processUserTaskCompleteRequest'), { place: 'bpmn.my_work', tried: null });
  assert.deepEqual(aboutOperation('somethingNewRequest'), { place: null, tried: null });
});
