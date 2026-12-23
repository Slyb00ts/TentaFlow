// =============================================================================
// File: modules/tentanas/format.test.js
// Description: `jobAuthor`; the disk, pool, alert and refusal codes worded
// in every locale; and `replacementAdviceText`, the replacement advice
// rebuilt in the reader's language. (The per-disk SMART batch helper that
// lived here is gone: a multi-disk SMART test is ONE request and one job on
// the node since wave 9b, which stops at the first privilege error itself.)
// =============================================================================

import './_test-setup.js';
import { test } from 'node:test';
import assert from 'node:assert/strict';

// ----- Health reasons worded from the node's codes ---------------------------

const { readFileSync } = await import('node:fs');
const { join } = await import('node:path');
const { WWW_ROOT, I18n } = await import('./_test-setup.js');

// ----- Alerts worded from the node's codes -----------------------------------

// ----- Refusals the node sends as codes ------------------------------------

const { errMessage, errDetail } = await import('./format.js');

// Every code the node refuses with: the `"refusal:<code>"` literals, and the
// coded refusals with parameters (`Refusal::<kind>("<code>", …)`, wave 13).
function nodeRefusalCodes() {
  const codes = new Set();
  for (const file of ['tentanas/db.rs', 'tentanas/approvals.rs', 'tentanas/jobs.rs', 'tentanas/elastic.rs', 'tentanas/disks.rs', 'tentanas/broker.rs', 'dispatch/tentanas.rs']) {
    const source = readFileSync(join(WWW_ROOT, '..', 'src', file), 'utf8');
    // A literal ending in `_` is a prefix shared by several codes
    // (`broker::HELPER_VERSION_MARKER`), not a code.
    for (const m of source.matchAll(/"refusal:([a-z0-9_]+)"/g)) if (!m[1].endsWith('_')) codes.add(m[1]);
    for (const m of source.matchAll(/Refusal::(?:not_available|bad_request|not_found|conflict)\(\s*"([a-z0-9_]+)"/g)) codes.add(m[1]);
    // An `ApprovalError` prints `refusal:{code}` from a list of its own.
    for (const m of source.matchAll(/=> "(approval_[a-z0-9_]+)"/g)) codes.add(m[1]);
    // `refuse(` in disks.rs builds a wipe PLAN's refusal (its own codes,
    // worded by the wipe dialog), not a wire refusal.
    if (file === 'tentanas/disks.rs') continue;
    for (const m of source.matchAll(/\brefuse\(\s*"(elastic_[a-z0-9_]+)"/g)) codes.add(m[1]);
  }
  for (const code of helperRefusalCodes()) codes.add(code);
  return codes;
}

// Wave 16: the helper refuses in codes of its own (`tentanas-helper`
// `refusal::CODES`), which the node forwards as a job's error unchanged.
function helperRefusalCodes() {
  const source = readFileSync(join(WWW_ROOT, '..', '..', 'tentanas-helper', 'src', 'refusal.rs'), 'utf8');
  const list = source.split('pub const CODES: &[&str] = &[')[1].split('];')[0];
  return [...list.matchAll(/"([a-z0-9_]+)"/g)].map((m) => m[1]);
}

// A value for every placeholder the Polish words of a code need - the way
// the node sends them: a disk as its kernel name, the rest as plain values.
function sampleParams(code) {
  const words = JSON.parse(readFileSync(join(WWW_ROOT, 'i18n', 'pl.json'), 'utf8')).tentanas.refusal[code] || '';
  const params = {};
  for (const [, name] of words.matchAll(/\{([a-z0-9_]+)(?:\|[^}]*)?\}/g)) params[name] = '3';
  if ('disk' in params) params.disk = 'sdq';
  if ('owner' in params) Object.assign(params, { owner: 'pool', owner_name: 'tank' });
  // `{why}` is worded from the closed `reason` key the node sends (wave 15).
  if ('why' in params) {
    delete params.why;
    params.reason = 'sudo_rejected';
  }
  return params;
}

const wireOf = (code, params, text = 'The node\'s own sentence') => `refusal:${code}${Object.keys(params).length ? '?' : ''}${
  Object.entries(params).map(([k, v]) => `${k}=${encodeURIComponent(v)}`).join('&')} ${text}`;

test('every refusal code the node sends is worded in every locale, an unknown one is shown as sent', async () => {
  const codes = nodeRefusalCodes();
  assert.ok(codes.has('elastic_one_cache_disk') && codes.has('pool_detach_not_allowed'), 'the dispatcher\'s own refusals are scanned too');
  assert.ok(codes.has('share_user_in_use_elsewhere') && codes.has('approval_own_request'), `the scan found the codes (${[...codes].join(', ')})`);
  for (const coded of ['elastic_disk_member', 'elastic_import_incomplete', 'elastic_array_not_found', 'confirm_mismatch', 'elastic_repair_disk_absent']) {
    assert.ok(codes.has(coded), `the coded refusals with parameters are scanned too: ${coded}`);
  }
  assert.ok(codes.size >= 60, [...codes].join(', '));
  for (const helper of ['disk_wipe_busy', 'elastic_fix_nothing_marked', 'zfs_name_reserved', 'elastic_restore_after_boot']) {
    assert.ok(codes.has(helper), `the helper's own codes are scanned too: ${helper}`);
  }
  try {
    for (const lang of ['pl', 'en', 'de', 'es', 'fr']) {
      await I18n.setLanguage(lang);
      for (const code of codes) {
        const params = sampleParams(code);
        // With its parameters and the node's sentence, as wave 13 sends it,
        // and through the websocket client's wrapping.
        const error = new Error(`protocol error Conflict: ${wireOf(code, params)}`);
        const text = errMessage(error);
        assert.doesNotMatch(text, /refusal:|tentanas\.|\{|own sentence/, `${code} is worded in ${lang}: ${text}`);
        for (const [name, value] of Object.entries(params)) {
          if (name !== 'owner' && name !== 'owner_name' && name !== 'reason') assert.ok(text.includes(value), `${code} in ${lang} carries {${name}}: ${text}`);
        }
        assert.equal(errDetail(error), 'The node\'s own sentence', `${code}: the sentence is the detail`);
        // A code that needs no parameter is also worded in the old form.
        if (!Object.keys(params).length) assert.equal(errMessage(new Error(`refusal:${code}`)), text, code);
      }
    }
  } finally {
    await I18n.setLanguage('pl');
  }
  assert.equal(errMessage(new Error('refusal:approval_own_request')), 'Autor zgłoszenia nie może go zatwierdzić - potrzebny jest drugi administrator');
  // A code this build does not know, and a plain message, pass through as sent.
  assert.equal(errMessage(new Error('refusal:quota_exceeded')), 'refusal:quota_exceeded');
  assert.equal(errMessage(new Error('Macierz nie istnieje w tej instancji')), 'Macierz nie istnieje w tej instancji');
  // A lost node is worded whatever the forwarder wrote, and no 64-hex id is
  // ever passed through (critic wave 7, BLOCKER 1).
  const id = 'b'.repeat(64);
  assert.equal(errMessage(new Error(`protocol error NodeUnreachable: node '${id}' did not answer: timeout`)), 'Węzeł nie odpowiada - utracono połączenie przez mesh');
  assert.equal(errMessage(Object.assign(new Error(`node '${id}' did not answer`), { code: 'NodeUnreachable' })), 'Węzeł nie odpowiada - utracono połączenie przez mesh');
  const other = errMessage(new Error(`protocol error Internal: peer '${id}' closed the stream`));
  assert.ok(!other.includes(id), other);
  assert.match(other, /closed the stream/);
  // Where the word-by-word scrubber sees no id (glued to other text), the hex
  // backstop still takes it out.
  for (const glued of [`peer_${id} gone`, `${id}-gone`]) {
    assert.ok(!errMessage(new Error(glued)).includes(id), glued);
  }
  assert.equal(errMessage(new Error(`peer '${id}' closed`), (x) => (x === id ? 'atlas' : '')), "peer 'atlas' closed", 'a known node reads as its name');
  assert.equal(errMessage('mesh timeout'), 'mesh timeout');
  // A refusal code inside a longer message is not a refusal code - but the
  // client's own `protocol error <Code>: ` wrapping is not "a longer message"
  // (the real wrapped error is produced by the client itself in
  // refusal-wire.test.js).
  assert.equal(errMessage(new Error('failed: refusal:approval_expired')), 'failed: refusal:approval_expired');
});

test('jobLogLines hides every id a log line carries and keeps names and sizes', async () => {
  const { jobLogLines } = await import('./format.js');
  assert.deepEqual(jobLogLines([
    'rm /var/lib/tentanas/0191f2c0-7a3b-7c11-9d2e-1234567890ab.json',
    'wrote 4000787030016 bytes to /dev/sdd1',
    'share dev-backups: created',
  ]), [
    'rm /var/lib/tentanas/[identyfikator].json',
    'wrote 4000787030016 bytes to /dev/sdd1',
    'share dev-backups: created',
  ]);
  assert.deepEqual(jobLogLines(null), []);
  // Critic wave 9a, MINOR 1/2/4: names people chose and plain numbers stay;
  // the node's neutral token and the older literals read in the reader's
  // language.
  assert.deepEqual(jobLogLines([
    'zpool create ata-archive mirror sdb sdc',
    'share scsi-luns created; pool eui.lab; tank 1234567890123456 used',
    'uuid ⟦id⟧, old [identifier], older [identyfikator]',
    'vdev ata-WDC_WD40EFRX-68N32N0_WD-WCC7K1234567 FAULTED, lun naa.60014054d1a2b3c4d5e6f7a8',
    '$ zpool replace tank 11427865429582413522 sdb; $ zpool offline tank 98765432109876543',
    '   id: 12156453278383891134; size 9007199254740992',
    'dataset tank/usb-backup_2024 and tank/ata-data_2025; disk sn-WD-WCC7K7654321; share sn-backups',
  ]), [
    'zpool create ata-archive mirror sdb sdc',
    'share scsi-luns created; pool eui.lab; tank 1234567890123456 used',
    'uuid [identyfikator], old [identyfikator], older [identyfikator]',
    'vdev [identyfikator] FAULTED, lun [identyfikator]',
    '$ zpool replace tank [identyfikator] sdb; $ zpool offline tank [identyfikator]',
    '   id: [identyfikator]; size 9007199254740992',
    'dataset tank/usb-backup_2024 and tank/ata-data_2025; disk [identyfikator]; share sn-backups',
  ]);
  await I18n.setLanguage('en');
  try {
    assert.deepEqual(jobLogLines(['uuid ⟦id⟧']), ['uuid [identifier]']);
  } finally {
    await I18n.setLanguage('pl');
  }
});
