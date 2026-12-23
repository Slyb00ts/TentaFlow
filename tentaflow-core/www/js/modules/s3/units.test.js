// ===== File: modules/s3/units.test.js - buckets for units: what is made, for whom, and what is said of those already there =====

import { test, after } from 'node:test';
import assert from 'node:assert/strict';
import { button, choose, click, closeScreen, createStore, go, openScreen, page, toasts, type } from './_fake-store.js';

const { layoutFrom, layoutText, suggestedLayout, unitProblems, whoGetsIn } = await import('./units-model.js');
after(closeScreen);

const GROUP = (id, name, memberCount = 3) => ({ id, name, memberCount });
const allow = (subjectId, action = 'read') => ({ subjectType: 'group', subjectId, action, effect: 'allow' });
const unit = (i, what) => document.querySelector(`[data-unit="${i}"] [data-role="${what}"]`);
/** A layout of a few units, as the address of the page keeps it. */
const units = (...list) => layoutText({ ...suggestedLayout(), units: list.map((label) => ({ label, group: null })) });
const spec = (store) => store.asked('s3SpaceCreateRequest').map(({ spec: s }) => [s.name, s.template, s.groupId]);

test('one press makes a bucket for images and one for descriptions of each unit, for its group alone', async () => {
  const store = createStore({ groups: [GROUP('g1', 'Jednostka 1'), GROUP('g9', 'Radiologia')] });
  store.appRights.push({ subjectType: 'group', subjectId: 'g1', permissionId: 's3.read', grantMode: 'allow' });
  store.bucket('stary');
  await openScreen();
  await click('units');
  assert.equal(document.querySelectorAll('[data-unit]').length, 6);
  assert.match(page(), /Załóż 14 bucketów/);
  for (let i = 0; i < 4; i += 1) await click('drop');
  await type(unit(0, 'label'), 'Oddział Ż');
  assert.match(page(), /Jednostka Oddział Ż \(nowa grupa\)/);
  await type(unit(1, 'label'), '1');
  await choose('projects', 'g9');
  await click('make');
  assert.deepEqual(spec(store), [
    ['oddzial-z-obrazy', 'dicom', 'g-Jednostka Oddział Ż'], ['oddzial-z-opisy', 'descriptions', 'g-Jednostka Oddział Ż'],
    ['1-obrazy', 'dicom', 'g1'], ['1-opisy', 'descriptions', 'g1'],
    ['projekty', 'projects', 'g9'], ['do-przekazania', 'export', null],
  ]);
  const given = store.asked('addonPermissionSetRequest').map((r) => `${r.subjectId} ${r.permissionId}`);
  assert.deepEqual(given, ['g-Jednostka Oddział Ż s3.read', 'g-Jednostka Oddział Ż s3.write', 'g1 s3.write', 'g9 s3.read', 'g9 s3.write']);
  assert.deepEqual(store.asked('addonVisibilitySetRequest'), [], 'everybody sees the application: choosing one group would hide it from the rest');
  assert.match(toasts.join(' '), /Założono 6 bucketów/);
  assert.match(page(), /oddzial-z-obrazy/);
});

test('work broken off half-way is finished by pressing again, and nothing is made twice', async () => {
  const store = createStore({ groups: [GROUP('g0', 'Biuro')] });
  store.seenBy.add('g0');
  await openScreen({ make: 'units', units: units('3A') });
  store.refuseNext('s3SpaceCreateRequest', { code: 'quota_exceeded', params: {} });
  await click('make');
  assert.match(page(), /3a-obrazy: /);
  assert.match(page(), /Załóż 1 bucket/);
  assert.match(page(), /Już założone i bez zmian: 3 buckety/);
  assert.doesNotMatch(page(), /Sprawdź dostęp/, 'what this page made is open to whom it was made for');
  await click('make');
  assert.equal(store.asked('iamCreateGroupRequest').length, 1);
  assert.deepEqual(spec(store).map(([name]) => name), ['3a-obrazy', '3a-opisy', 'projekty', 'do-przekazania', '3a-obrazy']);
  assert.deepEqual(store.asked('addonVisibilitySetRequest').map((r) => r.groupId), ['g-Jednostka 3A']);
  assert.match(page(), /3a-opisy/, 'the list of buckets');
});

test('of a bucket that is there the page says who gets into it, with a way to its access', async () => {
  const store = createStore({ groups: [GROUP('g3', 'Jednostka 3A'), GROUP('g9', 'Radiologia')] });
  const names = [{ subjectType: 'group', subjectId: 'g3', name: 'Jednostka 3A' }, { subjectType: 'group', subjectId: 'g9', name: 'Radiologia' }];
  const open = store.bucket('3a-obrazy', { grants: [allow('g3'), allow('g9')], names });
  const own = store.bucket('3a-opisy', { grants: [allow('g3')], names });
  const closed = store.bucket('projekty');
  for (const b of [open, own, closed]) b.access.owner = 'user:00000000-0000-0000-0000-000000000000';
  await openScreen({ make: 'units', units: units('3A') });
  assert.match(page(), /Załóż 1 bucket /);
  assert.match(page(), /Bucket 3a-obrazy już jest i zostanie bez zmian\. Mają do niego dostęp: Jednostka 3A i Radiologia\./);
  assert.doesNotMatch(page(), /Bucket 3a-opisy|Bucket projekty/, 'these are open to nobody else');
  assert.match(document.querySelector('.s3p-warning a').getAttribute('href'), /bucket=3a-obrazy&section=access/);
  await choose(unit(0, 'group'), 'g9');
  assert.match(page(), /Bucket 3a-opisy już jest.*Mają do niego dostęp: Jednostka 3A\./);
  await choose('projects', 'g9');
  assert.match(page(), /Bucket projekty już jest i zostanie bez zmian, ale jednostka nie ma do niego dostępu/);
  await click('make');
  assert.deepEqual(spec(store).map(([name]) => name), ['do-przekazania']);
  assert.equal(store.asked('s3BucketAccessSetRequest').length, 0);
});

test('a group the application is forbidden to is not let in, and it is said', async () => {
  const store = createStore({ groups: [GROUP('g1', 'Jednostka 1')] });
  store.appRights.push({ subjectType: 'group', subjectId: 'g1', permissionId: 's3.read', grantMode: 'deny' });
  await openScreen({ make: 'units', units: units('1') });
  await click('make');
  assert.match(page(), /Jednostka 1: grupie zabroniono korzystania z magazynu/);
  assert.deepEqual(store.asked('addonPermissionSetRequest').map((r) => r.permissionId), ['s3.write']);
});

test('units without a name or of one name cannot be made, and only an administrator of the platform makes any', async () => {
  createStore();
  await openScreen({ make: 'units', units: units('3A') });
  await click('add');
  assert.ok(button('make').hasAttribute('disabled'));
  await type(unit(1, 'label'), '3a');
  assert.match(unit(1, 'label').getAttribute('error'), /Jest już taka jednostka/);
  assert.deepEqual(Object.keys(unitProblems([{ label: 'A' }, { label: '--' }, { label: 'a' }])), ['1', '2']);
  createStore({ directory: false }).bucket('b');
  await openScreen();
  assert.equal(button('units'), null);
  await go('make=units');
  assert.match(page(), /Zakłada je administrator platformy/);
});

test('the layout survives the address, and whoever gets in is named once', () => {
  const layout = { units: [{ label: '3A', group: null }, { label: 'x', group: '' }], projects: 'g1', passedOn: '' };
  assert.deepEqual(layoutFrom(layoutText(layout)), layout);
  assert.deepEqual(layoutFrom('nonsense'), suggestedLayout());
  const statement = (Effect) => ({ Effect, Principal: '*', Action: ['s3:GetObject'], Resource: ['arn:aws:s3:::b/x.txt'] });
  const access = { owner: 'user:u0', ownerName: 'Anna', names: [], grants: [{ ...allow('g2'), effect: 'deny' }], policy: JSON.stringify({ Statement: [statement('Deny')] }) };
  assert.deepEqual(whoGetsIn(access, 'b', '', new Set(['u0'])), { names: [], asWanted: true }, 'who is only kept out does not get in');
  assert.deepEqual(whoGetsIn({ ...access, policy: JSON.stringify({ Statement: [statement('Allow')] }) }, 'b', '', new Set(['u1'])), { names: ['Anna', 'wszyscy'], asWanted: false });
});
