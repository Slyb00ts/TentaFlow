// ===== File: protocol/s3-wire.test.js - the requests of "Magazyn danych" through the real wasm codec =====
//
// Every payload the console sends has to survive the schema encoder: a field
// name it does not know, or one the type lacks, is refused there and not by a
// screen. The answers are decoded generically, so one of them is enough to
// show what reaches a page: fields in camelCase, reasons with their own keys.

import { test } from 'node:test';
import assert from 'node:assert/strict';
import { existsSync, readFileSync } from 'node:fs';

const artifact = new URL('./wasm_glue_bg.wasm', import.meta.url);
const skip = existsSync(artifact) ? false : 'wasm_glue_bg.wasm is absent - build tentaflow-core once to generate the glue';
const wasm = skip ? null : await import('./wasm_glue.js');
let codec;
if (!skip) {
  await wasm.default({ module_or_path: readFileSync(artifact) });
  codec = await import('./codec.js');
  await codec.codecReady;
}

function sent(kind, payload) {
  const envelope = wasm.decodeEnvelope(codec.encode[kind](7, payload, 1));
  try {
    return wasm.decodeMessageBody(envelope.body);
  } finally {
    envelope.free();
  }
}

const instanceId = 's3-0a1b2c3d';
const inBucket = { instanceId, bucket: 'cmc-dicom' };
const file = { ...inBucket, key: 'eksport/ą b/<img src=x>.csv' };
const scope = { buckets: ['a'], prefixes: ['a/his/'], actions: ['read', 'write'], createBuckets: false, sourceIps: ['10.20.0.0/16'] };

const nodeSettings = {
  volumePath: '/srv/tentaflow-s3', bind: '0.0.0.0:9000', plainBind: null, region: 'us-east-1', tlsCertPath: null, tlsKeyPath: null, publicUrl: 'https://s3.example.org',
  durability: 'strict', accessLogRetentionDays: 30, accessLogArchiveDays: 365, enabled: true, indexDb: { instanceId: 'tentabus-00000001', orgId: 'org-1', bridgeId: 'b-1' },
};

const REQUESTS = {
  s3BucketListRequest: { instanceId },
  s3BucketDeleteRequest: { instanceId, name: 'a' },
  s3BucketQuotaSetRequest: { ...inBucket, limits: { bytes: 8 * 1024 ** 4, objects: null }, projectId: null },
  s3SpaceTemplateListRequest: { instanceId },
  s3SpaceCreateRequest: {
    instanceId,
    spec: { template: 'dicom', name: 'a', projectId: null, quotaBytes: 0, groupId: 'g1', ownerAccessKeyId: null, nodeId: 'n1', objectLock: true, defaultRetention: { mode: 'GOVERNANCE', days: null, years: 1 } },
  },
  s3BucketPolicySetRequest: { ...inBucket, policy: null, onlyIfUnreadable: true },
  s3BucketSecurityGetRequest: inBucket,
  s3BucketEventsGetRequest: inBucket,
  s3AclListRequest: inBucket,
  s3NodeStatusRequest: { instanceId },
  s3HostListRequest: { instanceId },
  s3HostSwitchRequest: { instanceId, on: false },
  s3NodeCheckRequest: { instanceId, settings: null },
  s3NodeSettingsSetRequest: { instanceId, settings: nodeSettings },
  s3InstanceOverviewRequest: { instanceId },
  s3CertificateGetRequest: { instanceId, nodeId: 'n1' },
  s3KeyListRequest: { instanceId },
  s3KeyCreateRequest: { instanceId, spec: { kind: 'service', name: 'etl', projectId: null, scope, expiresAtMs: 1830000000000 }, grants: [{ bucket: 'a', actions: ['read'] }] },
  s3KeyRotateRequest: { instanceId, accessKeyId: 'TFA', overlapSecs: 86400, revokeSessions: false, newExpiresAtMs: 0 },
  s3KeySetStatusRequest: { instanceId, accessKeyId: 'TFA', active: false },
  s3KeyDeleteRequest: { instanceId, accessKeyId: 'TFA' },
  s3KeyRightsRequest: { instanceId, accessKeyIds: ['TFA'] },
  s3ObjectListRequest: { ...inBucket, prefix: 'eksport/', view: 'latest', cursor: null, limit: 200 },
  s3ObjectVersionListRequest: { ...file, cursor: null, limit: 50 },
  s3ObjectHeadRequest: { ...file, versionId: null, sourceVersion: 'w1' },
  s3ObjectOpenableRequest: { bucketId: 'b-1', key: file.key, sourceVersions: ['w1', 'w2'] },
  s3ObjectPresignRequest: { ...file, operation: 'upload_part', versionId: null, uploadId: 'u1', partNumbers: [1, 2], contentType: null, downloadName: null, ttlSecs: 3600, origin: 'https://h:1', onlyNew: false, expectedEtag: 'e1' },
  s3ObjectDeleteRequest: { ...inBucket, keys: [file.key], permanent: false, expected: [{ key: file.key, versionId: 'v1', etag: 'e1' }] },
  s3ObjectRestoreRequest: { ...file, versionId: null },
  s3ObjectPurgeRequest: { ...file, versionIds: [], bypassGovernance: false, dryRun: false, confirm: 'x.csv', plan: 'p1' },
  s3ObjectPurgeStatusRequest: { ...file, work: 'w1' },
  s3ObjectRetentionSetRequest: { ...file, versionId: null, mode: 'GOVERNANCE', untilMs: 1830000000000, confirm: null },
  s3ObjectLegalHoldSetRequest: { ...file, versionId: null, on: true, confirm: null },
  s3ObjectTagsSetRequest: { ...file, versionId: null, expectedEtag: 'e1', tags: [{ name: 'Modality', value: 'MR' }] },
  s3ObjectSearchRequest: {
    instanceId, limit: 50, after: 'AbC-_',
    query: { name: 'próba', bucket: null, kind: 'vcf', fromMs: 1766444400000, toMs: null, minSize: 8 * 1024 ** 4, maxSize: null, fields: [{ name: 'platform', value: 'nova*' }], tags: [], versions: false },
  },
  s3ObjectDescribeRequest: { ...file, versionId: 'v1', expectedEtag: 'e1', set: [{ name: 'platform', value: 'NovaSeq X' }, { name: 'operator', value: null }] },
  s3ObjectDescribedRequest: file,
  s3BucketRightsRequest: { ...inBucket, subjectType: 'me', subjectId: '' },
  s3SharedBucketListRequest: { instanceId, person: 'u1' },
  s3BucketConfigGetRequest: inBucket,
  s3BucketVersioningSetRequest: { ...inBucket, enabled: true },
  s3BucketLockSetRequest: { ...inBucket, objectLock: true, defaultRetention: { mode: 'GOVERNANCE', days: null, years: 5 }, confirm: null },
  s3BucketCleanupSetRequest: {
    ...inBucket,
    revision: 'r1',
    rules: [{ id: 'r', enabled: true, prefix: '', tags: [], largerThan: null, smallerThan: null, expireDays: null, expireDateMs: null, expireDeleteMarkers: false, noncurrentDays: 30, noncurrentKeep: null, abortUploadsDays: 7 }],
  },
  s3BucketCorsSetRequest: { ...inBucket, revision: 'r1', rules: [{ id: null, origins: ['https://ohif'], methods: ['GET'], allowedHeaders: ['*'], exposeHeaders: [], maxAgeSecs: null }] },
  s3BucketTagsSetRequest: { ...inBucket, revision: 'r1', tags: [{ name: 'system', value: 'pacs' }] },
  s3BucketFieldsSetRequest: { ...inBucket, revision: 'r1', fields: [{ name: 'platform', label: null, holds: 'list', options: ['NovaSeq X'] }] },
  s3BucketTransferSetRequest: { ...inBucket, revision: 'r1', transfer: { checksumRequired: true, refuseSameContent: false } },
  s3BucketNamingSetRequest: { ...inBucket, revision: 'r1', naming: { enabled: true, parts: [{ label: 'Projekt', values: [] }, { label: 'Badanie', values: ['TK'] }] } },
  s3BucketKeepingGetRequest: { ...inBucket, count: true },
  s3BucketKeepingSetRequest: { ...inBucket, understood: true, revision: 'r1', keeping: { days: 90, kinds: [{ kind: 'dicom', days: 0 }], archive: 'archiwum' } },
  s3TransferListRequest: { ...inBucket, text: 'próba', refused: true, before: 7, limit: 50 },
  s3BucketSumsRequest: { ...inBucket, run: true },
  s3OccupancyRequest: { ...inBucket, disk: false },
  s3SpareListRequest: { instanceId, disk: true, bucket: null },
  s3BucketAccessGetRequest: inBucket,
  s3BucketAccessSetRequest: { ...inBucket, revision: 'r1', grants: [{ subjectType: 'group', subjectId: 'g1', action: 'read', effect: 'allow' }], policy: null },
  s3SubjectFindRequest: { instanceId, text: 'an' },
  s3AccessLogRequest: { filters: { fromMs: 1, toMs: null, person: 'anna', bucket: null, refused: true }, before: '1766491200000:r-1', limit: 100 },
};

test('every request of the console passes the schema encoder with all its fields', { skip }, () => {
  for (const [kind, payload] of Object.entries(REQUESTS)) {
    const { _variant, ...fields } = sent(kind, payload);
    assert.equal(_variant, `S3Body.${kind.slice(2)}`);
    assert.deepEqual(fields, payload, kind);
  }
});

test('a change of the project alone leaves the limit of a bucket out', { skip }, () => {
  const { _variant, ...fields } = sent('s3BucketQuotaSetRequest', { ...inBucket, projectId: 'p1' });
  assert.equal(_variant, 'S3Body.BucketQuotaSetRequest');
  assert.deepEqual(fields, { ...inBucket, limits: null, projectId: 'p1' });
});

// The node a page talks to binds a request about a bucket to the id of the
// bucket it found under the name before passing it on; the screens never send
// this wrapper. A codec generated before that server knows no such variant.
test('the codec speaks the protocol of a server that binds requests to a bucket id', { skip }, () => {
  const request = { BucketQuotaSetRequest: { instance_id: instanceId, bucket: 'cmc-dicom', limits: null, project_id: 'p1' } };
  const body = wasm.encodeBody('S3Body', 'BoundRequest', JSON.stringify({ bucket_id: 'b-1', request }));
  assert.deepEqual(wasm.decodeMessageBody(body), {
    _variant: 'S3Body.BoundRequest',
    bucketId: 'b-1',
    request: { BucketQuotaSetRequest: { ...inBucket, limits: null, projectId: 'p1' } },
  });
});

test('no S3 request of the codec is left out of the check above', { skip }, () => {
  const known = Object.keys(codec.encode).filter((k) => /^s3[A-Z]/.test(k)).sort();
  assert.deepEqual(known, Object.keys(REQUESTS).sort());
});

// "Nowy bucket" names the disk of each node: the answer about hosts carries it
// to the page in camelCase, and an older node that does not say it gives null.
test('the hosts tell the page whether their disks are encrypted', { skip }, () => {
  const host = { node_id: 'n1', since_ms: 0, local: true, online: true, free_bytes: 5, volume_encryption: 'encrypted' };
  const body = wasm.encodeBody('S3Body', 'HostListResponse', JSON.stringify({ instance_id: instanceId, hosts: [host, { ...host, node_id: 'n2', local: false, volume_encryption: null }] }));
  const { hosts } = wasm.decodeMessageBody(body);
  assert.deepEqual(hosts.map((h) => [h.nodeId, h.freeBytes, h.volumeEncryption]), [['n1', 5, 'encrypted'], ['n2', 5, null]]);
});
