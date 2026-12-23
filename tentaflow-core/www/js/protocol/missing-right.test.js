import { test } from 'node:test';
import assert from 'node:assert/strict';
import { inWords } from './missing-right.js';

const t = (key, args) => (args ? `${key}(${args.name})` : key);
const refusal = (code, params) => Object.assign(new Error('protocol error 3'), { reason: { code, params } });

test('a missing right is named in the words of the page, any other error stays as it is', () => {
  assert.equal(inWords(refusal('no_right_to_model', { model: 'bielik' }), t).message, 'no_right.model(bielik)');
  assert.equal(inWords(refusal('no_right_to_flow', { flow: '*' }), t).message, 'no_right.every_flow');
  assert.equal(inWords(refusal('last_administrator', {}), t).message, 'ready_roles.refused.last_administrator');
  assert.equal(inWords(refusal('role', {}), t).message, 'protocol error 3');
  assert.equal(inWords(new Error('gone'), t).message, 'gone');
});
