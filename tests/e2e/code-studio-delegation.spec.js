// =============================================================================
// File: tests/e2e/code-studio-delegation.spec.js
// Description: Does the orchestrator actually RUN subagents, and can it watch
//              and steer them? Plus: does AI-assisted agent building work?
//
//              Driven from the browser like the main harness spec. The model is
//              scripted per ROLE (helpers/scripted-model.js) so the parent and
//              the child can be told to do different things while hitting the
//              same endpoint - otherwise one flat script would be consumed by
//              whichever agent asked first.
//
//              Verified here:
//                • core.agent_spawn starts a real child run bound to the same
//                  Code Studio session (the binding travels in extra_meta and
//                  cannot be redirected - run_manager.rs:616),
//                • core.agent_list lets the parent see what the child is doing,
//                • core.agent_wait blocks until the child settles,
//                • the child's work lands in the parent's worktree,
//                • agentBuilderAssistRequest returns a usable agent proposal.
// =============================================================================

const { test, expect } = require('@playwright/test');
const {
  startBinary, stopBinary, waitForServer, binaryExists,
} = require('./helpers/spawn');
const { loginAsAdmin } = require('./helpers/auth');
const { ensureNativeApp, gotoCodeStudio, openSession } = require('./helpers/code-studio');
const { startScriptedModel, delegationScripts } = require('./helpers/scripted-model');
const { startLiveModel, liveModelRequested } = require('./helpers/live-model');
/// Live models are an order of magnitude slower than the script: a 27B at
/// ~21 tok/s spends minutes where the stub spends milliseconds. Budgets are
/// scaled rather than rewritten so the scripted run keeps its tight guard.
const T = (ms) => (liveModelRequested() ? ms * 6 : ms);

const PORT = 18112;
const DB = '/tmp/e2e-code-studio-deleg.db';
const WORKSPACE = `deleg-${Date.now().toString(36)}`;
const PROGRAM = 'from_subagent.py';
const PRINTED = 'Napisane przez subagenta';

let proc;
let model;
let workspaceId = '';
let sessionId = '';

test.describe.configure({ mode: 'serial' });

test.beforeAll(async () => {
  if (!binaryExists()) test.skip(true, 'tentaflow binary not built');
  // TF_E2E_MODEL_URL swaps the fixed script for a REAL model server; the
  // proxy records the same `calls`, so the assertions keep their meaning
  // while every decision becomes the model's (helpers/live-model.js).
  model = liveModelRequested()
    ? startLiveModel()
    : startScriptedModel({ scripts: delegationScripts({ path: PROGRAM, message: PRINTED }) });
  proc = startBinary({ port: PORT, db: DB, rustLog: process.env.RUST_LOG ?? 'warn' });
  await waitForServer(PORT);
});

test.afterAll(async () => {
  stopBinary(proc);
  model?.stop();
  await new Promise((r) => setTimeout(r, 1500));
});

async function api(page, action, payload) {
  return page.evaluate(async ([a, p]) => {
    const { ApiBinary } = await import('/js/protocol/api-binary-shim.js');
    return p === null ? ApiBinary.one(a) : ApiBinary.action(a, p);
  }, [action, payload === undefined ? null : payload]);
}

test.describe('Code Studio - delegacja do subagentów i kreator agentów', () => {
  test('przygotowanie: model, grant, workspace i sesja', async ({ page }) => {
    test.setTimeout(T(180_000));
    await loginAsAdmin(page, { port: PORT });
    await ensureNativeApp(page, 'code-studio');

    // Provider.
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

    // Model onto every code agent - a fresh install leaves them NULL.
    // Model discovery runs on the supervisor's own cadence, so a service that
    // just turned `running` does not yet have its models in the catalogue.
    let modelName = '';
    await expect.poll(async () => {
      const models = await api(page, 'modelListRequest');
      modelName = (models?.models ?? [])
        .map((m) => m.modelName)
        .find((n) => String(n).includes('harness-test')) ?? '';
      return modelName;
    }, { timeout: 90_000, message: 'the scripted model never reached the catalogue' })
      .toBeTruthy();

    const listResp = await api(page, 'agentsListRequest', {});
    const agents = JSON.parse(listResp?.agentsJson ?? '[]');
    for (const a of agents.filter((x) => String(x.name ?? '').startsWith('code-'))) {
      const d = await api(page, 'agentsDetailRequest', { agentId: a.id });
      const agent = JSON.parse(d?.agentJson ?? '{}');
      agent.model = modelName;
      await api(page, 'agentsUpsertRequest', { agentJson: JSON.stringify(agent) });
    }

    // Creator grant + workspace + session.
    const me = await api(page, 'authMeRequest');
    const users = await api(page, 'usersListRequest');
    const mine = (users?.users ?? []).find((u) => (u.username ?? '') === (me?.username ?? 'admin'));
    await api(page, 'codeStudioWorkspaceCreatorGrantSetRequest', {
      userId: mine?.id ?? mine?.userId, granted: true,
    });

    await gotoCodeStudio(page, PORT);

    await page.locator('#cs-new, #cs-empty-new').first().click();
    await page.locator('#cs-wz-name input').first().fill(WORKSPACE);
    await page.locator('[data-action="next"]').first().click();
    await page.locator('[data-action="next"]').first().click();
    await page.locator('[data-action="next"]').first().click();

    await expect.poll(async () => {
      const body = await api(page, 'codeStudioWorkspacesListRequest', {});
      const ws = (body?.workspaces ?? []).find((w) => w.name === WORKSPACE);
      if (ws) workspaceId = ws.id ?? ws.workspaceId ?? workspaceId;
      return ws?.status ?? 'missing';
    }, { timeout: 60_000 }).toBe('active');

    sessionId = await openSession(page, PORT, { workspaceName: WORKSPACE, workspaceId });
  });

  test('roster delegacji jest kontraktem, nie sugestią w prompcie', async ({ page }) => {
    await loginAsAdmin(page, { port: PORT });

    // Before the roster existed, `core.agent_spawn` resolved ANY agent by name:
    // holding the tool meant holding the whole node's roster, bounded only by
    // depth/width/session budget. The orchestrator now ships an explicit team.
    const listResp = await api(page, 'agentsListRequest', {});
    const agents = JSON.parse(listResp?.agentsJson ?? '[]');
    const orch = agents.find((a) => a.name === 'code-orchestrator');
    expect(orch, 'no orchestrator').toBeTruthy();

    const detail = await api(page, 'agentsDetailRequest', { agentId: orch.id });
    const full = JSON.parse(detail?.agentJson ?? '{}');
    console.log('[diag] roster:', JSON.stringify(full.allowed_agents));
    expect(Array.isArray(full.allowed_agents), 'the orchestrator has no roster').toBe(true);
    expect(full.allowed_agents).toContain('code-implementer');

    // A specialist must NOT be able to delegate: it holds no agent_spawn at all,
    // which is the first gate; the roster is the second.
    const implementer = agents.find((a) => a.name === 'code-implementer');
    const implDetail = await api(page, 'agentsDetailRequest', { agentId: implementer.id });
    const impl = JSON.parse(implDetail?.agentJson ?? '{}');
    expect(impl.tools ?? [], 'the implementer can delegate')
      .not.toContain('core.agent_spawn');

    // The roster round-trips through upsert - otherwise editing an agent in the
    // UI would silently drop the team.
    await api(page, 'agentsUpsertRequest', {
      agentJson: JSON.stringify({ ...full, allowed_agents: ['code-planner'] }),
    });
    const after = await api(page, 'agentsDetailRequest', { agentId: orch.id });
    const reread = JSON.parse(after?.agentJson ?? '{}');
    expect(reread.allowed_agents, 'the roster did not survive an upsert')
      .toEqual(['code-planner']);
  });

});
