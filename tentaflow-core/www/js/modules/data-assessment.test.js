// ============ File: data-assessment.test.js - A file must never carry a decision that is not about its content. ============

import '../sdk-runtime/_dom-test-harness.js';
import test from 'node:test';
import assert from 'node:assert/strict';

const { ApiBinary } = await import('../protocol/api-binary-shim.js');
const { assess } = await import('./data-assessment.js');

const me = { orgId: 'org', orgPermissions: ['compliance.catalog.read'] };
const files = [{ id: 'same', version: 'a' }, { id: 'edited', version: 'b' }, { id: 'new', version: 'c' }, { id: 'page', version: undefined }];
const asset = (nativeId, sourceVersion, status) => ({ nativeId, sourceVersion, status, assetId: `asset-${nativeId}`, versionId: 'v', removedAt: null });

test('only the decision about the content on screen is shown as a decision', async (context) => {
  const asked = [];
  let answer = { orgId: 'org', result: { Assets: { incomplete: false, rows: [
    asset('same', 'a', 'detected'), asset('edited', 'a', 'not_detected'), asset('page', 'x', 'partial'),
  ] } } };
  context.mock.method(ApiBinary, 'action', async (kind, payload) => { asked.push(payload); return answer; });
  const states = async () => Object.fromEntries([...(await assess(me, 'project_file', 'project', files)).byId].map(([id, { state }]) => [id, state]));

  assert.equal(await assess({ ...me, orgPermissions: [] }, 'project_file', 'project', files), null);
  assert.equal(asked.length, 0);

  assert.deepEqual(await states(), { same: 'detected', edited: 'outdated', new: 'absent', page: 'partial' });
  assert.deepEqual(asked, [{ orgId: 'org', action: 'SourceAssets',
    fields: { kind: 'project_file', namespaceId: 'project', nativeIds: ['same', 'edited', 'new', 'page'] } }]);

  answer = { ...answer, orgId: 'other' };
  assert.deepEqual(new Set(Object.values(await states())), new Set(['unknown']));
});
