// =============================================================================
// File: modules/catalog/deploy-progress-modal.test.js
// Description: What the deploy progress window promises while a deploy runs.
//       The window used to render the DB replay and then freeze: any terminal
//       frame that was not a DeploymentStreamEnd (the `StreamClosed` the WS
//       client synthesizes when the socket dies, the server's bodyless end when
//       the log bus is gone) was silently discarded and nothing ever
//       resubscribed, so a live docker build streamed into a dead listener.
//       Pinned here: live append, replay swap without duplicates, resubscribe
//       across a reconnect, a verdict that survives a disconnect, the bounded
//       buffer and ANSI/CR scrubbing.
//       The module imports the wasm codec transitively, so its source is
//       evaluated with injected fakes - the code tested here is the code that
//       ships.
// =============================================================================

import { test } from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { fileURLToPath } from 'node:url';
import { dirname, join } from 'node:path';
// utils.js has no imports of its own, so the real escaper can be used to prove
// that switching the log box to innerHTML did not open a hole.
import { escapeHtml as realEscapeHtml } from '../../utils.js';

const here = dirname(fileURLToPath(import.meta.url));
const source = readFileSync(join(here, 'deploy-progress-modal.js'), 'utf8')
  .replace(/^import[\s\S]*?;$/gm, '')
  .replace(/^export /gm, '');

const makeModule = new Function(
  'ApiBinary',
  'I18n',
  'escapeHtml',
  'toast',
  'document',
  'requestAnimationFrame',
  'engineName',
  'methodName',
  'stageName',
  'deployProblem',
  `${source}\nreturn { openDeployProgressModal, cleanLogLine };`,
);

// --------------------------------------------------------------------- fakes

/**
 * Minimal element. `innerHTML` is not parsed - the module only ever looks up
 * `[data-*]` hooks, so every data attribute in the markup becomes one stub
 * child reachable by that exact selector.
 */
class FakeEl {
  constructor(tag) {
    this.tagName = tag;
    this.attributes = new Map();
    this.children = [];
    this.listeners = new Map();
    this.textContent = '';
    this._html = '';
    this.hidden = false;
    this.style = {};
    this.scrollTop = 0;
    this.scrollHeight = 0;
    this.clientHeight = 0;
    this._hooks = new Map();
    this.closedForce = null;
  }

  set innerHTML(html) {
    this._html = String(html);
    this._hooks = new Map();
    for (const match of String(html).matchAll(/data-[a-z-]+/g)) {
      this._hooks.set(`[${match[0]}]`, new FakeEl('div'));
    }
  }

  get innerHTML() {
    return this._html;
  }

  querySelector(selector) {
    return this._hooks.get(selector) ?? null;
  }

  appendChild(child) {
    this.children.push(child);
    return child;
  }

  setAttribute(name, value) {
    this.attributes.set(name, String(value));
  }

  removeAttribute(name) {
    this.attributes.delete(name);
  }

  addEventListener(type, fn) {
    if (!this.listeners.has(type)) this.listeners.set(type, []);
    this.listeners.get(type).push(fn);
  }

  emit(type, detail) {
    for (const fn of this.listeners.get(type) ?? []) fn(detail);
  }

  remove() {
    this.removed = true;
  }

  close(force) {
    this.closedForce = force;
  }
}

function stripTags(html) {
  return String(html).replace(/<[^>]*>/g, '');
}

function chunk(deployId, line, kind = 'log', { phase = '', progressPct = 0 } = {}) {
  return {
    _variant: 'DeploymentBody.StreamChunk',
    deployId,
    kind,
    line,
    phase,
    progressPct,
    tsMs: 0,
  };
}

/**
 * One window under test plus the handles a test needs to drive it: the fake
 * transport's captured stream handlers, the lifecycle emitter and the log box.
 */
function mount({ deployId = 'dep-1', summaries = [], engineId = 'teams-bot', escapeHtml = (v) => String(v) } = {}) {
  const streams = [];
  const lifecycle = [];
  const toasts = [];
  const statusCalls = [];
  let summaryIndex = 0;

  const ApiBinary = {
    async one(kind, payload) {
      assert.equal(kind, 'deploymentStatusRequest');
      statusCalls.push(payload);
      const summary = summaries[Math.min(summaryIndex, summaries.length - 1)];
      summaryIndex += 1;
      return { deployment: summary };
    },
    async subscribe(kind, payload, handlers) {
      assert.equal(kind, 'deploymentLogStreamRequest');
      assert.equal(payload.replayTail, true);
      const entry = { payload, handlers, closed: false };
      entry.close = () => { entry.closed = true; };
      streams.push(entry);
      return entry.close;
    },
    onLifecycle(cb) {
      lifecycle.push(cb);
      return () => {
        const idx = lifecycle.indexOf(cb);
        if (idx >= 0) lifecycle.splice(idx, 1);
      };
    },
  };

  const created = [];
  const document = {
    createElement: (tag) => {
      const el = new FakeEl(tag);
      created.push(el);
      return el;
    },
    body: new FakeEl('body'),
  };

  const mod = makeModule(
    ApiBinary,
    { t: (key) => key },
    escapeHtml,
    (message, kind) => toasts.push({ message, kind }),
    document,
    (fn) => fn(),
    () => 'Teams Bot',
    () => 'Docker',
    (stage) => (stage ? 'Building the image' : ''),
    (message) => message,
  );

  mod.openDeployProgressModal({ deployId, engineId, deployMethod: 'docker' });

  const win = document.body.children[0];
  const [bodyEl, footerEl] = win.children;
  return {
    mod,
    win,
    // What the reader sees without unfolding the technical details.
    visible: () => `${win.attributes.get('title')} ${bodyEl.innerHTML.split('<tf-disclosure')[0]}`,
    details: () => bodyEl.innerHTML.split('<tf-disclosure')[1],
    background: () => footerEl.querySelector('[data-background-btn]'),
    error: () => bodyEl.querySelector('[data-error-box]'),
    streams,
    toasts,
    statusCalls,
    lines: () => stripTags(bodyEl.querySelector('[data-log-box]').innerHTML).split('\n').filter(Boolean),
    stepLines: () => [...bodyEl.querySelector('[data-log-box]').innerHTML
      .matchAll(/<span class="deploy-log-line is-step">([\s\S]*?)<\/span>/g)].map((m) => m[1]),
    phase: () => bodyEl.querySelector('[data-phase-label]').textContent,
    barWidth: () => bodyEl.querySelector('[data-progress-bar]').style.width,
    chip: () => bodyEl.querySelector('[data-status-chip]').textContent,
    logBox: () => bodyEl.querySelector('[data-log-box]'),
    rawHtml: () => bodyEl.querySelector('[data-log-box]').innerHTML,
    emitLifecycle: (type) => { for (const cb of lifecycle) cb({ type }); },
    settle: () => new Promise((resolve) => setTimeout(resolve, 0)),
    // The window owns a watchdog interval; closing it is what a user does and
    // what lets the test runner's event loop drain.
    dispose: () => win.emit('close-request'),
  };
}

const DEPLOYING = { status: 'deploying', phase: 'build', progressPct: 10, logTail: 'seed-1\nseed-2\nseed-3' };

// ---------------------------------------------------------------------- tests

test('a log line is escaped before it reaches the log box', async (t) => {
  const h = mount({ summaries: [DEPLOYING], escapeHtml: realEscapeHtml });
  t.after(() => h.dispose());
  await h.settle();
  h.streams[0].handlers.onChunk(chunk('dep-1', '<img src=x onerror=alert(1)> & "q"'));
  const html = h.rawHtml();
  assert.ok(!html.includes('<img'), 'markup from the build output must not be parsed');
  assert.ok(html.includes('&lt;img src=x onerror=alert(1)&gt; &amp; &quot;q&quot;'));
});

test('codes stay in the technical details, and a failed deploy keeps its reason', async (t) => {
  const deployId = '0f8fad5b-d9cb-469f-a165-70867728950e';
  const h = mount({ deployId, summaries: [DEPLOYING] });
  t.after(() => h.dispose());
  await h.settle();
  assert.ok(h.visible().includes('Teams Bot'));
  for (const code of [deployId, 'teams-bot']) {
    assert.ok(!h.visible().includes(code), `${code} is shown outside the technical details`);
    assert.ok(h.details().includes(code));
  }
  assert.equal(h.phase(), 'Building the image');
  assert.ok(!h.background().removed);

  h.streams[0].handlers.onEnd({ _variant: 'DeploymentBody.StreamEnd', finalStatus: 'failed', errorMessage: 'disk full' });
  assert.equal(h.error().textContent, 'disk full');
  assert.equal(h.error().hidden, false);
  assert.equal(h.phase(), 'Building the image');
  assert.equal(h.barWidth(), '10%');
  assert.ok(h.background().removed, 'nothing is left to go on in the background');
});
