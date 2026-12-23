// =============================================================================
// File: tests/e2e/process-b4-overlay.spec.js
// Description: Token overlay on the diagram of a real process run (BPMN B4.2)
//              against a real node. The instance window gets a Diagram view
//              next to the lists: a person's task shows its token, a parallel
//              fork shows two tokens and the join waits for the second, a
//              sub-process token opens the sub-process diagram and the
//              breadcrumb leads back, a gateway with no matching path shows an
//              incident on the element. The polling stops once the run is over.
// =============================================================================

const path = require('path');
const fs = require('fs');
const { test, expect } = require('@playwright/test');
const { startBinary, stopBinary, waitForServer, binaryExists, renderConfig } = require('./helpers/spawn');
const { loginAsAdmin } = require('./helpers/auth');
const { collectConsoleErrors, diagnostics } = require('./helpers/addon-setup');

const BASE_PORT = 18505;
const RUNTIME = path.join(__dirname, '../../.runtime/e2e-process-b4-overlay');

let PORT;
let proc;
let ids;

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
  ids = await page.evaluate(async () => {
    const { ApiBinary } = await import('/js/protocol/api-binary-shim.js');
    const { emptyProcessModel } = await import('/js/modules/flows-builder/bpmn.js');

    // Start, the given nodes in a row, End; every node gets a shape. `flows` replaces the default chain.
    const build = (nodes, { flows = null, variables = {}, namespace = 'urn:b4:overlay' } = {}) => {
      const model = emptyProcessModel();
      model.variables = variables;
      model.targetNamespace = namespace;
      model.nodes = [model.nodes[0], ...nodes, model.nodes[1]];
      model.sequenceFlows = (flows ?? model.nodes.slice(1).map((node, index) => [model.nodes[index].id, node.id]))
        .map(([sourceId, targetId, condition = null], index) => ({ id: `F_${index + 1}`, sourceId, targetId, condition }));
      const round = (node) => ['Start', 'End', 'Fork', 'Join', 'Gate'].includes(node.id);
      const place = (layout) => new Map(model.nodes.map((node, index) => [node.id, layout.get(node.id) ?? { x: 40 + index * 160, y: 160 }]));
      return { model, place, round };
    };
    const finish = ({ model, place, round }, layout = new Map()) => {
      const spots = place(layout);
      const size = (id) => (round(model.nodes.find((node) => node.id === id)) ? { width: 56, height: 56 } : { width: 120, height: 72 });
      model.diagram = {
        shapes: model.nodes.map((node) => ({ elementId: node.id, ...spots.get(node.id), ...size(node.id) })),
        edges: model.sequenceFlows.map((flow) => {
          const from = spots.get(flow.sourceId);
          const to = spots.get(flow.targetId);
          return { sequenceFlowId: flow.id, waypoints: [
            { x: from.x + size(flow.sourceId).width, y: from.y + size(flow.sourceId).height / 2 },
            { x: to.x, y: to.y + size(flow.targetId).height / 2 }] };
        }),
      };
      return model;
    };
    const create = async (name, model) => {
      const saved = await ApiBinary.one('processDefinitionSaveRequest', {
        commandId: crypto.randomUUID(), definitionId: null, expectedRevision: 0, name, description: '', model });
      await ApiBinary.one('processDefinitionPublishRequest', {
        commandId: crypto.randomUUID(), definitionId: saved.definition.definitionId, expectedRevision: saved.definition.draftRevision, note: 'First version' });
      return { id: saved.definition.definitionId, processId: model.processId };
    };
    const user = (id, name, assignee = null, outputMapping = {}) => ({ id, name, kind: { UserTask: { assigneeUserId: assignee, outputMapping } } });
    const account = async (username, password, role) => {
      const created = await ApiBinary.action('iamCreateUserRequest', { username, password, displayName: username, email: '', role, groupIds: [] });
      return created.userId;
    };
    const monitorId = await account('b4monitor', 'Monitor-pass-w0rd-1', 'admin');
    const workerId = await account('b4worker', 'Worker-pass-w0rd-1', 'user');
    await account('b4stranger', 'Stranger-pass-w0rd-1', 'user');

    const single = await create('B4 overlay user task', finish(build([user('Review', 'Review order')])));

    const fork = build([
      { id: 'Fork', name: 'Split work', kind: 'ParallelGateway' }, user('TaskA', 'Prepare goods'), user('TaskB', 'Prepare invoice'),
      { id: 'Join', name: 'Merge work', kind: 'ParallelGateway' }],
    { flows: [['Start', 'Fork'], ['Fork', 'TaskA'], ['Fork', 'TaskB'], ['TaskA', 'Join'], ['TaskB', 'Join'], ['Join', 'End']] });
    const parallel = await create('B4 overlay parallel', finish(fork, new Map([
      ['Start', { x: 20, y: 200 }], ['Fork', { x: 120, y: 200 }], ['TaskA', { x: 240, y: 90 }], ['TaskB', { x: 240, y: 310 }],
      ['Join', { x: 440, y: 200 }], ['End', { x: 540, y: 200 }]])));

    const inner = {
      nodes: [{ id: 'InStart', name: '', kind: 'Start' }, user('InTask', 'Inner review'), { id: 'InEnd', name: '', kind: 'End' }],
      sequenceFlows: [{ id: 'InF_1', sourceId: 'InStart', targetId: 'InTask', condition: null }, { id: 'InF_2', sourceId: 'InTask', targetId: 'InEnd', condition: null }],
      variables: {},
      diagram: {
        shapes: [{ elementId: 'InStart', x: 30, y: 120, width: 56, height: 56 }, { elementId: 'InTask', x: 150, y: 112, width: 120, height: 72 }, { elementId: 'InEnd', x: 340, y: 120, width: 56, height: 56 }],
        edges: [{ sequenceFlowId: 'InF_1', waypoints: [{ x: 86, y: 148 }, { x: 150, y: 148 }] }, { sequenceFlowId: 'InF_2', waypoints: [{ x: 270, y: 148 }, { x: 340, y: 148 }] }],
      },
    };
    const nested = await create('B4 overlay sub-process', finish(build([
      { id: 'Sub_1', name: 'Check order', kind: { SubProcess: { body: inner, inputMapping: {}, outputMapping: {} } } }])));

    const blocked = await create('B4 overlay incident', finish(build([
      { id: 'Gate', name: 'Big order?', kind: { ExclusiveGateway: { defaultFlowId: null } } }],
    { flows: [['Start', 'Gate'], ['Gate', 'End', 'vars.big == true']], variables: { big: false } })));
    const assigned = await create('B4 overlay assigned', finish(build([
      user('Assigned', 'Check the contract', workerId, { verdict: 'outputs.secret_verdict' })], { variables: { customer: 'private-customer' } })));
    return { single, parallel, nested, blocked, assigned, monitorId, workerId };
  });
  await page.close();
});

test.afterAll(async () => {
  stopBinary(proc);
  await new Promise((resolve) => setTimeout(resolve, 1500));
});

test.use({ viewport: { width: 1400, height: 1000 } });

const instanceWindow = (page) => page.locator('tf-window.fb-process-window').last();

async function startRun(page, definition, variables = {}) {
  return page.evaluate(async ({ definitionId, processId, values }) => {
    const { ApiBinary } = await import('/js/protocol/api-binary-shim.js');
    const response = await ApiBinary.one('processInstanceStartRequest', {
      commandId: crypto.randomUUID(), definitionId, version: 1, processId, startNodeId: 'Start', variables: values });
    return response.instance.instanceId;
  }, { definitionId: definition.id, processId: definition.processId, values: variables });
}

async function openDiagram(page, instanceId) {
  await page.evaluate(async (id) => {
    const { openProcessInstance } = await import('/js/modules/flows-builder/process-monitor.js');
    await openProcessInstance(id);
  }, instanceId);
  const win = instanceWindow(page);
  await expect(win.locator('[data-view]')).toBeVisible({ timeout: 15000 });
  await win.getByRole('tab', { name: 'Diagram' }).click();
  await expect(win.locator('.fb-process-diagram')).toBeVisible();
  await expect(win.locator('.fb-canvas.fb-runtime')).toHaveCount(1, { timeout: 15000 });
  return win;
}

const node = (win, id) => win.locator(`.fb-canvas .fb-node[data-node-id="${id}"]`);
const badge = (win, id) => node(win, id).locator('.fb-runtime-badge');

async function otherReader(browser, username, password) {
  const context = await browser.newContext({ ignoreHTTPSErrors: true, viewport: { width: 1400, height: 1000 } });
  const page = await context.newPage();
  await loginAsAdmin(page, { port: PORT, username, password });
  return { page, context };
}

test('a reader who does not own the definition still gets the diagram with its tokens, and only its structure', async ({ page, browser }) => {
  test.setTimeout(240000);
  const errors = collectConsoleErrors(page);
  await loginAsAdmin(page, { port: PORT });
  const instanceId = await startRun(page, ids.assigned, { customer: 'private-customer' });
  const modelOf = (reader) => reader.evaluate(async (id) => {
    const { ApiBinary } = await import('/js/protocol/api-binary-shim.js');
    try {
      const response = await ApiBinary.one('processInstanceModelGetRequest', { instanceId: id });
      return { structureOnly: response.structureOnly, text: JSON.stringify(response.model) };
    } catch (error) { return { refused: String(error.message) }; }
  }, instanceId);

  // The owner reads the model as published.
  const whole = await modelOf(page);
  expect(whole.structureOnly).toBe(false);
  expect(whole.text).toContain('outputs.secret_verdict');

  for (const [username, password, canComplete] of [['b4monitor', 'Monitor-pass-w0rd-1', false], ['b4worker', 'Worker-pass-w0rd-1', true]]) {
    const reader = await otherReader(browser, username, password);
    try {
      const readerErrors = collectConsoleErrors(reader.page);
      const projected = await modelOf(reader.page);
      expect(projected.structureOnly, username).toBe(true);
      expect(projected.text, username).toContain('Check the contract');
      expect(projected.text, username).not.toContain('secret_verdict');
      expect(projected.text, username).not.toContain(ids.workerId);

      const win = await openDiagram(reader.page, instanceId);
      await expect(node(win, 'Assigned')).toHaveClass(/fb-node--token-waiting/, { timeout: 15000 });
      await expect(badge(win, 'Assigned').locator('b')).toHaveText('1');
      await expect(win.locator('.fb-process-diagram tf-alert[tone="danger"]')).toHaveCount(0);
      await node(win, 'Assigned').click();
      const panel = win.locator('.fb-diagram-panel');
      await expect(panel).toContainText('Check the contract');
      await expect(panel.locator('tf-button button', { hasText: 'Complete work' })).toHaveCount(canComplete ? 1 : 0, { timeout: 15000 });
      if (username === 'b4monitor') await expect(win.locator('.fb-process-diagram')).toContainText('not the values it works with');
      expect(readerErrors, diagnostics(readerErrors, proc)).toEqual([]);
    } finally { await reader.context.close(); }
  }

  // A member who is neither initiator, owner, assignee nor monitor learns nothing about the instance.
  const stranger = await otherReader(browser, 'b4stranger', 'Stranger-pass-w0rd-1');
  try {
    const refused = await modelOf(stranger.page);
    expect(refused.refused).toBeTruthy();
    expect(refused.text).toBeUndefined();
  } finally { await stranger.context.close(); }
  expect(errors, diagnostics(errors, proc)).toEqual([]);
});
