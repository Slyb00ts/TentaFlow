// =============================================================================
// File: protocol/organizations-wire.test.js
// Description: The requests of the page "Organizacje" through the REAL glue
//       (www/js/protocol/wasm_glue*): each one is a message the protocol knows,
//       and a deletion names the organization by its id.
// =============================================================================

import { test } from 'node:test';
import assert from 'node:assert/strict';
import { existsSync, readFileSync } from 'node:fs';

const artifact = new URL('./wasm_glue_bg.wasm', import.meta.url);
// Built by `tentaflow-core`; CI builds it before `npm test`, so a missing file there is a failure and not a skipped test.
if (!existsSync(artifact) && process.env.CI) {
  throw new Error('wasm_glue_bg.wasm is absent in CI: build tentaflow-core before `npm test`');
}
const skip = existsSync(artifact) ? false : 'wasm_glue_bg.wasm is absent - build tentaflow-core once to generate the glue';
const wasm = skip ? null : await import('./wasm_glue.js');
let codec;
if (!skip) {
  await wasm.default({ module_or_path: readFileSync(artifact) });
  codec = await import('./codec.js');
  await codec.codecReady;
}

/** What the server reads of a request, as the decoder of the page shows it. */
function sent(kind, payload) {
  const envelope = wasm.decodeEnvelope(codec.encode[kind](7, payload, 1));
  try {
    return wasm.decodeMessageBody(envelope.body);
  } finally {
    envelope.free();
  }
}

test('every request of the page is a message the protocol knows', { skip }, () => {
  assert.deepEqual(sent('iamOrganizationsOverviewRequest', {}), { _variant: 'IamBody.ReqOrganizationsOverview' });
  assert.deepEqual(sent('iamCreateOrganizationRequest', { name: 'Szpital' }), { _variant: 'IamBody.ReqCreateOrganization', name: 'Szpital' });
  assert.deepEqual(sent('iamOrganizationDeletionPreviewRequest', { orgId: 'org-2' }), { _variant: 'IamBody.ReqOrganizationDeletionPreview', orgId: 'org-2' });
  assert.deepEqual(
    sent('iamDeleteOrganizationRequest', { orgId: 'org-2', confirmName: 'Szpital' }),
    { _variant: 'IamBody.ReqDeleteOrganization', orgId: 'org-2', confirmName: 'Szpital' },
  );
  assert.deepEqual(sent('iamOrganizationDeletionProgressRequest', { orgId: 'org-2' }), { _variant: 'IamBody.ReqOrganizationDeletionProgress', orgId: 'org-2' });
  assert.deepEqual(
    sent('iamConfirmDatabaseClearedRequest', { orgId: 'org-2', targetId: 'db1' }),
    { _variant: 'IamBody.ReqConfirmDatabaseCleared', orgId: 'org-2', targetId: 'db1' },
  );
  assert.deepEqual(sent('iamOrganizationMembersRequest', { orgId: 'org-2' }), { _variant: 'IamBody.ReqOrganizationMembers', orgId: 'org-2' });
  assert.deepEqual(
    sent('iamSetOrganizationMemberRequest', { orgId: 'org-2', userId: 'u7', role: 'org_viewer' }),
    { _variant: 'IamBody.ReqSetOrganizationMember', orgId: 'org-2', userId: 'u7', role: 'org_viewer' },
  );
  assert.deepEqual(
    sent('iamRemoveOrganizationMemberRequest', { orgId: 'org-2', userId: 'u7' }),
    { _variant: 'IamBody.ReqRemoveOrganizationMember', orgId: 'org-2', userId: 'u7' },
  );
});
