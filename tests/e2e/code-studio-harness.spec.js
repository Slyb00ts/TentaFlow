// =============================================================================
// File: tests/e2e/code-studio-harness.spec.js
// Description: End-to-end check of the WHOLE Code Studio harness, driven from
//              the browser exactly like an operator drives it: create a
//              workspace, open a session, tell the agent to write a program,
//              watch the tool calls land, then review and commit the result.
//
//              The model is scripted (helpers/scripted-model.js) so the turn is
//              deterministic. Everything BELOW the model is real: the flow
//              engine runs the code harness, tool_exec dispatches core.* tools,
//              the PEP gates them, the file is really written into the session
//              worktree, python really runs it, the patch set is real and the
//              commit is assembled by the git broker from the accepted blobs.
//
//              A failure here means the harness is broken, not the model.
// =============================================================================

const { test, expect } = require('@playwright/test');
const {
  startBinary,
  stopBinary,
  waitForServer,
  binaryExists,
} = require('./helpers/spawn');
const { loginAsAdmin } = require('./helpers/auth');
const { openSession: openSessionOf } = require('./helpers/code-studio');
const { startLiveModel, liveModelRequested } = require('./helpers/live-model');
const {
  startScriptedModel, helloWorldScript, enforcedPipelineScripts,
} = require('./helpers/scripted-model');

const PORT = 18111;
const DB = '/tmp/e2e-code-studio.db';
const WORKSPACE = `harness-${Date.now().toString(36)}`;
const PROGRAM = 'hello.py';
const PRINTED = 'Witaj z Code Studio';

let proc;
let model;
// Resolved as the suite walks forward; the scoped protocol calls need both.
let workspaceId = '';
let sessionId = '';

test.describe.configure({ mode: 'serial' });

test.beforeAll(async () => {
  if (!binaryExists()) {
    test.skip(true, 'tentaflow binary not built - run cargo build (debug is enough)');
  }
  // TF_E2E_MODEL_URL swaps the fixed script for a REAL model server. The
  // proxy records the same `calls` the script did, so every assertion below
  // keeps its meaning - only now the decisions are the model's, not ours.
  model = liveModelRequested()
    ? startLiveModel()
    : startScriptedModel({
      scripts: [
        { match: 'Jesteś agentem programistycznym',
          steps: helloWorldScript({ path: PROGRAM, message: PRINTED }) },
        ...enforcedPipelineScripts(),
      ],
    });
  if (model.live) {
    console.log(`[e2e] LIVE model: ${model.upstream.base} (${model.upstream.model || 'default alias'})`);
  }
  proc = startBinary({ port: PORT, db: DB, rustLog: process.env.RUST_LOG ?? 'warn' });
  await waitForServer(PORT);
});

test.afterAll(async () => {
  stopBinary(proc);
  model?.stop();
  await new Promise((r) => setTimeout(r, 1500));
});

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

// Calls the binary protocol from page context through the same shim the
// dashboard uses, so the test exercises the real wire rather than a side door.
// Unit requests (`meshNodeListRequest`) encode as (correlationId, sequence) and
// must go through `one()`; passing them a payload shifts the sequence argument
// and the codec dies converting an object to BigInt.
async function api(page, action, payload) {
  return page.evaluate(async ([a, p]) => {
    const { ApiBinary } = await import('/js/protocol/api-binary-shim.js');
    return p === null ? ApiBinary.one(a) : ApiBinary.action(a, p);
  }, [action, payload === undefined ? null : payload]);
}

// Registers the scripted endpoint as an `openai-compatible` external provider -
// the same call the deploy wizard makes (engine-deploy-wizard.js:3379).
async function registerScriptedProvider(page) {
  const nodes = await api(page, 'meshNodeListRequest');
  const first = (nodes?.nodes ?? [])[0] ?? {};
  const nodeId = first.nodeId ?? '';

  const res = await api(page, 'serviceManifestDeployRequest', {
    engineId: 'openai-compatible',
    deployMethod: 'external',
    nodeId,
    configJson: JSON.stringify({
      base_url: model.baseUrl,
      api_key: 'harness-test-key',
      auth_mode: 'api',
      model_repo: 'harness-test',
    }),
  });
  expect(res?.deployId, 'provider deploy returned no id').toBeTruthy();
}

/// Points the PINNED harness at the plain tool loop, the way an operator would:
/// by deleting the pipeline blocks in the graph, which is the seam the product
/// deliberately offers instead of a setting (`resolve_harness_flow`).
///
/// A session pins `cs-harness-critic`, the enforced pipeline - planner, critic,
/// implementer, tester, critic. That is five sub-runs per user turn, and it is
/// built for a strong cloud model: measured against a local 27B it ran 60 model
/// calls and started 12 sub-runs in 30 minutes without settling, so a test that
/// waits for a turn to finish would never finish either. The product keeps the
/// pipeline; this suite verifies the harness itself over the plain loop, with
/// the end-of-turn review wired straight behind the persisted turn.
async function usePlainHarness(page) {
  if (!liveModelRequested()) return;
  const pinned = await api(page, 'flowGetRequest', { flowId: 'cs-harness-critic' }).catch(() => null);
  const json = pinned?.flow?.flowJson ?? pinned?.flowJson;
  if (!json) {
    console.warn('[e2e] cs-harness-critic not found - the pinned pipeline stays in place');
    return;
  }
  const graph = JSON.parse(json);
  const pipeline = new Set(
    graph.nodes.filter((n) => n.id === 'd1' || n.region === 'plan_review' || n.region === 'build_review')
      .map((n) => n.id),
  );
  graph.nodes = graph.nodes.filter((n) => !pipeline.has(n.id));
  graph.edges = graph.edges.filter((e) => !pipeline.has(e.from_node) && !pipeline.has(e.to_node));
  graph.edges.push({ from_node: 'p1', to_node: 'r1' });
  await api(page, 'flowUpdateRequest', { flowId: 'cs-harness-critic', flowJson: JSON.stringify(graph) })
    .catch((e) => console.warn('[e2e] could not repoint the pinned harness:', String(e)));
}

// Re-opens the workspace and its session; every test gets a fresh page. Clicking
// the workspace re-enters its most recent open session, so no test starts a new run.
async function openSession(page) {
  sessionId = await openSessionOf(page, PORT, { workspaceName: WORKSPACE, workspaceId });
}

// ---------------------------------------------------------------------------
// The run
// ---------------------------------------------------------------------------

test.describe('Code Studio - cały harness od promptu do commita', () => {
  test('rejestruje skryptowany model jako dostawcę zewnętrznego', async ({ page }) => {
    await loginAsAdmin(page, { port: PORT });
    await registerScriptedProvider(page);
    await usePlainHarness(page);

    // The provider must become reachable, otherwise the agent turn later fails
    // for a reason that has nothing to do with the harness.
    await expect.poll(async () => {
      const body = await api(page, 'serviceListRequest');
      const svc = (body?.services ?? []).find(
        (s) => (s.engineId) === 'openai-compatible',
      );
      return svc?.status ?? 'missing';
    }, { timeout: 60_000, message: 'scripted provider never came up' }).toMatch(/running|degraded/);
  });

  test('świeża instalacja: agent rusza bez ręcznego przypisania modelu', async ({ page }) => {
    await loginAsAdmin(page, { port: PORT });

    // Regression for the "first turn of a fresh install dies" defect: the seed
    // leaves every code agent with model = NULL and the llm block carries none
    // of its own, so before the fix the first session failed with
    //   "llm adapter: no model - node config 'model' nor envelope.meta['model']"
    // agent_context now falls back to the platform default, so we deliberately
    // do NOT bind a model here - the turn in the next test must work anyway.
    const listResp = await api(page, 'agentsListRequest', {});
    const agents = JSON.parse(listResp?.agentsJson ?? '[]');
    const codeAgents = agents.filter((a) => String(a.name ?? '').startsWith('code-'));
    expect(codeAgents.length, 'no seeded code-* agents').toBeGreaterThan(0);
    for (const a of codeAgents) {
      expect(a.model ?? '', `${a.name} unexpectedly ships with a model`).toBe('');
    }

    // …and a model IS available on the node, which is what the fallback picks.
    const models = await api(page, 'modelListRequest');
    expect((models?.models ?? []).length, 'no model on the node to fall back to')
      .toBeGreaterThan(0);
  });

});
