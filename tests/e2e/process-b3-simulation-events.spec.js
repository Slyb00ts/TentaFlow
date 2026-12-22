// =============================================================================
// File: tests/e2e/process-b3-simulation-events.spec.js
// Description: Messages and event races in a simulated run (BPMN B3.7b) in the
//              designer against a real node. A process that waits for a message
//              is answered from the pick list of open waits; the message is
//              queued, the next Advance delivers it and the trace says so. A
//              message with the wrong correlation key stays queued and the wait
//              stays open. Invalid payload JSON is told in the form and sends
//              nothing. A race between a message and a timer is won by the
//              timer when the virtual clock moves on.
// =============================================================================

const path = require('path');
const fs = require('fs');
const { test, expect } = require('@playwright/test');
const { startBinary, stopBinary, waitForServer, binaryExists, renderConfig } = require('./helpers/spawn');
const { loginAsAdmin } = require('./helpers/auth');
const { collectConsoleErrors, diagnostics } = require('./helpers/addon-setup');

const BASE_PORT = 18495;
const RUNTIME = path.join(__dirname, '../../.runtime/e2e-process-b3-simulation-events');

let PORT;
let proc;
let messageId;
let raceId;
let timerId;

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
  const ids = await page.evaluate(async () => {
    const { ApiBinary } = await import('/js/protocol/api-binary-shim.js');
    const { emptyProcessModel } = await import('/js/modules/flows-builder/bpmn.js');
    const catchNode = { id: 'Catch_1', name: 'Wait for payment', kind: { MessageCatch: {
      messageRef: 'Message_1', correlationExpression: "'PO-7'", outputMapping: {} } } };
    const build = (nodes, flows, timed = false, messaged = true) => {
      const model = emptyProcessModel();
      if (timed) model.timerTimezone = 'UTC';
      if (messaged) model.messages = [{ messageId: 'Message_1', name: 'order_paid' }];
      model.nodes = [model.nodes[0], ...nodes, model.nodes[1]];
      model.sequenceFlows = flows.map(([id, from, to]) => ({ id, sourceId: from, targetId: to, condition: null }));
      const x = new Map(model.nodes.map((node, index) => [node.id, 40 + index * 150]));
      model.diagram = {
        shapes: model.nodes.map((node) => ({ elementId: node.id, x: x.get(node.id), y: node.id === 'Timer_1' ? 300 : 160, width: node.id === 'Start' || node.id === 'End' ? 56 : 120, height: node.id === 'Start' || node.id === 'End' ? 56 : 72 })),
        edges: model.sequenceFlows.map((flow) => ({ sequenceFlowId: flow.id,
          waypoints: [{ x: x.get(flow.sourceId) + 60, y: 190 }, { x: x.get(flow.targetId), y: 190 }] })),
      };
      return model;
    };
    const create = async (name, model) => {
      const saved = await ApiBinary.one('processDefinitionSaveRequest', {
        commandId: crypto.randomUUID(), definitionId: null, expectedRevision: 0, name, description: '', model,
      });
      const id = saved.definition.definitionId;
      await ApiBinary.one('processDefinitionPublishRequest', {
        commandId: crypto.randomUUID(), definitionId: id, expectedRevision: saved.definition.draftRevision,
      });
      return id;
    };
    const message = await create('B3 simulation message', build([catchNode], [['F_1', 'Start', 'Catch_1'], ['F_2', 'Catch_1', 'End']]));
    const race = await create('B3 simulation race', build([
      { id: 'Race_1', name: 'First event', kind: 'EventBasedGateway' }, catchNode,
      { id: 'Timer_1', name: 'Deadline', kind: { TimerCatch: { timer: { Duration: { seconds: 5 } } } } },
    ], [['F_1', 'Start', 'Race_1'], ['F_2', 'Race_1', 'Catch_1'], ['F_3', 'Race_1', 'Timer_1'], ['F_4', 'Catch_1', 'End'], ['F_5', 'Timer_1', 'End']], true));
    const timer = await create('B3 simulation timer', build([
      { id: 'Timer_1', name: 'Two minutes', kind: { TimerCatch: { timer: { Duration: { seconds: 120 } } } } },
    ], [['F_1', 'Start', 'Timer_1'], ['F_2', 'Timer_1', 'End']], true, false));
    return { message, race, timer };
  });
  messageId = ids.message;
  raceId = ids.race;
  timerId = ids.timer;
  await page.close();
});

test.afterAll(async () => {
  stopBinary(proc);
  await new Promise((resolve) => setTimeout(resolve, 1500));
});

test.use({ viewport: { width: 1600, height: 1100 } });

const simulation = (page) => page.locator('tf-window.fb-process-window').last();

async function startSimulation(page, definitionId) {
  await loginAsAdmin(page, { port: PORT });
  await page.evaluate(async (target) => {
    const { openFlowBuilder } = await import('/js/modules/flows-builder.js');
    openFlowBuilder(target, { mode: 'bpmn' });
  }, definitionId);
  await expect(page.locator('.fb-canvas')).toBeVisible({ timeout: 15000 });
  await page.locator('[data-role="more"]').click();
  await expect(page.locator('tf-menu[data-role="more-menu"] .tf-menu.open')).toHaveCount(1);
  await page.locator('tf-menu[data-role="more-menu"] [data-role="simulate"]').click();
  const form = page.locator('tf-window.tf-act-window').last();
  await expect(form.locator('[data-simulation-start]')).toBeVisible({ timeout: 15000 });
  await form.locator('[data-act="submit"]').click();
  await expect(simulation(page).locator('[data-simulation-content]')).toBeVisible({ timeout: 15000 });
  return simulation(page);
}

async function advanceUntil(page, ready) {
  const win = simulation(page);
  for (let attempt = 0; attempt < 12; attempt += 1) {
    if (await ready(win)) return;
    const button = win.locator('[data-simulation-advance]:not([disabled])');
    if (!(await button.count())) break;
    await button.click();
    await page.waitForTimeout(400);
  }
  expect(await ready(win)).toBe(true);
}

test('a message with the wrong correlation key stays queued and the wait stays open', async ({ page }) => {
  test.setTimeout(180000);
  const errors = collectConsoleErrors(page);
  const win = await startSimulation(page, messageId);
  await advanceUntil(page, async (current) => (await current.locator('[data-simulation-subscription]').count()) === 1);
  // A name and key typed by hand (no wait chosen): nobody waits for this key.
  await win.locator('[data-message-field="name"] input').fill('order_paid');
  await win.locator('[data-message-field="key"] input').fill('PO-WRONG');
  await win.locator('[data-simulation-message-send]').click();
  await expect(win.locator('[data-simulation-message]')).toHaveCount(1, { timeout: 15000 });
  await expect(win.locator('[data-simulation-message]')).toHaveAttribute('data-message-status', 'Pending');
  // Nothing waits for this key: the message says so instead of promising a delivery.
  await expect(win.locator('[data-message-pending-hint="none"]')).toContainText('No open wait matches this name and key');
  await expect(win.locator('[data-message-pending-hint="none"]')).not.toContainText('delivers it');
  await expect(win.locator('[data-simulation-subscription]')).toHaveCount(1);
  // The message's lifetime ends with the simulation, so one Advance jumps the clock to the end: Advance is
  // off with its reason, the message can no longer arrive, and the wait is still open.
  await win.locator('[data-simulation-advance]:not([disabled])').click();
  await expect(win.locator('[data-simulation-horizon]')).toBeVisible({ timeout: 15000 });
  await expect(win.locator('[data-simulation-advance]')).toHaveAttribute('disabled', '');
  await expect(win.locator('[data-message-pending-hint="finished"]')).toContainText('will never be delivered');
  await expect(win.locator('[data-simulation-subscription]')).toHaveCount(1);
  await expect(win.locator('[data-simulation-status]')).not.toHaveText('Completed');
  expect(errors, diagnostics(errors, proc)).toEqual([]);
});
