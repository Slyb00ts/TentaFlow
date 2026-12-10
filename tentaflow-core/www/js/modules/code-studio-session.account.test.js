// =============================================================================
// File: modules/code-studio-session.account.test.js
// Description: What the C01 card says and what answering it does.
//       A run parked on a missing account is the one question in the console
//       whose answer is a SIGN-IN in another window (A02): nothing is granted,
//       the PEP never sees it, and the turn continues by itself once the server
//       settles the row. So the card must (a) name the application the sign-in
//       is about, (b) offer exactly two ways out - connect, or end the task -
//       and (c) name the account mode in the account screens' own words, in all
//       five locales. The sub-agent chip (C02) is composed here too, so the
//       label the run list and the tabs show is pinned to the mockup, and the
//       console row that carries it must actually be built - once, on the
//       announcement, while the rest of the run stays in its pane.
//       The functions are not exported (the module pulls the whole dashboard
//       in), so their source is cut out of the real file and evaluated - the
//       code under test is the shipped code.
// =============================================================================

import { test } from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { fileURLToPath } from 'node:url';
import { dirname, join } from 'node:path';

const here = dirname(fileURLToPath(import.meta.url));
const source = readFileSync(join(here, 'code-studio-session.js'), 'utf8');

function cutBalanced(src, start, open, close) {
  let depth = 0;
  let i = src.indexOf(open, start);
  for (; i < src.length; i += 1) {
    if (src[i] === open) depth += 1;
    else if (src[i] === close) {
      depth -= 1;
      if (depth === 0) break;
    }
  }
  return src.slice(start, i + 1);
}

function cutFn(name) {
  const start = source.indexOf(`function ${name}(`);
  if (start < 0) throw new Error(`no definition: ${name}`);
  return cutBalanced(source, start, '{', '}');
}

function cutSet(name) {
  const start = source.indexOf(`const ${name} = new Set(`);
  if (start < 0) throw new Error(`no set: ${name}`);
  return `${cutBalanced(source, start, '(', ')')};`;
}

function cutConst(name) {
  const start = source.indexOf(`const ${name} = `);
  if (start < 0) throw new Error(`no constant: ${name}`);
  return source.split('\n').find((line) => line.startsWith(`const ${name} = `));
}

const LOCALES = ['pl', 'en', 'de', 'es', 'fr'].map((lang) => [
  lang,
  JSON.parse(readFileSync(join(here, '..', '..', 'i18n', `${lang}.json`), 'utf8')),
]);

function lookup(root, key) {
  return key.split('.').reduce((node, part) => (node == null ? node : node[part]), root);
}

function fill(text, vars) {
  return String(text).replace(/\{(\w+)\}/g, (whole, name) => (
    vars && name in vars ? String(vars[name]) : whole
  ));
}

/// The shipped functions, bound to one locale's dictionary. A key the module
/// asks for and the locale does not have is a failure, not an empty string.
function ship(root, { isAdmin = false } = {}) {
  const T = (key, vars) => {
    const text = lookup(root, key);
    assert.ok(typeof text === 'string', `missing translation: ${key}`);
    return fill(text, vars);
  };
  return new Function('T', 'APPROVALS', `
    ${cutConst('ACCOUNT_LOGIN_CAPABILITY')}
    const APPROVAL_SCOPES = ['allow_once', 'allow_for_run', 'allow_for_session', 'always'];
    const t = (key, vars) => T('code_studio.' + key, vars);
    const I18n = { t: (key, vars) => T(key, vars) };
    // The stream rows are built as DOM nodes; the test only reads the text
    // they carry, so the helper hands the markup back as a string.
    const node = (html) => String(html);
    const sprite = (id) => '<svg data-icon="' + id + '"></svg>';
    const escapeHtml = (value) => String(value ?? '');
    const escapeAttr = (value) => String(value ?? '');
    const ctx = { isAdmin: ${isAdmin} };
    // The anchor reads the pending approval the poll holds, as the page does.
    const state = { get approvals() { return APPROVALS(); }, runs: [] };
    ${cutSet('CAPABILITY_SLUGS')}
    ${cutFn('capabilityQuestion')}
    ${cutFn('accountAskBody')}
    ${cutFn('accountAskFromApproval')}
    ${cutFn('askOptions')}
    ${cutFn('askMarkNode')}
    ${cutFn('accountChipLabel')}
    return { accountAskFromApproval, askOptions, askMarkNode, accountChipLabel };
  `)(T, () => [SERVER_APPROVAL]);
}

const MODULES = new Map(LOCALES.map(([lang, root]) => [lang, ship(root)]));
const ADMIN_MODULES = new Map(LOCALES.map(([lang, root]) => [lang, ship(root, { isAdmin: true })]));

// The row the server parks the run on: `suspend_for_account` writes the snapshot
// (`approval.account`) when it asks, so nothing here is read from the agent.
const SERVER_APPROVAL = {
  approvalId: 'ap-9',
  runId: 'run-7',
  capability: 'account_login',
  summary: 'code-implementer używa Twojego konta Claude Code',
  account: {
    engineId: 'codex',
    engineName: 'Codex',
    mode: 'user',
    agentName: 'code-implementer',
    accountId: null,
    accountName: '',
  },
};

// ---------------------------------------------------------------------------
// The card (C01)
// ---------------------------------------------------------------------------

// A shared account is signed in by an administrator only (the server refuses
// anyone else), so offering its sign-in to anybody else sends them into an
// error they cannot act on.
test('a shared account that lost its sign-in sends a non-administrator to one, and lets an administrator fix it', () => {
  const shared = {
    ...SERVER_APPROVAL,
    account: { ...SERVER_APPROVAL.account, mode: 'global', accountId: 'acc-9', accountName: 'Codex - firma' },
  };
  for (const [lang, root] of LOCALES) {
    const member = MODULES.get(lang);
    const ask = member.accountAskFromApproval(shared);
    assert.equal(
      ask.question,
      fill(lookup(root, 'code_studio.ask.account.body_global'), { engine: 'Codex', account: 'Codex - firma' }),
      `${lang} shared-account question`,
    );
    assert.deepEqual(member.askOptions(ask).map((o) => o.action), ['answer-deny'], `${lang}: a sign-in only an administrator may start`);

    const admin = ADMIN_MODULES.get(lang);
    const adminAsk = admin.accountAskFromApproval(shared);
    assert.equal(
      adminAsk.question,
      fill(lookup(root, 'code_studio.ask.account.body_global_admin'), { engine: 'Codex', account: 'Codex - firma' }),
      `${lang} administrator question`,
    );
    assert.deepEqual(admin.askOptions(adminAsk).map((o) => o.action), ['answer-login', 'answer-deny'], `${lang} administrator options`);
  }
});

test('the two ways out are a sign-in and an end to the task - never a permission scope', () => {
  for (const [lang, root] of LOCALES) {
    const mod = MODULES.get(lang);
    const opts = mod.askOptions(mod.accountAskFromApproval(SERVER_APPROVAL));
    assert.equal(opts.length, 2, `${lang}: the account card asks one question, not a scope list`);
    assert.deepEqual(opts.map((o) => o.action), ['answer-login', 'answer-deny'], `${lang} options`);
    assert.deepEqual(opts.map((o) => o.key), ['1', '2'], `${lang} option markers`);
    assert.equal(
      opts[0].label,
      fill(lookup(root, 'code_studio.ask.account.connect'), { engine: 'Codex' }),
      `${lang} connect row`,
    );
    assert.equal(opts[1].label, lookup(root, 'code_studio.ask.account.cancel'), `${lang} cancel row`);
    assert.ok(opts.every((o) => o.detail), `${lang}: a row with no explanation is a guess`);
    // A scope value would make the console send a grant for a capability the
    // PEP never minted.
    assert.ok(opts.every((o) => !o.value), `${lang}: an account answer grants nothing`);
  }
});

// ---------------------------------------------------------------------------
// The anchor left in the stream
// ---------------------------------------------------------------------------

// ---------------------------------------------------------------------------
// The sub-agent chip (C02)
// ---------------------------------------------------------------------------

// ---------------------------------------------------------------------------
// The words themselves
// ---------------------------------------------------------------------------

// ---------------------------------------------------------------------------
// The spawn announcement (C02)
// ---------------------------------------------------------------------------
//
// The chip above only matters if the console row it sits on is ever built. A
// sub-agent's events belong to its own pane, but the ONE line announcing the run
// belongs to the console; the mockup's `ev-spawn` row. Which stream an event is
// appended to is locale-independent, so these run against `en`.

