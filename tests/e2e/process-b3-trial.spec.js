// =============================================================================
// File: tests/e2e/process-b3-trial.spec.js
// Description: The trial of a process ("Try out") in the designer against a
//              real node. A process runs script -> Service -> user task: the
//              Service step waits for the author's answer with the input it
//              would have been given, invalid JSON sends nothing, the human
//              verification is approved, a step is taken back and answered
//              again, and the case runs to its end without leaving a run on
//              the node.
// =============================================================================

const path = require('path');
const fs = require('fs');
const { test, expect } = require('@playwright/test');
const { startBinary, stopBinary, waitForServer, binaryExists, renderConfig } = require('./helpers/spawn');
const { loginAsAdmin } = require('./helpers/auth');
const { collectConsoleErrors, diagnostics } = require('./helpers/addon-setup');

const BASE_PORT = 18491;
const RUNTIME = path.join(__dirname, '../../.runtime/e2e-process-b3-trial');
const FLOW_NAME = 'B3 simulation flow';
const PROCESS_NAME = 'B3 simulation process';
const FLOW_GRAPH = JSON.stringify({
  nodes: [
    { id: 'trigger', type: 'trigger', config: {} },
    { id: 'output', type: 'output', config: {} },
  ],
  edges: [{ from: 'trigger', to: 'output', from_port: 'text', to_port: 'text' }],
});

let PORT;
let proc;
let definitionId;

test.beforeAll(async ({ browser }, testInfo) => {
  test.skip(!binaryExists(), 'tentaflow binary not built (set TENTAFLOW_E2E_BINARY)');
  PORT = BASE_PORT + testInfo.workerIndex * 2;
  fs.mkdirSync(RUNTIME, { recursive: true });
  const config = renderConfig(path.join(RUNTIME, `config-${PORT}.toml`), PORT);
  proc = startBinary({
    port: PORT, configFile: config, db: path.join(RUNTIME, `node-${PORT}.db`),
    home: path.join(RUNTIME, `home-${PORT}`),
  });
  await waitForServer(PORT);
  const page = await browser.newPage({ ignoreHTTPSErrors: true });
  await loginAsAdmin(page, { port: PORT });
  definitionId = await page.evaluate(async ({ flowName, graph, processName }) => {
    const { ApiBinary } = await import('/js/protocol/api-binary-shim.js');
    const { emptyProcessModel } = await import('/js/modules/flows-builder/bpmn.js');
    const created = await ApiBinary.one('flowCreateRequest', { name: flowName, description: '', graphJson: graph });
    const flowId = String(created.id ?? created.flowId);
    await ApiBinary.action('flowUpdateRequest', { flowId, status: 'active' });

    // Start -> Script -> Service -> User -> End, each node with its shape so the designer draws it.
    const model = emptyProcessModel();
    model.variables = { value: 1 };
    const place = (id, x) => ({ elementId: id, x, y: 160, width: 120, height: 72 });
    model.nodes = [
      model.nodes[0],
      { id: 'Script_1', name: 'Add one', kind: { ScriptTask: { script: 'vars.value + 1', outputMapping: { answer: 'outputs' } } } },
      { id: 'Service_1', name: 'Check contract', kind: { ServiceTask: { flowId, inputMapping: { seed: 'vars.answer' },
        outputMapping: { service_answer: 'outputs.answer' }, verification: 'Human', timeoutSeconds: 60 } } },
      { id: 'User_1', name: 'Sign off', kind: { UserTask: { assigneeUserId: null, outputMapping: {} } } },
      model.nodes[1],
    ];
    model.sequenceFlows = [
      { id: 'F_1', sourceId: 'Start', targetId: 'Script_1', condition: null },
      { id: 'F_2', sourceId: 'Script_1', targetId: 'Service_1', condition: null },
      { id: 'F_3', sourceId: 'Service_1', targetId: 'User_1', condition: null },
      { id: 'F_4', sourceId: 'User_1', targetId: 'End', condition: null },
    ];
    model.diagram = {
      shapes: [{ elementId: 'Start', x: 40, y: 172, width: 56, height: 56 }, place('Script_1', 140), place('Service_1', 300),
        place('User_1', 460), { elementId: 'End', x: 620, y: 172, width: 56, height: 56 }],
      edges: [['F_1', 96, 140], ['F_2', 260, 300], ['F_3', 420, 460], ['F_4', 580, 620]].map(([id, from, to]) =>
        ({ sequenceFlowId: id, waypoints: [{ x: from, y: 200 }, { x: to, y: 200 }] })),
    };
    const saved = await ApiBinary.one('processDefinitionSaveRequest', {
      commandId: crypto.randomUUID(), definitionId: null, expectedRevision: 0,
      name: processName, description: '', model,
    });
    const id = saved.definition.definitionId;
    await ApiBinary.one('processDefinitionPublishRequest', {
      commandId: crypto.randomUUID(), definitionId: id, expectedRevision: saved.definition.draftRevision, note: 'First version',
    });
    return id;
  }, { flowName: FLOW_NAME, graph: FLOW_GRAPH, processName: PROCESS_NAME });
  await page.close();
});

test.afterAll(async () => {
  stopBinary(proc);
  await new Promise((resolve) => setTimeout(resolve, 1500));
});

test.use({ viewport: { width: 1600, height: 1000 } });

const trial = (page) => page.locator('.os-panel');
const answer = (page) => trial(page).locator('[data-trial-service]');

async function openTrial(page) {
  await loginAsAdmin(page, { port: PORT });
  await page.evaluate((id) => { window.location.hash = `#/flow-builder?flowId=${encodeURIComponent(id)}&mode=bpmn`; }, definitionId);
  await expect(page.locator('.fb-canvas .fb-node')).toHaveCount(5, { timeout: 15000 });
  await page.locator('.os-tools [data-act="simulate"]').click();
  await expect(trial(page).locator('[data-role="trial-step"]')).toBeVisible({ timeout: 15000 });
}

const setEditor = (locator, value) => locator.evaluate((editor, text) => {
  editor.value = text;
  editor.dispatchEvent(new Event('input', { bubbles: true }));
}, value);

test('the author answers a waiting Service step, approves its verification, takes a step back and ends the case', async ({ page }) => {
  test.setTimeout(180000);
  const errors = collectConsoleErrors(page);
  await openTrial(page);
  const panel = trial(page);

  await panel.locator('[data-trial-answer] summary, [data-trial-answer] button').first().click();
  // The input is what the step would have been given: the mapped variables, where the script added one.
  await expect(answer(page)).toBeVisible();
  const input = JSON.parse(await panel.locator('[data-trial-input]').evaluate((editor) => editor.value));
  expect(input.variables).toEqual({ seed: 2 });
  // The step the trial stands at is marked on the diagram.
  await expect(page.locator('.fb-canvas .fb-node[data-node-id="Service_1"]')).toHaveClass(/fb-node--token-active/);

  // Invalid JSON is told in the form and nothing is sent: the step still waits.
  await setEditor(answer(page).locator('[data-answer-field="outputs"]'), '{"answer":');
  await panel.locator('[data-act="trial"][data-id="service"]').click();
  await expect(panel.locator('[data-answer-error="outputs"]')).toHaveAttribute('message', 'Enter valid JSON.');
  await expect(answer(page)).toBeVisible();

  await setEditor(answer(page).locator('[data-answer-field="outputs"]'), '{"answer": 42}');
  await panel.locator('[data-act="trial"][data-id="service"]').click();

  // Human verification asks for a decision, not for a form of outputs.
  const approve = panel.locator('[data-act="trial"][data-id="approve"]');
  await expect(approve).toBeVisible({ timeout: 15000 });
  await expect(panel.locator('[data-trial-outputs]')).toHaveCount(0);
  await approve.click();

  const outputs = panel.locator('[data-trial-outputs]');
  await expect(outputs).toBeVisible({ timeout: 15000 });
  // One step back: the same decision is asked for again.
  await page.locator('.os-tools [data-act="trial-back"]').click();
  await expect(approve).toBeVisible({ timeout: 15000 });
  await approve.click();
  await expect(outputs).toBeVisible({ timeout: 15000 });
  await panel.locator('[data-role="trial-step"] tf-button[variant="primary"]').click();
  await expect(panel.locator('[data-simulation-status="Completed"]')).toBeVisible({ timeout: 15000 });
  await expect(panel.locator('.fb-course li').first()).toContainText('End');

  await panel.locator('[data-act="trial-end"]').click();
  await expect(panel.locator('[data-role="trial-step"]')).toHaveCount(0);
  expect(errors, diagnostics(errors, proc)).toEqual([]);
});
