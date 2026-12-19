// ===== File: modules/s3/merge.test.js - two people changed one thing: whose change counts, and where they must choose =====

import '../tentabus/_test-setup.js';
import { test } from 'node:test';
import assert from 'node:assert/strict';

const { decide, mergeMap, mergeSet, mergeValue } = await import('./merge.js');
const { policyLoss, statementText } = await import('./access-model.js');
const { overFree, placeOf } = await import('./bucket-model.js');
const { isLoopback } = await import('./key-new.js');

test('a value changed on one side takes that side, the same change twice is no clash, two changes are', () => {
  assert.deepEqual(mergeValue(7, 7, 7), { value: 7, from: 'nobody' });
  assert.deepEqual(mergeValue(7, 3, 7), { value: 3, from: 'mine' });
  assert.deepEqual(mergeValue(7, 7, '', Object.is), { value: '', from: 'theirs' });
  assert.deepEqual(mergeValue(7, 3, 3), { value: 3, from: 'both' });
  const clash = mergeValue(7, 3, 30);
  assert.deepEqual(clash, { value: undefined, from: 'clash', mine: 3, theirs: 30 });
  assert.equal(decide(clash, 'mine').value, 3);
  assert.equal(decide(clash, 'theirs').value, 30);
  assert.equal(decide(mergeValue(7, 3, 7), 'theirs').value, 3, 'a merged value is not a choice');
});

test('labels merge one by one: a label they removed and I left stays removed, one we both changed is a clash', () => {
  const m = (o) => new Map(Object.entries(o));
  const merged = mergeMap(m({ stan: 'nowy', autor: 'jan', typ: 'ct' }), m({ stan: 'sprawdzony', autor: 'jan', typ: 'ct', nowa: 'x' }), m({ stan: 'odrzucony', typ: 'mr' }));
  const by = Object.fromEntries(merged.map((x) => [x.name, x]));
  assert.equal(by.stan.from, 'clash');
  assert.deepEqual([by.autor.value, by.autor.from], [undefined, 'theirs']);
  assert.deepEqual([by.typ.value, by.typ.from], ['mr', 'theirs']);
  assert.deepEqual([by.nowa.value, by.nowa.from], ['x', 'mine']);
});

test('pages added or taken away here are added or taken away on what is there now', () => {
  assert.deepEqual(mergeSet(['a', 'b'], ['a', 'c'], ['a', 'b', 'd']), ['a', 'd', 'c']);
  assert.deepEqual(mergeSet(['a'], ['a'], ['b']), ['b'], 'a page they replaced is not brought back');
});

test('JSON rules name exactly what a second save would lose or bring back', () => {
  const doc = (...s) => JSON.stringify({ Version: '2012-10-17', Statement: s });
  const allow = { Effect: 'Allow', Principal: { AWS: ['u1'] }, Action: ['s3:GetObject'], Resource: ['arn:aws:s3:::b/*'] };
  const deny = { Effect: 'Deny', Principal: { AWS: ['u2'] }, Action: ['s3:*'], Resource: ['arn:aws:s3:::b/tajne/*'] };
  const mine = { ...allow, Principal: { AWS: ['u3'] } };
  const loss = policyLoss(doc(allow), doc(allow, mine), doc(deny));
  assert.deepEqual(loss.lost, [statementText(deny)], 'their new ban is named');
  assert.deepEqual(loss.back, [statementText(allow)], 'the rule they took away is named');
  assert.deepEqual(policyLoss(doc(allow), doc(deny, { Resource: deny.Resource, Action: deny.Action, Principal: deny.Principal, Effect: 'Deny' }), doc(deny)), { lost: [], back: [] }, 'the same rule in another order of keys');
  assert.equal(policyLoss(doc(allow), '{ not json', doc(deny)), null);
  assert.deepEqual(policyLoss(null, '', null), { lost: [], back: [] });
});

test('patients\' data goes to the encrypted disk with most room, and what cannot be kept is said', () => {
  const nodes = [
    { id: 'n1', name: 'vm-s3-1', free: 900, encryption: 'not_encrypted' },
    { id: 'n2', name: 'vm-s3-2', free: 100, encryption: 'encrypted' },
    { id: 'n3', name: 'vm-s3-3', free: 300, encryption: 'encrypted' },
  ];
  assert.equal(placeOf(nodes, 'dicom', '').nodeId, 'n3');
  assert.match(placeOf(nodes, 'dicom', '').say, /vm-s3-3/);
  assert.deepEqual(placeOf(nodes, 'gold', ''), { nodeId: null, say: '', warn: '' }, 'other data is placed by the server');
  assert.match(placeOf(nodes, 'omics', 'n1').warn, /vm-s3-1 ma dysk bez szyfrowania/);
  assert.equal(placeOf(nodes, 'omics', 'n1').nodeId, 'n1', 'the person\'s choice is kept');
  assert.match(placeOf([{ ...nodes[0] }, { ...nodes[1], encryption: 'unknown' }], 'dicom', '').warn, /Żaden węzeł/);
  assert.deepEqual(placeOf(nodes.map((n) => ({ ...n, encryption: null })), 'dicom', ''), { nodeId: null, say: '', warn: '' }, 'not told, nothing claimed');
});

test('a limit above what the disk can still take is noticed, and no limit never is', () => {
  assert.equal(overFree(50, 10, 30), true);
  assert.equal(overFree(40, 10, 30), false);
  assert.equal(overFree(null, 10, 30), false);
  assert.equal(overFree(50, null, null), false, 'free space not known');
});

test('an address of the server itself is told apart from one other computers reach', () => {
  for (const url of ['https://127.0.0.1:19711', 'http://localhost:9000', 'https://[::1]:9000', 'https://127.1.2.3']) assert.equal(isLoopback(url), true, url);
  for (const url of ['https://s3.szpital.pl', 'https://10.0.0.5:9000', 'nonsense']) assert.equal(isLoopback(url), false, url);
});
