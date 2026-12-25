// =============================================================================
// File: tests/e2e/agent-accounts-code-studio.spec.js
// Description: C01 inside Code Studio, on a real node, with nothing stubbed
//              below the browser.
//
//              What this exercises: a session is pinned to the harness flow
//              (`resolve_harness_flow`), so the turn runs the graph for real -
//              the orchestrator, the plan loop, then the build loop, whose
//              implementer is `code-implementer` bound to a `mode="user"`
//              Claude Code account. That delegation cannot resolve an account
//              for the person running the session, and the run PARKS on the
//              account card instead of failing. The card is read from the DOM
//              the console really paints, the server's refusal of a permission
//              grant for it is read from the wire, and the deny is clicked in
//              the browser - after which the parked run settles as `failed`
//              with the C01 refusal as its note, which is read back from both
//              the workspace database and the run list.
//
//              WHY C01 IS REACHABLE OFFLINE: the ask needs NO account to
//              exist. `mode="user"` with no personal account of that engine is
//              `AccountRefusal::NoAccountForUser`, raised before any node,
//              engine or bridge is consulted - so the whole card, the refusal
//              of a grant and the settle-on-deny run end to end on a machine
//              that never signs in to a vendor.
//
//              THE OTHER HALF OF C01, and C02's positive chip, on a node with
//              no vendor CLI: `helpers/stand-in-cli.js` places a compiled
//              program at the exact path the node's own managed-CLI
//              installation check reads (`<cache>/coding-agents/codex/<version>/
//              {installation-complete,bin/codex}`) and records the runtime-node
//              rows the node matrix keeps. The node reaches it the way it
//              reaches the vendor's binary - through the PATH Core hands the
//              bridge - so the sign-in, the credential adoption, the wake-up of
//              the parked run and the CLI turn that follows all run the
//              product's own code. Nothing in the product has a test branch.
//
//              TWO QUESTIONS, NOT ONE, and the second is the design's: the
//              account card is raised while the run is being RESOLVED, and the
//              `cli_delegate` card only after that resolution succeeded and the
//              run row exists. `delegate_cli` sends `cli_delegate` past the PEP
//              in both delegation modes (step 5 of its own order), and with no
//              standing grant for the engine the PEP's answer is `AskUser`
//              (`pep.rs` rule 10). So the sign-in ends the account question and
//              the resumed run then asks its own - a credential is not a
//              permission - and the CLI instance is opened only once a person
//              answers that one. The resume is asserted BEFORE that answer, on
//              the run row's existence, so the two questions are never confused
//              for one another.
//
//              A THIRD STATE OF THE SAME ACCOUNT, in the last test: gone. The
//              account is signed in again, and then thrown away through the
//              screen a person owns ("Moje konta" → "Odłącz"), after which the
//              filesystem is asked about BOTH files the bridge ever held for it
//              - the canonical credential and the private login home - and the
//              next turn is asked to run. It refuses.
//
//              WHAT THIS FILE DOES NOT COVER, stated here so a green run is
//              not read as more than it is:
//
//                • A real sign-in at a real provider, a token the provider
//                  would accept, a token ROTATION, and any provider-side plan
//                  or subject. The stand-in writes a well-formed credential
//                  file, exits 0 and prints "Logged in" for `login status`,
//                  which is the shape the product reads; what the provider
//                  would have said about that credential is not tested here and
//                  cannot be without the vendor's own CLI and an account.
//                • `cli_model`'s OPTION LIST (G01's model select for a CLI
//                  agent). Its only option source is `services_repo::models`
//                  rows prefixed `<engine_id>/`, and the only writer is
//                  `coding_agent::sync_models`, reached through the supervisor
//                  once the bridge reports `auth.status.authenticated = true`.
//                  The stand-in DOES answer `model/list`, so the path is
//                  reachable here - but this file does not assert the resulting
//                  catalogue, because what a real Codex reports is not what the
//                  stand-in reports. The half that IS asserted elsewhere - the
//                  select keeping the stored model while the catalogue is empty
//                  - is covered in the G01 test of
//                  tests/e2e/agent-accounts.spec.js, which also carries the
//                  note; the same note is in
//                  docs/agent-accounts-technical-design.md, "E2E coverage of
//                  C01, C02 and cli_model".
// =============================================================================

const { test, expect } = require('@playwright/test');
const fs = require('fs');
const path = require('path');
const { execFileSync } = require('child_process');
const {
  startBinary, stopBinary, waitForServer, binaryExists, baseUrl,
} = require('./helpers/spawn');
const { loginAsAdmin } = require('./helpers/auth');
const { installAddonInstance } = require('./helpers/addon-setup');
const {
  startScriptedModel, tool, say,
} = require('./helpers/scripted-model');
const { openFromMenu } = require('./helpers/menu');

const PORT = 18312;
const WORK_DIR = path.join(__dirname, '../../.runtime/e2e-aa-code-studio');
const DB = path.join(WORK_DIR, 'accounts.db');
const HOME = path.join(WORK_DIR, 'home');
const WWW_DIR = path.join(__dirname, '../../tentaflow-core/www');

const WORKSPACE = `c01-${Date.now().toString(36)}`;
const TASK = 'Zleć subagentowi przygotowanie notatek o zmianie.';
const TURN_TIMEOUT = 120_000;

/// The Polish dictionary the console itself reads (`prepare()` below pins the
/// UI to `pl`), loaded once so the shared-account describe can assert on the
/// FILLED strings the product ships rather than a copy typed into this file -
/// a copy would still pass if the real key drifted.
const PL_I18N = JSON.parse(fs.readFileSync(path.join(WWW_DIR, 'i18n', 'pl.json'), 'utf8'));

function i18n(key, vars) {
  const text = key.split('.').reduce((node, part) => (node == null ? node : node[part]), PL_I18N);
  if (typeof text !== 'string') throw new Error(`missing pl.json key: ${key}`);
  return text.replace(/\{(\w+)\}/g, (whole, name) => (
    vars && name in vars ? String(vars[name]) : whole
  ));
}

let server = null;
let model = null;
let workspaceId = '';
let sessionId = '';
let implementerAgentId = '';

test.describe.configure({ mode: 'serial' });

/// The orchestrator's script. There is deliberately NO route for the CLI child:
/// `code-implementer` is bound to a CLI runtime, so its turn goes to
/// `delegate_cli` and never reaches a language model at all - the refusal that
/// is the subject of this suite happens before any engine is called.
///
/// A session is pinned to the harness flow (`resolve_harness_flow`), so the turn
/// does not merely run the orchestrator: the graph spawns a planner and a critic
/// in the plan loop, then the implementer and the tester in the build loop. The
/// CLI agent that parks on the account card is the graph's own implementer
/// node - this script never calls `core.agent_spawn` itself.
///
/// Every route is keyed on prose only that agent's system prompt contains. The
/// tool catalogue is embedded in every prompt, so a marker that is also a tool
/// name would route the wrong agent's request here.
///
/// Every route CYCLES, because this file drives two turns on one node - one per
/// describe, each in its own workspace - and a cursor that ran out would leave
/// the second turn with a plain answer. That matters most for the orchestrator:
/// the seeded flow gates the whole pipeline on `vars.tool_calls_total > 0`
/// (`db/seed.rs`, node `d1`), so an orchestrator that only talks never reaches
/// the implementer, and both C01 and C02 live behind that gate.
function c01Scripts() {
  return [
    {
      // The orchestrator only has to CALL a tool: the graph gates the whole
      // review pipeline on `tool_calls_total > 0`, and the pipeline is where the
      // delegated CLI agent lives.
      match: 'Jesteś agentem programistycznym',
      cycle: true,
      steps: [
        tool('core.workspace_info', {}),
        say('Zlecę przygotowanie notatek wykonawcy.'),
      ],
    },
    {
      // Deliberately NO `core.task_plan`: `task_gate` vetoes the loop's exit only
      // while `session_tasks` holds something not `done`, so a turn that wrote no
      // plan runs the build loop exactly ONCE. With a plan the implementer could
      // never close - it is the run that parks on the card - the loop would turn
      // its full ten rounds and raise ten cards, and a suite about C01 would
      // really be a suite about the loop budget.
      match: 'Jesteś planistą zmian w kodzie',
      cycle: true,
      steps: [say('Plan: przygotować notatki o zmianie w NOTES.md.')],
    },
    {
      // The plan loop's critic and the build loop's critic are the same agent,
      // and a review loop asks every round, so this answer must stay available.
      // The marker is the loop's exit condition (`CRITIC_APPROVED_MARKER`).
      match: 'Jestes krytykiem',
      repeat: true,
      steps: [say('Sprawdziłem względem pierwotnych wytycznych - BEZ UWAG.')],
    },
    {
      match: 'Uruchamiasz testy i buildy',
      cycle: true,
      steps: [say('Nie ma czego uruchamiać - wykonawca nie zaczął pracy.')],
    },
  ];
}

test.beforeAll(async () => {
  test.skip(!binaryExists(), 'tentaflow binary not built (target_shared/{release-fast,release,debug})');
  fs.rmSync(WORK_DIR, { recursive: true, force: true });
  fs.mkdirSync(WORK_DIR, { recursive: true });
  model = startScriptedModel({ scripts: c01Scripts() });
  server = startBinary({ port: PORT, db: DB, home: HOME, env: { TENTAFLOW_WWW_DIR: WWW_DIR } });
  await waitForServer(PORT, 60000);
});

test.afterAll(async () => {
  model?.stop();
  if (!server) return;
  const exited = new Promise((resolve) => server.once('exit', resolve));
  stopBinary(server);
  await Promise.race([exited, new Promise((r) => setTimeout(r, 10000))]);
  server = null;
});

// =============================================================================
// The node's own state
// =============================================================================

// A reader alongside the running instance. Code Studio keeps its runtime state
// in the per-workspace database (`<data>/code-studio/<workspace>/workspace.db`,
// `code_studio/paths.rs`), not in the core database, so the run rows the
// assertions below are about are read from there.
function sql(query, db = DB) {
  const out = execFileSync('/usr/bin/sqlite3', ['-json', '-cmd', '.timeout 5000', db, query], {
    encoding: 'utf8',
  }).trim();
  return out ? JSON.parse(out) : [];
}

function quote(value) {
  return `'${String(value).replace(/'/g, "''")}'`;
}

function dbAgentRuntime(name) {
  return sql(`SELECT runtime_json FROM agents WHERE name = ${quote(name)}`)[0]?.runtime_json ?? null;
}

/// One workspace's own runtime database.
function wsDb(workspace) {
  return path.join(HOME, 'data', 'code-studio', workspace, 'workspace.db');
}

function dbSessionRuns(workspace = workspaceId) {
  if (!workspace) return [];
  return sql(
    'SELECT run_id, ordinal, kind, trigger, parent_run_id, agent_id, status, model FROM session_runs ORDER BY ordinal',
    wsDb(workspace),
  );
}

function dbApprovals(workspace = workspaceId) {
  if (!workspace) return [];
  return sql(
    'SELECT capability, status, decision, target_pattern, decided_by, account_json FROM approvals',
    wsDb(workspace),
  );
}

async function api(page, action, payload) {
  return page.evaluate(async ([a, p]) => {
    const { ApiBinary } = await import('/js/protocol/api-binary-shim.js');
    return p === null ? ApiBinary.one(a) : ApiBinary.action(a, p);
  }, [action, payload === undefined ? null : payload]);
}

const scope = (workspace = workspaceId, session = sessionId) => ({
  workspaceId: workspace, sessionId: session,
});

async function prepare(page) {
  await page.addInitScript(() => {
    localStorage.setItem('tentaflow_lang', 'pl');
    const kill = () => document.querySelectorAll('.update-overlay').forEach((el) => el.remove());
    document.addEventListener('DOMContentLoaded', () => {
      kill();
      new MutationObserver(kill).observe(document.documentElement, { childList: true, subtree: true });
    });
  });
}

/// Every question a session has open, as the wire reports them.
///
/// A session can hold more than one at a time, and they are about different
/// things: the account card is raised while the run is being resolved, and the
/// `cli_delegate` card only after that resolution succeeded. A reader that ever
/// saw one of them would not be able to say which card is on screen.
async function pendingApprovals(page, workspace = workspaceId, session = sessionId) {
  const body = await api(page, 'codeStudioApprovalsListRequest', {
    ...scope(workspace, session), status: 'pending',
  });
  return body?.approvals ?? [];
}

/// The account cards a session has open.
function pendingAccounts(page, workspace = workspaceId, session = sessionId) {
  return pendingApprovals(page, workspace, session)
    .then((rows) => rows.filter((a) => a.capability === 'account_login'));
}

// -----------------------------------------------------------------------------
// Node setup, shared by both describes
//
// Both run on ONE node and ONE database (the file-level `beforeAll` above), so
// everything here is idempotent: the second describe must be able to run after
// the first without redeploying a service or reinstalling an app.
// -----------------------------------------------------------------------------

/// Installs Code Studio, or enables the instance that is already there.
///
/// A native APP behind the app gate: boot reconciles its PACKAGE into the
/// catalog but never installs an instance, so on a fresh node every one of its
/// request families answers `AppUnavailable` until somebody installs it - the
/// same install the Addons screen performs.
async function installCodeStudio(page) {
  const existing = await page.evaluate(async () => {
    const { ApiBinary } = await import('/js/protocol/api-binary-shim.js');
    const rows = await ApiBinary.list('addonsListRequest', { arrayKey: 'addons' });
    return (rows ?? []).find((a) => (a.packageId) === 'code-studio') ?? null;
  });
  if (!existing) {
    await installAddonInstance(page, {
      packageId: 'code-studio', displayName: 'Code Studio', permissions: [],
    });
    return true;
  }
  // The value is written unconditionally rather than read off the row: the
  // handler treats the same value twice as an explicit no-op, so this cannot
  // restart a running app, while a spec reading `is_enabled` for itself would
  // be a second definition of what "installed but off" looks like. An instance
  // lands disabled, and the app gate refuses a disabled app.
  await api(page, 'addonToggleRequest', {
    addonId: existing.addonId, enabled: true,
  });
  return false;
}

/// Deploys the scripted model if this node has none, then returns the catalogue
/// name the agents are bound to. A provider for the ORCHESTRATOR only - the CLI
/// child never asks a language model.
async function provisionModel(page) {
  const listed = await api(page, 'serviceListRequest');
  const running = (listed?.services ?? []).some(
    (s) => (s.engineId) === 'openai-compatible'
      && /running|degraded/.test(String(s.status ?? '')),
  );
  if (!running) {
    const nodes = await api(page, 'meshNodeListRequest');
    const nodeId = (nodes?.nodes ?? [])[0]?.nodeId ?? '';
    await api(page, 'serviceManifestDeployRequest', {
      engineId: 'openai-compatible',
      deployMethod: 'external',
      nodeId,
      configJson: JSON.stringify({
        base_url: model.baseUrl, api_key: 'k', auth_mode: 'api', model_repo: 'harness-test',
      }),
    });
    await expect.poll(async () => {
      const body = await api(page, 'serviceListRequest');
      return (body?.services ?? []).find(
        (s) => (s.engineId) === 'openai-compatible',
      )?.status ?? 'missing';
    }, { timeout: 60_000 }).toMatch(/running|degraded/);
  }

  let modelName = '';
  await expect.poll(async () => {
    const models = await api(page, 'modelListRequest');
    modelName = (models?.models ?? [])
      .map((m) => m.modelName)
      .find((n) => String(n).includes('harness-test')) ?? '';
    return modelName;
  }, { timeout: 90_000, message: 'the scripted model never reached the catalogue' })
    .toBeTruthy();
  return modelName;
}

/// Binds every `code-*` agent to `modelName` and the named agent to `runtime`,
/// as a full read-modify-upsert over the roster the node shipped.
///
/// Returns the agent id, which is how a run of that agent is picked out of the
/// session's run list - the graph spawns a planner and a critic too, so "the
/// implementer's run" is a filter by agent and not "the first child".
async function bindAgents(page, { modelName, runtime, name = 'code-implementer' }) {
  const listResp = await api(page, 'agentsListRequest', {});
  const agents = JSON.parse(listResp?.agentsJson ?? '[]');
  let agentId = '';
  for (const a of agents.filter((x) => String(x.name ?? '').startsWith('code-'))) {
    const d = await api(page, 'agentsDetailRequest', { agentId: a.id });
    const agent = JSON.parse(d?.agentJson ?? '{}');
    // `agents.model` is a NOT NULL-shaped field every agent carries and a fresh
    // install leaves empty.
    agent.model = modelName;
    if (agent.name === name) {
      agentId = a.id;
      agent.runtime = runtime;
    }
    await api(page, 'agentsUpsertRequest', { agentJson: JSON.stringify(agent) });
  }
  expect(agentId, `no ${name} in the seeded roster`).toBeTruthy();
  // The node really stored it - a screen that showed a CLI runtime over a plain
  // LLM agent would fail at the first turn for an unrelated reason.
  expect(JSON.parse(dbAgentRuntime(name))).toEqual(runtime);
  return agentId;
}

/// Lets the signed-in person create workspaces: creating one needs a per-user
/// grant, and the operator here is the admin.
async function grantWorkspaceCreator(page) {
  const me = await api(page, 'authMeRequest');
  const users = await api(page, 'usersListRequest');
  const mine = (users?.users ?? []).find((u) => (u.username ?? '') === (me?.username ?? 'admin'));
  await api(page, 'codeStudioWorkspaceCreatorGrantSetRequest', {
    userId: mine?.id ?? mine?.userId, granted: true,
  });
}

/// Enters Code Studio and stops on its list. Its tile is server-driven
/// (`data-target` = route id, `data-kind` = native) and NOT one of the
/// hardcoded `data-route` tiles in the module.
async function openStudio(page) {
  await page.goto(`${baseUrl(PORT)}/`);
  await openFromMenu(page, 'apps-home');
  await page.locator('[data-target="code-studio"][data-kind="native"]').first().click();
  await page.waitForSelector('#cs-new, #cs-empty-new, #cs-table-host', { timeout: 30_000 });
}

/// Walks the wizard and returns the workspace id once the node reports it
/// `active`. The status is read from the listing rather than from the screen:
/// what the screen shows after a create is a projection of that row.
async function createWorkspace(page, name) {
  await page.locator('#cs-new, #cs-empty-new').first().click();
  await page.locator('#cs-wz-name input').first().fill(name);
  await page.locator('[data-action="next"]').first().click();
  await page.locator('[data-action="next"]').first().click();
  await page.locator('[data-action="next"]').first().click();

  let id = '';
  await expect.poll(async () => {
    const body = await api(page, 'codeStudioWorkspacesListRequest', {});
    const ws = (body?.workspaces ?? []).find((w) => w.name === name);
    if (ws) id = ws.id ?? ws.workspaceId ?? id;
    return ws?.status ?? 'missing';
  }, { timeout: 60_000 }).toBe('active');
  return id;
}

/// Opens a workspace. That opens its CHAT: the screen resumes the most recent
/// session, or creates one and enters it (`code-studio.js::goto` →
/// `openWorkspaceChat`). The session view is the destination of this click, not
/// a wizard step, so the session is read back from the listing.
async function openWorkspace(page, name) {
  await page.locator(`text=${name}`).first().click();
  await page.waitForSelector('#cs-session-view', { state: 'visible', timeout: 60_000 });
}

/// The session the console entered, read from the listing it will draw from.
async function currentSession(page, workspace) {
  let id = '';
  await expect.poll(async () => {
    const sessions = await api(page, 'codeStudioSessionsListRequest', { workspaceId: workspace });
    id = (sessions?.sessions ?? [])[0]?.id ?? (sessions?.sessions ?? [])[0]?.sessionId ?? '';
    return id;
  }, { timeout: 30_000, message: 'no session reached the listing' })
    .toBeTruthy();
  return id;
}

// =============================================================================

test.describe('C01 w Code Studio - brak konta zatrzymuje delegację', () => {
  test('przygotowanie: model, agent CLI na koncie użytkownika, workspace i sesja', async ({ page }) => {
    test.setTimeout(240_000);
    await prepare(page);
    await loginAsAdmin(page, { port: PORT });
    await installCodeStudio(page);
    const modelName = await provisionModel(page);

    // The delegated agent runs on the CLI, on the account of WHOEVER runs the
    // session. `mode="user"` is what makes the refusal a question for the
    // person at the console instead of a broken organisation binding.
    implementerAgentId = await bindAgents(page, {
      modelName,
      runtime: { kind: 'cli', engine: 'claude-code', model: 'sonnet', account: { mode: 'user' } },
    });

    await grantWorkspaceCreator(page);
    await openStudio(page);
    workspaceId = await createWorkspace(page, WORKSPACE);
    await openWorkspace(page, WORKSPACE);
    sessionId = await currentSession(page, workspaceId);
  });

  test('brak konta parkuje przebieg na karcie, a odmowa kończy go powodem C01', async ({ page }) => {
    test.setTimeout(TURN_TIMEOUT + 180_000);
    await prepare(page);
    await loginAsAdmin(page, { port: PORT });
    // Same entry point as the first test: the workspace reopens on the session
    // the previous test created.
    await openStudio(page);
    await openWorkspace(page, WORKSPACE);

    const composer = page.locator('#cs-session-view textarea').first();
    await composer.fill(TASK);
    await composer.press('Enter');

    // ---------------------------------------------------------------------
    // 1. The card. It is built from the approvals poll alone, so waiting for
    //    it in the DOM also proves the row the server wrote is readable by the
    //    console - not merely that a request was made.
    // ---------------------------------------------------------------------
    const card = page.locator('#cs-session-view [data-answer]:not([hidden])');
    const connect = card.locator('[data-action="answer-login"]');
    const cancel = card.locator('[data-action="answer-deny"]');
    await connect.waitFor({ state: 'visible', timeout: TURN_TIMEOUT });

    // The two rows ARE the card: connect (key 1) and stop (key 2), with no
    // scope picker and no counter, because nothing is being granted.
    await expect(connect).toHaveAttribute('marker', '1');
    await expect(cancel).toHaveAttribute('marker', '2');
    await expect(card.locator('.cs-answer-head')).toContainText('Wymagane konto');
    await expect(connect).toHaveAttribute('label', /Połącz konto Claude Code/);
    await expect(cancel).toHaveAttribute('label', 'Anuluj to zadanie');
    // `who` names the agent, the application and the binding that was refused.
    await expect(card.locator('.cs-answer-head .who')).toContainText('code-implementer');
    await expect(card.locator('.cs-answer-head .who')).toContainText('Claude Code');
    await expect(card.locator('.cs-answer-head .who')).toContainText('konto użytkownika');
    // The account-less wording, not the relogin one: this person has no account
    // for the engine at all, so "sign in again" would send them at the wrong
    // remedy. Both come from the same key family and both are one string away.
    const question = await card.locator('.cs-answer-q').textContent();
    expect(question).toContain('Claude Code');
    expect(question).not.toContain('Zaloguj się ponownie');

    // ---------------------------------------------------------------------
    // 2. What the SERVER wrote. The card is a projection of this row, so the
    //    row is where the question has to be complete.
    // ---------------------------------------------------------------------
    await expect.poll(async () => (await pendingAccounts(page)).length, {
      timeout: 30_000,
      message: 'the console shows a card the node does not have pending',
    }).toBeGreaterThan(0);

    const open = await pendingAccounts(page);
    expect(open, 'expected exactly one open account card').toHaveLength(1);
    const row = open[0];
    expect(row.capability).toBe('account_login');
    expect(row.mandatoryInteractive, 'the account card is not a permission').toBe(false);
    // Field by field: the decoder yields exactly the wire fields, and the
    // description is a nested struct, so each field is asserted on its own.
    expect(row.account, 'the card description did not travel on the row').toBeTruthy();
    expect(row.account.engineId).toBe('claude-code');
    expect(row.account.engineName).toBe('Claude Code');
    expect(row.account.mode).toBe('user');
    expect(row.account.agentName).toBe('code-implementer');
    // No personal account exists, so there is no id and no name to offer -
    // that absence IS the difference between "connect one" and "sign in again".
    expect(row.account.accountId ?? null).toBeNull();
    expect(row.account.accountName ?? null).toBeNull();

    // ---------------------------------------------------------------------
    // 3. A grant is not an answer. `account_login` is answered by connecting
    //    the account, so every standing scope is refused at the write rather
    //    than silently ignored - and the refusal names the remedy.
    // ---------------------------------------------------------------------
    for (const decision of ['allow_once', 'allow_for_run', 'allow_for_session', 'always']) {
      const refused = await api(page, 'codeStudioApprovalDecideRequest', {
        ...scope(), approvalId: row.approvalId, decision,
      }).then(() => null, (err) => String(err?.message ?? err));
      expect(refused, `'${decision}' was accepted for an account card`).toBeTruthy();
      expect(refused).toContain('account_login');
      expect(refused).toContain('connecting the account');
      // Still open: a refused decision must not have settled the row. Counted
      // rather than hard-coded, so an extra question raised by something else
      // in the turn cannot make this pass or fail for the wrong reason.
      expect(await pendingAccounts(page), `'${decision}' settled the account card`)
        .toHaveLength(1);
    }

    // ---------------------------------------------------------------------
    // 4. The person stops the turn - the click a real operator makes.
    //    `answer-login` (row 1) starts a vendor sign-in on the node and is
    //    deliberately NOT clicked: this suite must not reach a provider, and
    //    that branch's browser flow is exactly what A02 covers elsewhere.
    // ---------------------------------------------------------------------
    await cancel.click();

    // The row settles, so the card goes away on the next poll.
    await expect.poll(async () => (await pendingAccounts(page)).length, {
      timeout: 60_000,
      message: 'the card stayed pending after the operator stopped it',
    }).toBe(0);
    await expect(connect).toHaveCount(0);

    // ---------------------------------------------------------------------
    // 5. The parked run settles as failed, and the run list carries the C01
    //    reason: the timeline owns it (§13.3), and a bare 'failed' would send
    //    the operator to a SQL client to find out why.
    //    The run is picked by AGENT, not as "the first child": the graph spawns
    //    a planner and a critic before it ever reaches the implementer.
    // ---------------------------------------------------------------------
    let child = null;
    await expect.poll(async () => {
      const body = await api(page, 'codeStudioSessionRunsRequest', scope());
      child = (body?.runs ?? []).find(
        (r) => (r.parentRunId)
          && (r.agentId) === implementerAgentId,
      );
      return child?.status ?? 'missing';
    }, { timeout: 90_000, message: 'the delegated run never settled after the deny' })
      .toBe('failed');
    expect(child.note, 'the failed run carries no reason').toBeTruthy();
    expect(child.note).toContain('could not be delegated (C01)');
    expect(String(child.note)).toContain('Claude Code');
    // C02's absence rule: a run with no `cli_instances` row names no account.
    // The delegation never started a CLI, so a chip here would be a fabrication.
    expect(child.account, 'a run that never started a CLI named an account')
      .toBeFalsy();

    // ---------------------------------------------------------------------
    // 6. The same facts in the node's own database - the run row, the refusal
    //    that ended it, and the approval row the click settled.
    // ---------------------------------------------------------------------
    await expect.poll(() => dbSessionRuns().length).toBeGreaterThan(1);
    const runs = dbSessionRuns();
    // Exactly ONE run for the CLI agent, and it is the delegated one. The graph
    // spawns other roles (planner, critic, tester) in the same session, so the
    // filter is by agent: "there is exactly one implementer run" is the fact,
    // "there is exactly one subagent row" would be a lie about the pipeline.
    const spawned = runs.filter((r) => r.parent_run_id && r.agent_id === implementerAgentId);
    expect(spawned, 'no delegated run row in the workspace database').toHaveLength(1);
    expect(spawned[0].kind).toBe('subagent');
    expect(spawned[0].trigger).toBe('agent_spawn');
    expect(spawned[0].status).toBe('failed');
    // The root run is the operator's own turn, and the CLI run `delegate_cli`
    // opens (kind='cli') was never created - that row is written only after the
    // account resolves, which is the whole point of the card.
    expect(runs.filter((r) => r.kind === 'cli')).toHaveLength(0);
    expect(runs.filter((r) => r.kind === 'root')).toHaveLength(1);

    const accounts = dbApprovals().filter((a) => a.capability === 'account_login');
    expect(accounts, 'no account question row in the workspace database').toHaveLength(1);
    expect(accounts[0].status).toBe('decided');
    expect(accounts[0].decision).toBe('deny');
    // The target is the engine: "this run has no account for claude-code" is the
    // question, and a row that named no target could not be read back.
    expect(accounts[0].target_pattern).toBe('claude-code');
    expect(accounts[0].decided_by, 'the decision is attributed to a person').toBeTruthy();
    expect(JSON.parse(accounts[0].account_json)).toEqual({
      engine_id: 'claude-code',
      engine_name: 'Claude Code',
      mode: 'user',
      agent_name: 'code-implementer',
      account_id: null,
      account_name: null,
    });
    // Nothing else was left hanging: a row still `pending` after the turn ended
    // is a question nobody can answer any more.
    expect(dbApprovals().filter((a) => a.status === 'pending')).toHaveLength(0);
  });
});

// =============================================================================
// The other half of C01, and C02's positive chip
//
// Same node, same database, same serial file. What changes is the agent's
// engine: `code-implementer` is bound to `codex`, and the stand-in CLI occupies
// the path the node's own managed-CLI check reads. Nothing below stubs the
// product - the sign-in, the credential adoption and the CLI turn all run the
// node's own code, on a program the node reaches exactly the way it reaches the
// vendor's (`services/agent_runtime.rs::start_bridge` puts the engine's `bin/`
// FIRST on the PATH the bridge runs with).
// =============================================================================

// =============================================================================
// The SHARED (global) account variant of C01 - a card an administrator can
// resolve, and the same card with the sign-in row withheld from anyone else.
//
// Same node, same database, same serial file. `code-implementer` is rebound a
// third time, to a `mode="global"` account: one that exists, is granted to the
// whole organisation, and deliberately carries NO credential, so
// `resolve_run_account` reaches `AccountRefusal::CredentialMissing` - the SAME
// refusal `describe`s above reach through `mode="user"`, but reached here only
// past the grant check `global_account()` performs first. That grant check is
// exactly what needed the principal's `org_id`, and is what a regression of
// today's fix (`agents/run_manager.rs` carrying `principal.org_id` into the
// delegated run) would break again.
// =============================================================================
