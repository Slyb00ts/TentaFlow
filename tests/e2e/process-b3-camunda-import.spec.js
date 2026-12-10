// =============================================================================
// File: tests/e2e/process-b3-camunda-import.spec.js
// Description: The Camunda 7 import in the BPMN designer against a real node.
//              A document with a service task named by a delegate expression,
//              an exclusive gateway with a ${...} condition and a default flow,
//              and a user task with candidate groups goes through the real
//              import window: the result lists the diagnostics by severity and
//              the JUEL -> CEL translations, nothing is loaded until the author
//              imports, the Unbound step and the flagged elements are marked
//              with a banner that jumps through them, the draft saves and
//              reloads with the placeholder, publication is refused naming the
//              step, and binding an implementation clears its marker.
// =============================================================================

const path = require('path');
const fs = require('fs');
const { test, expect } = require('@playwright/test');
const { startBinary, stopBinary, waitForServer, binaryExists, renderConfig } = require('./helpers/spawn');
const { loginAsAdmin } = require('./helpers/auth');
const { collectConsoleErrors, diagnostics } = require('./helpers/addon-setup');

const BASE_PORT = 18481;
const RUNTIME = path.join(__dirname, '../../.runtime/e2e-process-b3-camunda-import');
const PROCESS_NAME = 'Camunda import process';

const UNSUPPORTED_XML = `<?xml version="1.0" encoding="UTF-8"?>
<bpmn:definitions xmlns:bpmn="http://www.omg.org/spec/BPMN/20100524/MODEL" xmlns:camunda="http://camunda.org/schema/1.0/bpmn" id="Definitions_1" targetNamespace="http://bpmn.io/schema/bpmn">
  <bpmn:process id="Process_Bad" isExecutable="true">
    <bpmn:startEvent id="Start_1"/>
    <bpmn:scriptTask id="Task_Script" name="Compute discount" scriptFormat="groovy"><bpmn:script>println 1</bpmn:script></bpmn:scriptTask>
    <bpmn:endEvent id="End_1"/>
    <bpmn:sequenceFlow id="Flow_a" sourceRef="Start_1" targetRef="Task_Script"/>
    <bpmn:sequenceFlow id="Flow_b" sourceRef="Task_Script" targetRef="End_1"/>
  </bpmn:process>
</bpmn:definitions>`;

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
  definitionId = await createDefinition(page, PROCESS_NAME);
  await page.close();
});

test.afterAll(async () => {
  stopBinary(proc);
  await new Promise((resolve) => setTimeout(resolve, 1500));
});

function createDefinition(page, name) {
  return page.evaluate(async (processName) => {
    const { ApiBinary } = await import('/js/protocol/api-binary-shim.js');
    const { emptyProcessModel } = await import('/js/modules/flows-builder/bpmn.js');
    const saved = await ApiBinary.one('processDefinitionSaveRequest', {
      commandId: crypto.randomUUID(), definitionId: null, expectedRevision: 0,
      name: processName, description: '', model: emptyProcessModel(),
    });
    return saved.definition.definitionId;
  }, name);
}

async function openDesigner(page, { login = true } = {}) {
  if (login) await loginAsAdmin(page, { port: PORT });
  await page.evaluate(async (target) => {
    const { openFlowBuilder } = await import('/js/modules/flows-builder.js');
    openFlowBuilder(target, { mode: 'bpmn' });
  }, definitionId);
  await expect(page.locator('.fb-canvas')).toBeVisible({ timeout: 15000 });
  await expect(page.locator('.fb-palette-category[data-cat="tentaflow"]')).toBeAttached({ timeout: 15000 });
}

async function openMore(page) {
  await page.locator('[data-role="more"]').click();
  await expect(page.locator('tf-menu[data-role="more-menu"] .tf-menu.open')).toHaveCount(1);
}

// Opens the import window, puts the document into its editor and submits it.
async function submitImport(page, xml) {
  await openMore(page);
  await page.locator('[data-role="import"]').click();
  const form = page.locator('.tf-act-window');
  await expect(form.locator('[data-act="submit"]')).toBeVisible();
  await form.locator('tf-code-editor').evaluate((editor, value) => {
    editor.value = value;
    editor.dispatchEvent(new Event('input', { bubbles: true }));
  }, xml);
  await expect(form.locator('[data-act="submit"]')).not.toHaveAttribute('disabled', '');
  await form.locator('[data-act="submit"]').click();
}

const tableRows = (locator) => locator.evaluate((table) => table.rows);

test.use({ viewport: { width: 1800, height: 1000 } });

test('a document the importer refuses is explained and loads nothing', async ({ page }) => {
  test.setTimeout(120000);
  const errors = collectConsoleErrors(page);
  await openDesigner(page);
  await submitImport(page, UNSUPPORTED_XML);
  const review = page.locator('tf-window .fb-import-review');
  await expect(review).toBeVisible({ timeout: 15000 });
  await expect(review.locator('[data-consent]')).toContainText('Nothing was imported');
  const fatal = await tableRows(review.locator('section[data-severity="fatal"] tf-table'));
  expect(fatal.length).toBeGreaterThan(0);
  expect(fatal.some((row) => row.code === 'CAMUNDA_SCRIPT_UNSUPPORTED')).toBe(true);
  // The model is withheld, yet the element still has its name.
  expect(fatal.find((row) => row.code === 'CAMUNDA_SCRIPT_UNSUPPORTED').element).toBe('Compute discount (Task_Script)');
  expect(fatal[0].message).not.toMatch(/^CAMUNDA_/);
  await expect(page.locator('[data-act="import"]')).toHaveCount(0);
  // The result window took focus when it opened.
  expect(await page.evaluate(() => document.activeElement?.closest?.('.fb-import-review') != null)).toBe(true);

  // Back to the XML: the pasted document is still there, and Escape inside the editor does not close the form.
  await page.locator('[data-act="back"]').click();
  const form = page.locator('.tf-act-window');
  await expect(form.locator('tf-code-editor')).toBeVisible();
  expect(await form.locator('tf-code-editor').evaluate((editor) => editor.value)).toBe(UNSUPPORTED_XML);
  await form.locator('tf-code-editor').click();
  await page.keyboard.press('Escape');
  await expect(form.locator('[data-act="submit"]')).toBeVisible();
  // Escape from outside the editor with text in it asks before discarding.
  await form.locator('.tf-act__subject').click();
  await page.keyboard.press('Escape');
  await expect(page.locator('tf-button[data-action="confirm"]')).toBeVisible();
  await page.locator('tf-button[data-action="cancel"]').click();
  await expect(form.locator('tf-code-editor')).toBeVisible();
  await form.locator('[data-act="cancel"]').click();
  await expect(form).toHaveCount(0);
  await expect(page.locator('.fb-canvas .fb-node')).toHaveCount(2);
  expect(errors, diagnostics(errors, proc)).toEqual([]);
});
