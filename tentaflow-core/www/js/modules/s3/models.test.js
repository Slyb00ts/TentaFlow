// ===== File: modules/s3/models.test.js - unsaved changes of "Ochrona", cleanup rules of others, and keys in words and in a request =====

import '../tentabus/_test-setup.js';
import { test } from 'node:test';
import assert from 'node:assert/strict';

const C = await import('./cleanup-model.js');
const K = await import('./key-model.js');
const B = await import('./bucket-model.js');
const { createMemory } = await import('./api.js');

const rule = (o) => ({ id: 'r', enabled: true, prefix: '', tags: [], ...o });
const config = { versioning: 'enabled', objectLock: true, defaultRetention: { mode: 'GOVERNANCE', years: 1, days: null }, cleanup: [rule({ id: 'mine', noncurrentDays: 30, abortUploadsDays: 7 }), rule({ id: 'theirs', prefix: 'tmp/', expireDays: 3 })] };

test('a form that says what is saved has nothing to save', () => {
  assert.deepEqual(C.protectionSteps(config, C.draftOf(config)), []);
  assert.deepEqual(C.protectionSteps({ versioning: 'off', objectLock: false, defaultRetention: null, cleanup: [] }, { ...C.draftOf({ versioning: 'off', objectLock: false, defaultRetention: null, cleanup: [] }), term: 'y5' }), [], 'a term of a ban that is off is not a change');
});

test('versions are saved before the ban that needs them, and the ban asks first', () => {
  const plain = { versioning: 'off', objectLock: false, defaultRetention: null, cleanup: [] };
  const draft = { versions: true, days: '30', lock: true, term: 'y5', mode: 'GOVERNANCE' };
  assert.deepEqual(C.protectionSteps(plain, draft).map((s) => s.part), ['versions', 'days', 'lock']);
  assert.deepEqual(C.protectionSteps(plain, draft)[2].fields.defaultRetention, { mode: 'GOVERNANCE', years: 5, days: null });
  assert.equal(C.protectionAsks(plain, draft), 'lock');
  assert.equal(C.protectionAsks(plain, { ...draft, mode: 'COMPLIANCE' }), 'compliance');
  assert.equal(C.protectionAsks(config, { ...C.draftOf(config), term: 'y5' }), null, 'a longer term in a bucket with the ban needs no question');
  assert.deepEqual(C.protectionSteps(config, { ...C.draftOf(config), lock: false }), [{ part: 'lock', name: 'BucketLockSet', fields: { objectLock: true, defaultRetention: null } }]);
});

test('a number of days changes one rule and leaves the rules of programs as they came', () => {
  assert.deepEqual(C.cleanupOf(config.cleanup), { noncurrentDays: 30, abortUploadsDays: 7, expireDays: null, others: 1 });
  const longer = C.withDays(config.cleanup, 'noncurrentDays', 90);
  assert.deepEqual(longer, [{ ...config.cleanup[0], noncurrentDays: 90 }, config.cleanup[1]]);
  const never = C.withDays(config.cleanup, 'noncurrentDays', null);
  assert.equal(never[0].abortUploadsDays, 7);
  assert.deepEqual(C.withDays([rule({ noncurrentDays: 30 })], 'noncurrentDays', null), [], 'a rule that says nothing goes');
  assert.equal(C.withDays(config.cleanup, 'expireDays', 30).at(-1).expireDays, 30);
  for (const bad of ['0', '-1', '1,5', '40000', 'x']) assert.ok(Number.isNaN(C.parseDays(bad)), bad);
  assert.equal(C.parseDays(''), null);
});

const scope = (o = {}) => ({ buckets: [], prefixes: [], actions: [], createBuckets: false, sourceIps: [], ...o });
const key = (o = {}) => ({ accessKeyId: 'K1', kind: 'service', name: 'etl-his', status: 'active', expiresAtMs: null, scope: scope(), ...o });
const right = (allowed, folders = []) => ({ allowed, folders, except: [], reason: { code: 'acl', params: {} } });

test('a key says whether it works, and when it is about to stop', () => {
  const now = Date.now();
  const at = (days, o) => K.keyState(key({ expiresAtMs: now + days * 86_400_000, ...o }), now);
  assert.equal(K.keyState(key()).text, 'działa');
  assert.deepEqual(at(5), { state: 'soon', text: 'wygasa za 5 dni', tone: 'warn' });
  assert.equal(at(1).text, 'wygasa za 1 dzień');
  assert.equal(at(31).state, 'ok');
  assert.equal(at(-1).text, 'wygasł');
  assert.equal(at(5, { status: 'inactive' }).text, 'wyłączony');
});

test('what a key may do reads as one sentence', () => {
  const places = [{ bucket: 'cmc-his-fhir', read: right(true), write: right(true) }, { bucket: 'lakehouse-bronze', read: right(false, ['his/']), write: right(false, ['his/']) }];
  assert.equal(K.placesText(places), 'Czyta i zapisuje w cmc-his-fhir i folderze his w lakehouse-bronze');
  const reads = (...names) => names.map((bucket) => ({ bucket, read: right(true), write: right(false) }));
  assert.equal(K.placesText(reads('cmc-dicom', 'lakehouse-silver', 'lakehouse-gold')), 'Czyta cmc-dicom, lakehouse-silver i lakehouse-gold');
  assert.equal(K.placesText(reads('a', 'b', 'c', 'd', 'e')), 'Czyta 5 bucketów');
  assert.equal(K.placesText([]), 'Nie ma dostępu do żadnego bucketu');
  const uneven = [{ bucket: 'wyniki', read: right(true), write: right(false, ['badania/2026/']) }];
  assert.equal(K.placesText(uneven), 'Czyta wyniki, zapisuje w folderze badania/2026 w wyniki');
  assert.equal(K.placesText([...reads('a', 'b', 'c'), ...uneven]), 'Czyta i zapisuje w 1 buckecie, czyta 3 buckety, część tylko w wybranych folderach');
  const known = { meId: 'u1', people: [{ id: 'u2', name: 'Ewa Lis' }], projects: [{ id: 'p1', name: 'Onkologia 2027' }] };
  assert.equal(K.keyNote(key({ kind: 'user', userId: 'u1' }), null, known), 'Twój klucz, może to samo co Ty');
  assert.equal(K.keyNote(key({ kind: 'user', userId: 'u2', scope: scope({ actions: ['read'] }) }), reads('a'), known), 'Klucz osoby Ewa Lis, czyta a');
  assert.equal(K.keyNote(key({ kind: 'project', projectId: 'p1' }), reads('a'), known), 'Projekt Onkologia 2027, czyta a');
});

test('how long a deleted file can be brought back is promised only when no rule takes it sooner', () => {
  const whole = rule({ noncurrentDays: 30 });
  assert.equal(C.restoreDays([whole], 'raporty/a.pdf'), 30);
  assert.equal(C.restoreDays([whole, rule({ prefix: 'raporty/', noncurrentDays: 7 })], 'raporty/a.pdf'), null);
  assert.equal(C.restoreDays([whole, rule({ prefix: 'raporty/', noncurrentDays: 7 })], 'inne/a.pdf'), 30);
  assert.equal(C.restoreDays([whole, rule({ tags: [{ name: 'tmp', value: '1' }], noncurrentDays: 7 })], 'inne/a.pdf'), null, 'a rule for labelled files may reach it');
  assert.equal(C.restoreDays([], 'a'), null);
});

test('a silent node makes "no access" unknown, not true', () => {
  const answer = (buckets, away = []) => ({ keys: new Map([['k', buckets]]), away, incomplete: false });
  const one = [{ bucket: 'a', read: right(true), write: right(false) }];
  assert.deepEqual(K.placesOfAnswer(answer([]), 'k'), []);
  assert.equal(K.placesOfAnswer(answer([], ['vm-s3-2']), 'k'), null);
  assert.equal(K.placesOfAnswer(answer(one, ['vm-s3-2']), 'k').length, 1);
});

test('a program gets entries of the access lists, a person\'s key is only narrowed', () => {
  const form = { kind: 'service', name: 'orthanc', projectId: '', places: [{ bucket: 'a', folders: null }, { bucket: 'b', folders: null }], write: true, addresses: ['10.20.8.3'], admin: true, create: true, expiresAtMs: null };
  const program = K.keyRequest(form);
  assert.deepEqual(program.grants, [{ bucket: 'a', actions: ['read', 'write', 'admin'] }, { bucket: 'b', actions: ['read', 'write', 'admin'] }]);
  assert.deepEqual(program.spec.scope, { buckets: [], prefixes: [], actions: [], createBuckets: true, sourceIps: ['10.20.8.3'] });
  const own = K.keyRequest({ ...form, kind: 'user', write: false });
  assert.deepEqual(own.grants, []);
  assert.deepEqual([own.spec.scope.buckets, own.spec.scope.actions, own.spec.scope.createBuckets, own.spec.projectId], [['a', 'b'], ['read'], false, null]);
});

test('every bucket of a new key says where the key gets in, and a folder is kept as it was typed', () => {
  assert.deepEqual(K.keyPrefixes([{ bucket: 'a', folders: ['his', '/wyniki/2026/', ' x'] }]), ['a/his/', 'a//wyniki/2026/', 'a/ x/']);
  assert.deepEqual(K.keyPrefixes([{ bucket: 'a', folders: ['his'] }, { bucket: 'b', folders: null }]), ['a/his/', 'b/'], 'the whole second bucket was chosen');
  assert.deepEqual(K.keyPrefixes([{ bucket: 'a', folders: null }]), []);
  assert.equal(K.limitFits({ bucket: 'b', folders: [] }), false, 'a bucket without its folder stops the key');
  assert.equal(K.limitFits({ bucket: 'a', folders: ['h*s'] }), false);
  assert.equal(K.limitFits({ bucket: 'a', folders: ['his'] }) && K.limitFits({ bucket: 'b', folders: null }), true);
});

test('a bucket on a node that does not answer is named, not shown as working', () => {
  const store = { addresses: [{ nodeId: 'n1', name: 'vm-s3-1', running: true }, { nodeId: 'n2', name: 'vm-s3-2', running: false }], hosts: [] };
  const b = (name, homeNode, bytes, limit) => ({ name, homeNode, used: { bytes }, quota: { bytes: limit }, unreadable: name === 'b3' });
  assert.deepEqual([b('b1', 'n1', 10, 100), b('b2', 'n2', 10, 100), b('b3', 'n1', 10, 100), b('b4', 'n1', 95, 100), b('b5', 'n1', null, 100)].map((x) => B.stateOf(x, store)), ['ok', 'silent', 'off', 'full', 'ok']);
  assert.equal(B.stateOf(b('b1', 'n1', 10, 100), store, [{ nodeId: 'n1', name: 'vm-s3-1' }]), 'silent', 'a node that did not answer the list');
  assert.deepEqual(B.silentNodes([b('b2', 'n2'), b('b6', 'n2'), b('b1', 'n1')], store), [{ name: 'vm-s3-2', buckets: 2 }]);
  assert.equal(B.roomText(b('b1', 'n1', 0, 1024 ** 4)), 'pusty, limit 1 TiB');
  assert.equal(B.roomText(b('b5', 'n1', null, 1024 ** 4)), 'limit 1 TiB');
});

test('a change answered by another node shows at once, and only until the list hears of it', () => {
  let now = 0;
  const m = createMemory(() => now);
  const list = [{ name: 'a', homeNode: 'n2', bytes: 7, quota: { bytes: 1 } }, { name: 'gone', homeNode: 'n2' }];
  m.learn('BucketQuotaSet', { bucket: 'a' }, { bucket: { name: 'a', homeNode: 'n2', bytes: 9, quota: { bytes: 5 } } });
  m.learn('BucketLockSet', { bucket: 'a' }, { bucket: 'a', config: { versioning: 'enabled', objectLock: true } });
  m.learn('BucketDelete', { name: 'gone' }, {});
  m.learn('SpaceCreate', { spec: {} }, { bucket: { name: 'new', homeNode: 'n2', bytes: 0 } });
  m.learn('BucketAccessSet', { bucket: 'elsewhere' }, { bucket: 'elsewhere', access: { revision: 'r2' } });
  assert.deepEqual(m.list(list), [{ name: 'a', homeNode: 'n2', bytes: 7, quota: { bytes: 5 }, versioning: 'enabled', objectLock: true }, { name: 'new', homeNode: 'n2' }]);
  now = 16_000;
  assert.deepEqual(m.list(list), list);
});
