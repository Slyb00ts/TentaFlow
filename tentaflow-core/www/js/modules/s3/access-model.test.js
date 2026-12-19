// ===== File: modules/s3/access-model.test.js - one list of access over the server's two: the whole bucket in `grants`, a folder in `policy` =====

import { test } from 'node:test';
import assert from 'node:assert/strict';
import { accessRows, changeAccess, changedRows } from './access-model.js';

const B = 'cmc-dicom';
const ORG = 'org-1';
const radiology = { type: 'group', id: 'g1', login: 'radiologia', arn: `arn:aws:iam::${ORG}:group/radiologia` };
const analysts = { type: 'group', id: 'g2', login: 'analitycy', arn: `arn:aws:iam::${ORG}:group/analitycy` };
const grant = (type, id, action, effect = 'allow') => ({ subjectType: type, subjectId: id, action, effect });
const base = { revision: 'r1', owner: 'user:u0', ownerName: 'Anna Kowalska', names: [{ subjectType: 'group', subjectId: 'g1', name: 'Zakład Radiologii', members: 34 }], grants: [grant('group', 'g1', 'read'), grant('group', 'g1', 'write')], policy: null };
const folderRows = (policy) => accessRows({ ...base, policy }, B).filter((r) => r.kind === 'folder').map((r) => [r.name, r.folder, r.level]);

test('levels of the whole bucket are entries of the access list, and the owner stands once', () => {
  const rows = accessRows({ ...base, grants: [...base.grants, grant('user', 'u0', 'read'), grant('group', 'g3', 'read', 'deny'), grant('group', 'g3', 'write', 'deny'), grant('key', 'K1', 'write')] }, B);
  assert.deepEqual(rows.map((r) => [r.kind, r.type, r.level]), [['owner', 'user', 'full'], ['grant', 'group', 'write'], ['grant', 'group', 'deny'], ['grant', 'key', 'mixed']]);
  assert.equal(rows[1].members, 34);
  const next = changeAccess(base, B, { put: { subject: radiology, level: 'full', folder: null } });
  assert.deepEqual(next.grants.map((g) => g.action), ['read', 'write', 'admin']);
  assert.equal(next.policy, null, 'the policy is not touched');
});

test('a folder goes to the policy, reads back as the same row, and leaves no trace when it goes', () => {
  const put = changeAccess(base, B, { put: { subject: analysts, level: 'read', folder: 'eksport/' } });
  assert.deepEqual(put.grants, base.grants);
  assert.deepEqual(folderRows(put.policy), [['analitycy', 'eksport/', 'read']]);
  assert.deepEqual(JSON.parse(put.policy).Statement.map((st) => st.Principal.AWS), [[analysts.arn], [analysts.arn]], 'written by the name the server gave');
  const row = accessRows({ ...base, ...put }, B).find((r) => r.kind === 'folder');
  const wider = changeAccess({ ...base, ...put }, B, { remove: [row], put: { subject: analysts, level: 'write', folder: 'raporty/' } });
  assert.deepEqual(folderRows(wider.policy), [['analitycy', 'raporty/', 'write']]);
  const last = accessRows({ ...base, ...wider }, B).find((r) => r.kind === 'folder');
  assert.equal(changeAccess({ ...base, ...wider }, B, { remove: [last] }).policy, null);
});

test('moving somebody from a folder to the whole bucket takes the folder away', () => {
  const put = changeAccess(base, B, { put: { subject: analysts, level: 'read', folder: 'eksport/' } });
  const row = accessRows({ ...base, ...put }, B).find((r) => r.kind === 'folder');
  const whole = changeAccess({ ...base, ...put }, B, { remove: [row], put: { subject: analysts, level: 'read', folder: null } });
  assert.equal(whole.policy, null);
  assert.ok(whole.grants.some((g) => g.subjectId === 'g2' && g.action === 'read'));
});

test('a statement of another shape is a rule of its own and comes back exactly as it was', () => {
  const foreign = { Sid: 'siec', Effect: 'Deny', Principal: '*', Action: 's3:*', Resource: `arn:aws:s3:::${B}/*`, Condition: { NotIpAddress: { 'aws:SourceIp': '10.20.0.0/16' } } };
  const policy = JSON.stringify({ Version: '2012-10-17', Id: 'x', Statement: [foreign] });
  assert.deepEqual(accessRows({ ...base, policy }, B).filter((r) => r.kind === 'rule').map((r) => [r.level, r.who]), [['deny', ['*']]]);
  const put = changeAccess({ ...base, policy }, B, { put: { subject: analysts, level: 'write', folder: 'eksport/' } });
  const doc = JSON.parse(put.policy);
  assert.equal(doc.Id, 'x');
  assert.deepEqual(doc.Statement[0], foreign);
  const same = changeAccess({ ...base, policy }, B, { put: { subject: analysts, level: 'read', folder: null } });
  assert.equal(same.policy, policy, 'a change of the list does not rewrite the policy');
});

test('taking one person out of a shared statement leaves the others, and their other folders, in it', () => {
  const arn = (n) => `arn:aws:iam::${ORG}:group/${n}`;
  const one = JSON.parse(changeAccess(base, B, { put: { subject: analysts, level: 'read', folder: 'a/' } }).policy);
  for (const st of one.Statement) st.Principal.AWS.push(arn('praktykanci'));
  one.Statement[0].Resource.push(`arn:aws:s3:::${B}/b/*`);
  one.Statement[1].Condition.StringLike['s3:prefix'].push('b/*');
  const access = { ...base, policy: JSON.stringify(one) };
  const row = accessRows(access, B).find((r) => r.login === 'analitycy' && r.folder === 'a/');
  const left = changeAccess(access, B, { remove: [row] });
  assert.deepEqual(folderRows(left.policy).sort(), [['analitycy', 'b/', 'read'], ['praktykanci', 'a/', 'read'], ['praktykanci', 'b/', 'read']]);
});

test('a change that met somebody else\'s is made again on theirs, and theirs is told', () => {
  const mine = { put: { subject: analysts, level: 'read', folder: null } };
  const theirs = { ...base, revision: 'r2', grants: [...base.grants, grant('user', 'u9', 'read')], names: [...base.names, { subjectType: 'user', subjectId: 'u9', name: 'Ewa Lis' }] };
  const said = changedRows(accessRows(base, B), accessRows(theirs, B));
  assert.deepEqual(said.map((d) => [d.before, d.after.name]), [[null, 'Ewa Lis']]);
  const both = changeAccess(theirs, B, mine).grants.map((g) => g.subjectId);
  assert.ok(both.includes('u9') && both.includes('g2'));
  const gone = changedRows(accessRows(theirs, B), accessRows(base, B));
  assert.deepEqual(gone.map((d) => [d.before.name, d.after]), [['Ewa Lis', null]]);
});

test('taking a row away takes only what it was read from; a ban of its own for the same person and folder stays', () => {
  const arn = `arn:aws:iam::${ORG}:user/jan`;
  const jan = { type: 'user', id: 'u5', login: 'jan', arn };
  const read = JSON.parse(changeAccess(base, B, { put: { subject: jan, level: 'read', folder: 'badania/' } }).policy);
  const noDelete = { Effect: 'Deny', Principal: { AWS: [arn] }, Action: ['s3:DeleteObject'], Resource: [`arn:aws:s3:::${B}/badania/*`] };
  const noList = { Effect: 'Deny', Principal: { AWS: [arn] }, Action: ['s3:ListBucket'], Resource: [`arn:aws:s3:::${B}`], Condition: { StringLike: { 's3:prefix': ['badania/*'] } } };
  const ban = { Effect: 'Deny', Principal: { AWS: [arn] }, Action: ['s3:*'], Resource: [`arn:aws:s3:::${B}/badania/*`] };
  const left = (...more) => {
    const access = { ...base, policy: JSON.stringify({ ...read, Statement: [...read.Statement, ...more] }) };
    const rows = accessRows(access, B);
    const row = rows.find((r) => r.kind === 'folder' && r.level === 'read');
    const { policy } = changeAccess(access, B, { remove: [row] });
    return { rows: rows.filter((r) => r.kind !== 'owner' && r.kind !== 'grant').map((r) => [r.kind, r.level]), stays: policy ? JSON.parse(policy).Statement : [] };
  };
  assert.deepEqual(left(noDelete), { rows: [['rule', 'deny'], ['folder', 'read']], stays: [noDelete] });
  assert.deepEqual(left(noList), { rows: [['rule', 'deny'], ['folder', 'read']], stays: [noList] });
  assert.deepEqual(left(ban), { rows: [['folder', 'read'], ['folder', 'deny']], stays: [ban] });
});
