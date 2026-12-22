// =============================================================================
// File: tests/e2e/playwright.config.js
// Description: Playwright config - mesh-pairing tests plus M14/M15/M16 UI
//              e2e tests. Each suite runs as a separate project so failures
//              are isolated and binary spawning does not conflict.
// =============================================================================

const { defineConfig } = require('@playwright/test');

module.exports = defineConfig({
  testDir: '.',
  testMatch: '*.spec.js',
  timeout: 120000,
  retries: 0,
  use: {
    headless: true,
    viewport: { width: 1280, height: 720 },
    ignoreHTTPSErrors: true,
  },
  projects: [
    { name: 'code-studio-projects', testMatch: 'code-studio-projects.spec.js' },
    { name: 'code-studio-delegation', testMatch: 'code-studio-delegation.spec.js' },
    { name: 'code-studio-harness', testMatch: 'code-studio-harness.spec.js' },
    { name: 'frontend-cache-version', testMatch: 'frontend-cache-version.spec.js' },
    { name: 'mesh-pairing', testMatch: 'mesh-pairing.spec.js' },
    { name: 'f1c-addon-ui', testMatch: 'addon-ui-iframe.spec.js' },
    { name: 'sdk-showcase-panel', testMatch: 'sdk-showcase-panel.spec.js' },
    { name: 'sdk-showcase-components', testMatch: 'sdk-showcase-components.spec.js' },
    { name: 'addon-panel-flicker', testMatch: 'addon-panel-flicker.spec.js' },
    // N3 of docs/NOTATKI_PLAN.md (plan docs/robocze/notatki-n3/plan-n3.md, A.11 and C.1):
    // switching and saving budgets on 2 000 / 10 000 notes and log privacy. The
    // `local_ui` part measures Event Timing, so the GPU setup of addon-local-ui.
    {
      name: 'addon-action-budget',
      testMatch: 'addon-action-budget.spec.js',
      use: {
        channel: 'chromium',
        launchOptions: {
          args: ['--enable-gpu', '--ignore-gpu-blocklist', ...(process.platform === 'darwin' ? ['--use-angle=metal'] : [])],
        },
      },
    },
    // The one-frame rule is held in WebKit too; the C.8 budgets read Event
    // Timing and the GPU setup above, which only Chromium has.
    { name: 'addon-action-budget-webkit', testMatch: 'addon-action-budget.spec.js', grep: /one frame/, use: { browserName: 'webkit' } },
    // N3 of docs/NOTATKI_PLAN.md (plan docs/robocze/notatki-n3/plan-n3.md, section C).
    { name: 'notes-workspace', testMatch: 'notes-workspace.spec.js' },
    { name: 'notes-folders-trash', testMatch: 'notes-folders-trash.spec.js' },
    { name: 'notes-wikilinks-fts', testMatch: 'notes-wikilinks-fts.spec.js' },
    // The client module of Notes: drafts, dialogs, a lost connection, a refused module.
    { name: 'notes-client', testMatch: 'notes-client.spec.js' },
    { name: 'notes-client-webkit', testMatch: 'notes-client.spec.js', use: { browserName: 'webkit' } },
    { name: 'addon-ordering', testMatch: 'addon-ordering.spec.js' },
    // N4 (plan docs/robocze/notatki-n4/plan-n4.md, section C): the collaborative
    // editor in Chromium and WebKit. Every one of them starts its own node on
    // port 18995 in turn, so they need one worker.
    { name: 'notes-editor', testMatch: 'notes-editor.spec.js' },
    { name: 'notes-editor-webkit', testMatch: 'notes-editor.spec.js', use: { browserName: 'webkit' } },
    { name: 'notes-mesh', testMatch: 'notes-mesh.spec.js' },
    { name: 'notes-vault', testMatch: 'notes-vault.spec.js' },
    { name: 'notes-vault-webkit', testMatch: 'notes-vault.spec.js', use: { browserName: 'webkit' } },
    { name: 'notes-knowledge', testMatch: 'notes-knowledge.spec.js' },
    { name: 'notes-project', testMatch: 'notes-project.spec.js' },
    { name: 'notes-graph', testMatch: 'notes-graph.spec.js' },
    { name: 'notes-sharing', testMatch: 'notes-sharing.spec.js' },
    { name: 'notes-collab', testMatch: 'notes-collab.spec.js' },
    { name: 'notes-collab-webkit', testMatch: 'notes-collab.spec.js', use: { browserName: 'webkit' } },
    { name: 'notes-dictation', testMatch: 'notes-dictation.spec.js', use: { launchOptions: { args: ['--autoplay-policy=no-user-gesture-required'] } } },
    { name: 'notes-dictation-webkit', testMatch: 'notes-dictation.spec.js', use: { browserName: 'webkit' } },
    { name: 'notes-external-images', testMatch: 'notes-external-images.spec.js' },
    { name: 'notes-external-images-webkit', testMatch: 'notes-external-images.spec.js', use: { browserName: 'webkit' } },
    { name: 'sidebar-collapse', testMatch: 'sidebar-collapse.spec.js' },
    // N4 (plan docs/robocze/notatki-n4/plan-n4.md A.6.4, C.7): CSP img-src.
    { name: 'dashboard-csp-img-src', testMatch: 'dashboard-csp-img-src.spec.js' },
    // Layout of the SDK Split under the real controls.css; no node.
    { name: 'sdk-split-layout', testMatch: 'sdk-split-layout.spec.js' },
    // N2 of docs/NOTATKI_PLAN.md (plan docs/robocze/notatki-n2/plan-n2.md, section C).
    // Plan C.1 measures Event Timing with GPU compositing: Chromium's new
    // headless (channel 'chromium', not the headless shell, which paints in
    // software through SwiftShader) with the platform GPU allowed. On macOS
    // these flags give ANGLE on Metal; elsewhere Chromium picks its default.
    {
      name: 'addon-local-ui',
      testMatch: 'addon-local-ui.spec.js',
      use: {
        channel: 'chromium',
        launchOptions: {
          args: ['--enable-gpu', '--ignore-gpu-blocklist', ...(process.platform === 'darwin' ? ['--use-angle=metal'] : [])],
        },
      },
    },
    { name: 'addon-collections', testMatch: 'addon-collections.spec.js' },
    { name: 'addon-workspace', testMatch: 'addon-workspace.spec.js' },
    { name: 'addon-hard-limit', testMatch: 'addon-hard-limit.spec.js' },
    { name: 'analytics', testMatch: 'analytics.spec.js' },
    { name: 'agents-ui', testMatch: 'agents-ui.spec.js' },
    { name: 'agent-accounts', testMatch: 'agent-accounts.spec.js' },
    // C01 inside Code Studio needs its own node: it seeds workspace state and
    // delegates to a CLI agent, which the account-administration suite has no
    // reason to do. Separate project, separate port, separate runtime dir.
    { name: 'agent-accounts-code-studio', testMatch: 'agent-accounts-code-studio.spec.js' },
    { name: 'process-b3-palette', testMatch: 'process-b3-palette.spec.js' },
    { name: 'process-b3-camunda-import', testMatch: 'process-b3-camunda-import.spec.js' },
    { name: 'process-b3-simulation-service', testMatch: 'process-b3-simulation-service.spec.js' },
    { name: 'process-b3-simulation-events', testMatch: 'process-b3-simulation-events.spec.js' },
    { name: 'process-b4-overlay', testMatch: 'process-b4-overlay.spec.js' },
    { name: 'tentaquant', testMatch: 'tentaquant.spec.js' },
    { name: 'tentabus-ui', testMatch: 'tentabus-ui.spec.js' },
    { name: 'access-keys-bus-schema', testMatch: 'access-keys-bus-schema.spec.js' },
  ],
});
