import { window } from '../sdk-runtime/_dom-test-harness.js';
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { inWords } from './missing-right.js';

const t = (key, args) => (args ? `${key}(${args.name ?? args.place})` : key);
const refusal = (code, params) => Object.assign(new Error('protocol error 3'), { reason: { code, params } });

test('a missing right is named in the words of the page, any other error stays as it is', () => {
  assert.equal(inWords(refusal('no_right_to_model', { model: 'bielik' }), t).message, 'no_right.model(bielik)');
  assert.equal(inWords(refusal('no_right_to_flow', { flow: '*' }), t).message, 'no_right.every_flow');
  assert.equal(inWords(refusal('last_administrator', {}), t).message, 'ready_roles.refused.last_administrator');
  assert.equal(inWords(refusal('role', {}), t).message, 'protocol error 3');
  assert.equal(inWords(new Error('gone'), t).message, 'gone');
});

test('a refusal says what the person may not do and where, never the name of the operation', () => {
  const said = (request, code = 'no_right') => inWords(refusal(code, {}), t, request).message;
  assert.equal(said('serviceListRequest'), 'no_right.see(nav.services)');
  assert.equal(said('serviceControlRequest'), 'no_right.do(nav.services)');
  assert.equal(said('processUserTaskCompleteRequest'), 'no_right.do(bpmn.my_work)');
  assert.equal(said('somethingNewRequest'), 'no_right.anything');
  assert.equal(said('projectStudioMembersSetRequest', 'ask_owner'), 'no_right.ask_owner(apps.projekty.name)');
  assert.equal(said('processInstanceCancelRequest', 'process_starter_only'), 'no_right.process_starter_only');
  assert.equal(said('processUserTaskCompleteRequest', 'process_task_not_open'), 'no_right.process_task_not_open');
  assert.equal(said('processTaskListRequest', 'not_in_organization'), 'no_right.not_in_organization');
});

test('the screens with their own words for errors show the sentence of a refusal', async () => {
  for (const name of ['MutationObserver', 'ResizeObserver', 'Document', 'CSS']) globalThis[name] ??= window[name];
  const { problem } = await import('../modules/governance/widgets.js');
  const { explain, isClosed } = await import('../modules/s3/errors.js');
  const refused = () => inWords(Object.assign(refusal('no_right', {}), { code: 'PolicyDenied' }), () => 'Nie masz prawa.', 's3BucketListRequest');
  assert.equal(problem(refused()), 'Nie masz prawa.');
  assert.ok(isClosed(refused()), 'a page of the store takes it for a fault that may pass');
  assert.equal(explain(refused()).tech, 'Nie masz prawa.');
});
