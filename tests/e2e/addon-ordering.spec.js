// =============================================================================
// File: tests/e2e/addon-ordering.spec.js
// Description: Ordering and freshness of addon UI messages (stage N1 of
//              docs/NOTATKI_PLAN.md, section 4.1), on the Notes N3 workspace
//              (docs/robocze/notatki-n3/plan-n3.md). Drives the bundled Notes
//              addon on a real node as a user would: rapid clicking between
//              list rows, tabs and panes with no rollback, two tabs of one
//              user whose lists follow each other while neither editor is
//              touched (a stale save asks, R3), a node restart with the panel
//              resyncing (a held edit over a version stored meanwhile asks,
//              CR-002), and a long streamed search answer that never freezes
//              the panel and ends when the search tab is left (C.8).
//              The model behind notes-llm is the scripted endpoint
//              (helpers/scripted-model.js), so the stream is deterministic.
// Example: npx playwright test --project=addon-ordering
// =============================================================================

const { test, expect } = require('@playwright/test');
const {
  startBinary, stopBinary, waitForServer, binaryExists, baseUrl,
} = require('./helpers/spawn');
const { loginAsAdmin } = require('./helpers/auth');
const { installAddonInstance } = require('./helpers/addon-setup');
const {
  startScriptedModel, streamSay, longAnswerChunks, say,
} = require('./helpers/scripted-model');
const {
  text, saveBody, addonDb, sqlite, q,
} = require('./helpers/notes-workspace');
const { installWireTap, wireMark, sentSince } = require('./helpers/n2-panel');

// Same cap as addon-action-budget.spec.js: section 3 of the plan, "Handler na
// torze szeregowym - twardy limit 2 s". A round over it is a broken panel.
const SANITY_MAX_MS = 2000;
// Section 3 targets, recorded next to the measurements (not enforced here).
const TARGET_P95_MS = { open_note: 150, set_mode: 16 };
// How long the panel is watched after the last click (task N1: "3 s").
const SETTLE_WATCH_MS = 3000;

const BASE_PORT = 18611;
const PERMISSIONS = [
  'ui', 'sql.read', 'sql.write', 'state.read', 'state.write', 'directory.read', 'user_info',
  'llm.generate', 'alias.read',
];
const SHELL = '.addon-app-shell';
// Marker of the answer prompt (addons/notes/src/search.rs, build_answer_prompt).
const ANSWER_PROMPT_MARKER = 'Jesteś asystentem przeszukującym prywatne notatki';

// Chunk layout of the long answer: 300 chunks, 50 ms apart = 15 s. With the
// two-note corpus below the answer gets 2 sources, so [1] and [2] are real
// citations and everything else is out of range. Two markers are split across
// chunks, as a model's tokenizer splits them.
const ANSWER_INTERVAL_MS = 50;
const ANSWER_CHUNKS = longAnswerChunks({
  durationMs: 15_000,
  intervalMs: ANSWER_INTERVAL_MS,
  citations: {
    4: '[1] ',
    8: '[2] ',
    12: '[3] ',
    16: ['[', '7] '],
    20: '[12] ',
    24: ['[', '9', '] '],
    28: '[1] ',
  },
});
const OUT_OF_RANGE_CITATIONS = ['[3]', '[7]', '[12]', '[9]'];

let PORT;
let DB;
let proc;
let addonId;
let model;

// Server output of every process this file starts, for failure messages.
const serverOutput = [];
function attachOutput(child) {
  child.stdout.on('data', (d) => serverOutput.push(d.toString()));
  child.stderr.on('data', (d) => serverOutput.push(d.toString()));
}
function serverTail(lines = 60) {
  return serverOutput.join('').split('\n').slice(-lines).join('\n');
}

async function api(page, action, payload) {
  return page.evaluate(async ([a, p]) => {
    const { ApiBinary } = await import('/js/protocol/api-binary-shim.js');
    return p === null ? ApiBinary.one(a) : ApiBinary.action(a, p);
  }, [action, payload === undefined ? null : payload]);
}

// Registers the scripted endpoint as an OpenAI-compatible provider (the call
// the deploy wizard makes) and binds the Notes answer alias to it, the way an
// admin does on Services -> Aliasy.
async function bindNotesLlm(page) {
  const nodes = await api(page, 'meshNodeListRequest');
  const nodeId = (nodes?.nodes ?? [])[0]?.nodeId ?? '';
  const deployed = await api(page, 'serviceManifestDeployRequest', {
    engineId: 'openai-compatible',
    deployMethod: 'external',
    nodeId,
    configJson: JSON.stringify({
      base_url: model.baseUrl, api_key: 'ordering-test-key', auth_mode: 'api', model_repo: 'harness-test',
    }),
  });
  expect(deployed?.deployId, 'provider deploy returned no id').toBeTruthy();
  let modelName = '';
  await expect.poll(async () => {
    const models = await api(page, 'modelListRequest');
    modelName = (models?.models ?? []).map((m) => m.modelName)
      .find((n) => String(n).includes('harness-test')) ?? '';
    return modelName;
  }, { timeout: 90_000, message: 'the scripted model never reached the catalogue' }).toBeTruthy();

  const aliases = await page.evaluate(async () => {
    const { ApiBinary } = await import('/js/protocol/api-binary-shim.js');
    return ApiBinary.list('modelAliasListRequest', { arrayKey: 'aliases' });
  });
  const alias = aliases.find((a) => a.alias === 'notes-llm');
  expect(alias, `notes-llm alias missing: ${aliases.map((a) => a.alias).join(', ')}`).toBeTruthy();
  await api(page, 'modelAliasUpdateRequest', {
    id: alias.id,
    alias: alias.alias,
    targetModel: modelName,
    isActive: true,
    strategy: alias.strategy ?? null,
    fallbackTargets: alias.fallbackTargets ?? null,
  });
}

test.beforeAll(async ({ browser }, testInfo) => {
  test.skip(!binaryExists(), 'tentaflow binary not built (target_shared/{release-fast,release,debug})');
  test.setTimeout(240_000);
  PORT = BASE_PORT + testInfo.workerIndex * 2;
  DB = `/tmp/e2e-addon-ordering-${PORT}.db`;
  model = startScriptedModel({
    scripts: [
      { match: ANSWER_PROMPT_MARKER, repeat: true, steps: [streamSay(ANSWER_CHUNKS, { intervalMs: ANSWER_INTERVAL_MS })] },
      // Entity extraction from the service tick: nothing to extract.
      { match: null, repeat: true, steps: [say('{"entities": [], "relations": []}')] },
    ],
  });
  proc = startBinary({ port: PORT, db: DB });
  attachOutput(proc);
  await waitForServer(PORT);
  const page = await browser.newPage({ ignoreHTTPSErrors: true });
  await loginAsAdmin(page, { port: PORT });
  addonId = await installAddonInstance(page, {
    packageId: 'notes',
    displayName: 'Notatki Ordering E2E',
    permissions: PERMISSIONS,
  });
  await bindNotesLlm(page);
  await page.close();
});

test.afterAll(async () => {
  stopBinary(proc);
  model?.stop();
});

// -----------------------------------------------------------------------------
// Panel helpers (N3 workspace: sidebar list, tab strip, stage panes)
// -----------------------------------------------------------------------------

const tid = (page, id) => page.locator(`${SHELL} [data-testid="${id}"]`).first();
const titleBox = (page) => page.locator(`${SHELL} [data-testid="note-title"] textarea`);
const contentBox = (page) => page.locator(`${SHELL} [data-testid="note-content"] textarea`);
// The chips that open (or activate) the search and graph tabs.
const PANE_CHIP = { search: 'ws-tab-search', graph: 'ws-tab-graph' };

async function openNotes(page) {
  const navItem = page.locator(`.addon-app-nav-item[data-addon-id="${addonId}"]`);
  await expect(navItem).toBeVisible({ timeout: 15_000 });
  await navItem.click();
  await expect(page.locator(`${SHELL}[data-addon="${addonId}"]`)).toBeVisible({ timeout: 15_000 });
  await expect(tid(page, 'ws-new-note')).toBeVisible({ timeout: 15_000 });
  await installProbe(page);
}

// Reads the panel the way a user sees it. Installed once per page; the
// dashboard's CSP forbids eval, so every predicate is named here.
async function installProbe(page) {
  await page.evaluate((shellSel) => {
    const shell = () => document.querySelector(shellSel);
    const byTid = (id) => shell()?.querySelector(`[data-testid="${id}"]`) ?? null;
    const byCid = (id) => shell()?.querySelector(`[data-component-id="${id}"]`) ?? null;
    const visible = (el) => !!el && el.isConnected && el.getClientRects().length > 0;
    const field = (id) => byTid(id)?.querySelector('textarea')?.value ?? null;
    const rows = () => {
      const list = byTid('ws-note-list');
      return list ? [...list.querySelectorAll('.tf-list-item[data-key]')].sort((a, b) => Number(a.dataset.index) - Number(b.dataset.index)) : [];
    };
    const rowTitle = (el) => el.querySelector('[data-testid="ws-row-title"]')?.textContent.trim() ?? '';
    const cardTitles = () => rows().map(rowTitle);
    const cardIds = () => Object.fromEntries(rows().map((el) => [rowTitle(el), el.dataset.key]));
    const activeTab = () => byTid('ws-tab-strip')?.querySelector('.tf-list-item[aria-selected="true"]')?.dataset.key ?? null;
    const view = () => {
      const shown = [
        visible(byTid('ws-note-pane')) && 'note',
        visible(byTid('ws-search-pane')) && 'search',
        visible(byTid('ws-graph-pane')) && 'graph',
      ].filter(Boolean);
      if (shown.length === 0) return 'none';
      return shown.length === 1 ? shown[0] : `multi:${shown.join('+')}`;
    };
    const read = () => ({
      seg: activeTab(),
      view: view(),
      title: field('note-title'),
      content: field('note-content'),
      cards: cardTitles().join('\u0001'),
      answer: byCid('ans-body')?.textContent ?? null,
    });
    const predicates = {
      titleIs: (t) => visible(byTid('note-title')) && field('note-title') === t,
      viewIs: (v) => view() === v,
      anyCardTitle: (t) => cardTitles().includes(t),
    };

    window.__ord = {
      read,
      cardTitles,
      cardIds,
      predicates,
      // Change log of `read()`: every DOM mutation of the shell plus a 5 ms
      // poll (tf-* values live in properties a MutationObserver misses).
      sampler: null,
      startSampling(fields) {
        const log = [];
        const clicks = [];
        let last = null;
        const sample = () => {
          const full = read();
          const cur = Object.fromEntries(fields.map((f) => [f, full[f]]));
          const key = JSON.stringify(cur);
          if (key !== last) {
            last = key;
            log.push({ t: performance.now(), ...cur });
          }
        };
        // Title of the list row under each pointer press (null = no row):
        // proves where a click at fixed coordinates actually landed.
        const hits = [];
        const onPress = (e) => {
          const row = e.target?.closest?.('.tf-list-item[data-key]');
          hits.push(row && byTid('ws-note-list')?.contains(row) ? rowTitle(row) : null);
        };
        // User input only: a component re-dispatching a click is not a click.
        const onClick = (e) => { if (e.isTrusted) clicks.push(performance.now()); };
        const observer = new MutationObserver(sample);
        observer.observe(shell(), { subtree: true, childList: true, attributes: true, characterData: true });
        const timer = setInterval(sample, 5);
        window.addEventListener('click', onClick, true);
        window.addEventListener('keydown', onClick, true);
        window.addEventListener('pointerdown', onPress, true);
        sample();
        this.sampler = {
          log,
          clicks,
          hits,
          stop() {
            observer.disconnect();
            clearInterval(timer);
            window.removeEventListener('click', onClick, true);
            window.removeEventListener('keydown', onClick, true);
            window.removeEventListener('pointerdown', onPress, true);
            sample();
          },
        };
      },
      // One timed round (same method as addon-action-budget.spec.js): t0 =
      // the user event in capture phase, t1 = the first moment the predicate
      // holds.
      arm(kind, arg, eventType) {
        const pred = () => predicates[kind](arg);
        if (pred()) throw new Error(`predicate ${kind}(${JSON.stringify(arg)}) already true before the action`);
        const probe = { t0: null, t1: null };
        const check = () => {
          if (probe.t0 == null || probe.t1 != null) return;
          if (pred()) {
            probe.t1 = performance.now();
            stop();
          }
        };
        const onEvent = () => {
          if (probe.t0 == null) probe.t0 = performance.now();
          check();
        };
        window.addEventListener(eventType, onEvent, true);
        const observer = new MutationObserver(check);
        observer.observe(shell(), { subtree: true, childList: true, attributes: true, characterData: true });
        const timer = setInterval(check, 4);
        function stop() {
          window.removeEventListener(eventType, onEvent, true);
          observer.disconnect();
          clearInterval(timer);
        }
        probe.stop = stop;
        this.current = probe;
      },
      result() {
        const p = this.current;
        return p && p.t0 != null && p.t1 != null ? p.t1 - p.t0 : null;
      },
    };
  }, SHELL);
}

async function read(page) {
  return page.evaluate(() => window.__ord.read());
}

// Times one action from its user event to `kind(arg)`.
async function measure(page, { kind, arg, eventType = 'click', action }) {
  await page.evaluate(({ kind, arg, eventType }) => window.__ord.arm(kind, arg, eventType), { kind, arg, eventType });
  await action();
  try {
    await page.waitForFunction(() => window.__ord.result() != null, null, { timeout: SANITY_MAX_MS * 5 });
  } finally {
    await page.evaluate(() => window.__ord.current?.stop());
  }
  return page.evaluate(() => window.__ord.result());
}

const previewShows = (page, text) => page.evaluate(({ shellSel, t }) => [...document.querySelectorAll(`${shellSel} [data-component-id="ws-row-preview"]`)]
  .some((el) => el.textContent.includes(t)), { shellSel: SHELL, t: text.slice(0, 20) });

// Creates a note through the UI and saves its title (and content) the way a
// user does: typing, then leaving the field. Returns when the list shows it.
async function createNote(page, title, content) {
  await tid(page, 'ws-new-note').click();
  await page.waitForFunction(() => window.__ord.predicates.titleIs(''));
  await titleBox(page).fill(title);
  await titleBox(page).press('Tab');
  await expect.poll(() => page.evaluate((t) => window.__ord.cardTitles().includes(t), title)).toBe(true);
  if (content != null) {
    await saveBody(page, content);
    await expect.poll(() => previewShows(page, content)).toBe(true);
  }
}

const escapeRe = (s) => s.replace(/[.*+?^${}()|[\]\\]/g, '\\$&');

// The list row titled `title`. Rows are keyed by note id, so the locator
// follows the note when the list re-sorts.
async function cardByTitle(page, title) {
  const row = page.locator(`${SHELL} [data-testid="ws-note-list"] .tf-list-item[data-key]`).filter({
    has: page.locator('[data-testid="ws-row-title"]', { hasText: new RegExp(`^\\s*${escapeRe(title)}\\s*$`) }),
  });
  await expect(row, `row "${title}" not in the list exactly once`).toHaveCount(1);
  return row;
}

// The tab of note `title` in the tab strip (its label, not the close button).
async function tabByTitle(page, title) {
  const id = (await page.evaluate(() => window.__ord.cardIds()))[title];
  expect(id, `no note titled "${title}"`).toBeTruthy();
  return page.locator(`${SHELL} [data-testid="ws-tab-strip"] .tf-list-item[data-key="${id}"] [data-testid="ws-tab-label"]`);
}

// Centres of the targets, all read in ONE page task and without scrolling:
// positions are only valid for the layout they were read from. Waits until
// two reads 250 ms apart give the same layout, then requires every target to
// sit fully inside the viewport with nothing covering its centre - a click
// there can only reach that target. A target is ['row'|'tab', title] or
// ['pane', 'search'|'graph'].
async function centres(page, targets) {
  const readLayout = () => page.evaluate(({ shellSel, ts, chips }) => {
    const shell = document.querySelector(shellSel);
    const rowOf = (listId, title) => [...shell.querySelectorAll(`[data-testid="${listId}"] .tf-list-item[data-key]`)]
      .find((el) => el.querySelector('[data-testid="ws-row-title"]')?.textContent.trim() === title);
    const ids = Object.fromEntries([...shell.querySelectorAll('[data-testid="ws-note-list"] .tf-list-item[data-key]')]
      .map((el) => [el.querySelector('[data-testid="ws-row-title"]')?.textContent.trim(), el.dataset.key]));
    const out = {};
    for (const [kind, value] of ts) {
      let el = null;
      if (kind === 'row') el = rowOf('ws-note-list', value);
      if (kind === 'tab') el = shell.querySelector(`[data-testid="ws-tab-strip"] .tf-list-item[data-key="${ids[value]}"] [data-testid="ws-tab-label"]`);
      if (kind === 'pane') el = shell.querySelector(`[data-testid="${chips[value]}"]`);
      const k = `${kind}:${value}`;
      if (!el) {
        out[k] = null;
        continue;
      }
      const r = el.getBoundingClientRect();
      const x = r.x + r.width / 2;
      const y = r.y + r.height / 2;
      const top = document.elementFromPoint(x, y);
      out[k] = {
        x, y, w: r.width, h: r.height,
        inViewport: r.top >= 0 && r.left >= 0 && r.bottom <= innerHeight && r.right <= innerWidth,
        reachable: !!top && (el.contains(top) || top.contains(el)),
      };
    }
    return out;
  }, { shellSel: SHELL, ts: targets, chips: PANE_CHIP });
  let layout = null;
  await expect.poll(async () => {
    const prev = layout;
    await page.waitForTimeout(250);
    layout = await readLayout();
    return prev != null && JSON.stringify(prev) === JSON.stringify(layout);
  }, { timeout: 15_000, message: 'the workspace never settled' }).toBe(true);
  const out = {};
  for (const [kind, value] of targets) {
    const k = `${kind}:${value}`;
    const box = layout[k];
    expect(box, `${k} not on screen`).toBeTruthy();
    expect(box.w * box.h, `${k} has no area`).toBeGreaterThan(0);
    expect(box.inViewport, `${k} is not fully inside the viewport`).toBe(true);
    expect(box.reachable, `${k} is covered at its centre`).toBe(true);
    out[k] = { x: box.x, y: box.y };
  }
  return out;
}

// Finds a value in `observed` (consecutive distinct samples) that cannot be
// explained by clicking in `clicks` order: each observed value must be the
// value of a click at or after the click that explained the previous one.
// That is exactly "the panel never went back to an earlier choice".
function findRollback(observed, clicks, initial) {
  let at = -1;
  for (const v of observed) {
    if (at === -1 && v === initial) continue;
    if (at >= 0 && clicks[at] === v) continue;
    let next = -1;
    for (let i = at + 1; i < clicks.length; i += 1) {
      if (clicks[i] === v) { next = i; break; }
    }
    if (next < 0) return { value: v, afterClick: at, explainedSoFar: clicks.slice(0, at + 1) };
    at = next;
  }
  return null;
}

function distinct(values) {
  const out = [];
  for (const v of values) if (out[out.length - 1] !== v) out.push(v);
  return out;
}

function stats(samples) {
  const s = [...samples].sort((a, b) => a - b);
  const pick = (p) => s[Math.max(1, Math.ceil((p / 100) * s.length)) - 1];
  const r = (v) => (v == null ? null : Math.round(v * 10) / 10);
  return { n: s.length, p50: r(pick(50)), p95: r(pick(95)), max: r(s[s.length - 1]) };
}

// -----------------------------------------------------------------------------
// Tests
// -----------------------------------------------------------------------------

test.describe('Addon UI ordering (N1) - Notes workspace', () => {
  test.use({ viewport: { width: 1440, height: 1000 } });

  test('rapid clicking between notes, tabs and panes never rolls the panel back', async ({ page }) => {
    test.setTimeout(240_000);
    await loginAsAdmin(page, { port: PORT });
    await openNotes(page);

    const tag = Date.now().toString(36);
    const titles = [0, 1, 2, 3, 4].map((i) => `Klik ${tag} ${i}`);
    for (const t of titles) await createNote(page, t, `Tresc notatki ${t}.`);
    // The search and graph tabs exist before the bursts, so no click of a
    // burst adds a tab and the strip keeps its layout.
    for (const pane of ['search', 'graph']) {
      await tid(page, PANE_CHIP[pane]).click();
      await page.waitForFunction((v) => window.__ord.predicates.viewIs(v), pane);
    }
    await (await cardByTitle(page, titles[4])).click();
    await page.waitForFunction((t) => window.__ord.predicates.titleIs(t), titles[4]);
    const ids = await page.evaluate(() => window.__ord.cardIds());

    // Each step is ['row', title] (list row), ['tab', title] (its tab) or
    // ['pane', 'search'|'graph']; `gapMs` is the pause between clicks (0 =
    // as fast as the mouse events go out). Rows and tabs do not move during a
    // burst: no tab is added and opening does not change the list order.
    const bursts = [
      { name: 'rows only, no gap', gapMs: 0, steps: [2, 0, 4, 1, 3, 0, 2].map((i) => ['row', titles[i]]) },
      { name: 'rows only, 40 ms', gapMs: 40, steps: [1, 3, 0, 4, 2, 1, 4].map((i) => ['row', titles[i]]) },
      {
        name: 'panes and a tab, no gap',
        gapMs: 0,
        steps: [['pane', 'graph'], ['pane', 'search'], ['tab', titles[4]], ['pane', 'graph'], ['pane', 'search'], ['tab', titles[4]], ['pane', 'graph']],
      },
      {
        name: 'rows then panes',
        gapMs: 20,
        steps: [
          ['row', titles[3]], ['row', titles[0]], ['row', titles[2]],
          ['pane', 'search'], ['tab', titles[2]], ['pane', 'graph'], ['pane', 'search'],
        ],
      },
    ];
    const keyOf = ([kind, value]) => (kind === 'pane' ? value : ids[value]);
    const viewOf = ([kind, value]) => (kind === 'pane' ? value : 'note');

    for (const burst of bursts) {
      const unique = [...new Map(burst.steps.map((s) => [`${s[0]}:${s[1]}`, s])).values()];
      const at = await centres(page, unique);
      const initial = await read(page);
      await page.evaluate(() => window.__ord.startSampling(['seg', 'view', 'title']));

      for (const step of burst.steps) {
        const p = at[`${step[0]}:${step[1]}`];
        await page.mouse.click(p.x, p.y);
        if (burst.gapMs) await page.waitForTimeout(burst.gapMs);
      }
      // Watch for 3 s after the last click, measured on the page clock.
      await page.waitForFunction((ms) => {
        const c = window.__ord.sampler.clicks;
        return c.length > 0 && performance.now() - c[c.length - 1] >= ms;
      }, SETTLE_WATCH_MS, { timeout: SETTLE_WATCH_MS + 10_000 });
      const { log, clicks, hits } = await page.evaluate(() => {
        window.__ord.sampler.stop();
        return { log: window.__ord.sampler.log, clicks: window.__ord.sampler.clicks, hits: window.__ord.sampler.hits };
      });

      const noteClicks = burst.steps.filter(([k]) => k !== 'pane').map(([, v]) => v);
      const rowClicks = burst.steps.filter(([k]) => k === 'row').map(([, v]) => v);
      const keyClicks = burst.steps.map(keyOf);
      const viewClicks = burst.steps.map(viewOf);
      const last = burst.steps[burst.steps.length - 1];
      const expectTitle = noteClicks.length ? noteClicks[noteClicks.length - 1] : initial.title;
      const expectSeg = keyOf(last);
      const expectView = viewOf(last);
      const lastClick = clicks[clicks.length - 1];
      const final = log[log.length - 1];
      const settledAt = (() => {
        let t = null;
        for (const s of log) {
          const ok = s.title === expectTitle && s.seg === expectSeg && s.view === expectView;
          if (ok && t == null) t = s.t;
          if (!ok) t = null;
        }
        return t;
      })();

      const titles_ = distinct(log.map((s) => s.title).filter((v) => v));
      const segs = distinct(log.map((s) => s.seg).filter((v) => v));
      const views = distinct(log.map((s) => s.view));
      const entry = {
        burst: burst.name,
        clicks: clicks.length,
        samples: log.length,
        settle_ms_after_last_click: settledAt == null ? null : Math.round(settledAt - lastClick),
        observed_titles: titles_,
        observed_tabs: segs,
        observed_views: views,
        blank_title_samples: log.filter((s) => !s.title).length,
        row_clicks_landed_on: hits.filter((_, i) => burst.steps[i]?.[0] === 'row'),
      };
      console.log(`[addon-ordering] burst ${JSON.stringify(entry)}`);

      expect(clicks.length, `${burst.name}: every click reached the page`).toBe(burst.steps.length);
      expect(entry.row_clicks_landed_on, `${burst.name}: every row click landed on the row it aimed at`).toEqual(rowClicks);
      expect(final.title, `${burst.name}: editor shows the last clicked note`).toBe(expectTitle);
      expect(final.seg, `${burst.name}: the active tab is the last chosen one`).toBe(expectSeg);
      expect(final.view, `${burst.name}: the visible pane is the last chosen one`).toBe(expectView);
      expect(settledAt, `${burst.name}: final state reached and then held to the end of the watch`).not.toBeNull();
      expect(views.filter((v) => v === 'none' || v.startsWith('multi')),
        `${burst.name}: no frame without exactly one pane`).toEqual([]);
      expect(findRollback(titles_, noteClicks, initial.title), `${burst.name}: editor went back to an earlier note`).toBeNull();
      expect(findRollback(segs, keyClicks, initial.seg), `${burst.name}: tab strip went back to an earlier tab`).toBeNull();
      expect(findRollback(views, viewClicks, initial.view), `${burst.name}: pane went back to an earlier one`).toBeNull();
    }

    // The note chosen before the last pane burst is the one its tab shows.
    await (await tabByTitle(page, titles[2])).click();
    await page.waitForFunction((t) => window.__ord.predicates.titleIs(t), titles[2]);
    await expect(titleBox(page)).toHaveValue(titles[2]);

    // Typing in the body and moving on at once - to another note, or to a
    // new one - while the body's save is still pending: the edited note never
    // comes back into the editor and the edit is saved.
    for (const next of ['row', 'new']) {
      await (await cardByTitle(page, titles[0])).click();
      await page.waitForFunction((t) => window.__ord.predicates.titleIs(t), titles[0]);
      await contentBox(page).fill(`Szybka zmiana ${next} ${tag}.`);
      await page.evaluate(() => window.__ord.startSampling(['title', 'seg']));
      if (next === 'row') await (await cardByTitle(page, titles[1])).click();
      else await tid(page, 'ws-new-note').click();
      await page.waitForFunction((ms) => {
        const c = window.__ord.sampler.clicks;
        return c.length > 0 && performance.now() - c[c.length - 1] >= ms;
      }, SETTLE_WATCH_MS, { timeout: SETTLE_WATCH_MS + 10_000 });
      const { log } = await page.evaluate(() => {
        window.__ord.sampler.stop();
        return { log: window.__ord.sampler.log };
      });
      const seen = distinct(log.map((s) => s.title));
      const want = next === 'row' ? titles[1] : '';
      console.log(`[addon-ordering] body-then-${next} ${JSON.stringify(seen)}`);
      expect(seen[seen.length - 1], `body then ${next}: the editor does not show the chosen note`).toBe(want);
      expect(findRollback(seen, [want], titles[0]), `body then ${next}: the edited note came back into the editor`).toBeNull();
      // The switch flushed the pending body: the edit is stored, not lost.
      await expect.poll(() => previewShows(page, `Szybka zmiana ${next} ${tag}.`), { message: `body then ${next}: the pending edit was lost` }).toBe(true);
    }
  });

  test('two tabs of one user: the list follows, the other tab\'s editor and draft are untouched, a stale save asks', async ({ page, context }) => {
    test.setTimeout(180_000);
    await loginAsAdmin(page, { port: PORT });
    await openNotes(page);
    const tag = Date.now().toString(36);
    const [x, y, z] = ['X', 'Y', 'Z'].map((s) => `Karty ${tag} ${s}`);
    for (const t of [x, y, z]) await createNote(page, t, `Tresc ${t}.`);

    // Tab B: same browser profile (same signed-in user), its own connection.
    const pageB = await context.newPage();
    await pageB.goto(`${baseUrl(PORT)}/`);
    await openNotes(pageB);
    await (await cardByTitle(pageB, y)).click();
    await pageB.waitForFunction((t) => window.__ord.predicates.titleIs(t), y);
    // A saved title of its own; tab A's list shows it.
    const yTitleB = `${y} od B`;
    await titleBox(pageB).fill(yTitleB);
    await titleBox(pageB).press('Tab');
    await expect.poll(() => pageB.evaluate((t) => window.__ord.cardTitles().includes(t), yTitleB)).toBe(true);
    await expect.poll(() => page.evaluate((t) => window.__ord.cardTitles().includes(t), yTitleB), {
      message: 'tab A list did not follow the rename made in tab B',
    }).toBe(true);
    const before = await read(pageB);
    await pageB.evaluate(() => window.__ord.startSampling(['seg', 'view', 'title', 'content']));

    // Tab A works: navigates, switches panes, creates a note and edits the
    // very note B has open.
    await (await cardByTitle(page, x)).click();
    await page.waitForFunction((t) => window.__ord.predicates.titleIs(t), x);
    await (await cardByTitle(page, z)).click();
    await page.waitForFunction((t) => window.__ord.predicates.titleIs(t), z);
    for (const pane of ['graph', 'search']) {
      await tid(page, PANE_CHIP[pane]).click();
      await page.waitForFunction((v) => window.__ord.predicates.viewIs(v), pane);
    }
    await (await tabByTitle(page, z)).click();
    await page.waitForFunction((v) => window.__ord.predicates.viewIs(v), 'note');
    const fresh = `Karty ${tag} nowa z A`;
    await createNote(page, fresh, null);
    await (await cardByTitle(page, yTitleB)).click();
    await page.waitForFunction((t) => window.__ord.predicates.titleIs(t), yTitleB);
    const yTitleA = `${y} od A`;
    await titleBox(page).fill(yTitleA);
    await titleBox(page).press('Tab');
    await expect.poll(() => page.evaluate((t) => window.__ord.cardTitles().includes(t), yTitleA)).toBe(true);
    const contentA = `Tresc ${y} poprawiona w karcie A.`;
    await saveBody(page, contentA);
    await expect.poll(() => previewShows(page, contentA)).toBe(true);

    // B's list follows A (same user, plan C.2); its editor does not move.
    await expect.poll(() => pageB.evaluate(({ f, t }) => {
      const c = window.__ord.cardTitles();
      return c.includes(f) && c.includes(t);
    }, { f: fresh, t: yTitleA }), { message: 'tab B list did not follow tab A' }).toBe(true);
    await pageB.waitForTimeout(1500);
    const { log: logB } = await pageB.evaluate(() => {
      window.__ord.sampler.stop();
      return { log: window.__ord.sampler.log };
    });
    const after = await read(pageB);
    expect(after.title, 'B editor title was overwritten by A').toBe(yTitleB);
    expect(after.seg).toBe(before.seg);
    expect(after.view).toBe(before.view);
    expect(logB.length, `B editor or tab changed while A worked: ${JSON.stringify(logB.slice(1, 4))}`).toBe(1);

    // B writes a draft over content A changed after B opened the note: the
    // save is refused with the choice (plan R3), and "overwrite" stores B's.
    const draftB = `Szkic karty B ${tag}.`;
    await saveBody(pageB, draftB);
    await expect(tid(pageB, 'ws-conflict'), 'a save over a newer change did not ask').toBeVisible({ timeout: 10_000 });
    expect(await previewShows(page, draftB), 'the stale save went through').toBe(false);
    await tid(pageB, 'ws-conflict-overwrite').click();
    await expect(tid(pageB, 'ws-conflict')).toBeHidden({ timeout: 10_000 });
    await expect.poll(() => previewShows(page, draftB)).toBe(true);
    await (await cardByTitle(page, x)).click();
    await page.waitForFunction((t) => window.__ord.predicates.titleIs(t), x);
    await (await cardByTitle(page, yTitleA)).click();
    await page.waitForFunction((t) => window.__ord.predicates.titleIs(t), yTitleA);
    await expect(contentBox(page)).toHaveValue(draftB);
    await pageB.close();
  });

  test('long streamed answer: panel stays responsive, leaving the search tab stops it, no stray citations', async ({ page, context }) => {
    test.setTimeout(240_000);
    await loginAsAdmin(page, { port: PORT });
    await openNotes(page);
    const tag = Date.now().toString(36);
    const word = `kalafior${tag}`;
    // Exactly two notes match, so the answer has two sources: [1] and [2].
    await createNote(page, `Strumien ${tag} A`, `Pierwsza notatka o ${word} i ogrodzie.`);
    await createNote(page, `Strumien ${tag} B`, `Druga notatka: ${word} na obiad.`);
    const others = [0, 1, 2].map((i) => `Strumien ${tag} inna ${i}`);
    for (const t of others) await createNote(page, t, `Bez slowa kluczowego, ${t}.`);

    const answerText = () => page.evaluate(() => window.__ord.read().answer ?? '');
    const answerWords = (text) => [...text.matchAll(/slowo(\d+)/g)].map((m) => Number(m[1]));
    // Every answer text the page ever showed, sampled on each DOM change.
    const seenAnswers = new Set();
    const watchAnswer = async () => {
      await page.evaluate(() => window.__ord.startSampling(['answer', 'view']));
    };
    const collectAnswer = async () => {
      const { log } = await page.evaluate(() => {
        window.__ord.sampler.stop();
        return { log: window.__ord.sampler.log };
      });
      for (const s of log) if (s.answer) seenAnswers.add(s.answer);
      return log;
    };

    const heroBox = page.locator(`${SHELL} [data-component-id="search-hero-box"] input`);
    const runQuery = async (q) => {
      await heroBox.fill(q);
      await heroBox.press('Enter');
    };
    const streaming = page.locator(`${SHELL} [data-component-id="ans-streaming"]`);
    const streamsBefore = model.streams.length;

    // --- Stream 1: start, see it grow, then change scope mid-stream. ---
    await tid(page, PANE_CHIP.search).click();
    await page.waitForFunction(() => window.__ord.predicates.viewIs('search'));
    await tid(page, 'ws-search-meaning').click();
    await expect(heroBox).toBeVisible();
    await watchAnswer();
    await runQuery(word);
    await expect(streaming).toBeVisible({ timeout: 15_000 });
    await expect.poll(async () => answerWords(await answerText()).length, { timeout: 15_000 }).toBeGreaterThan(30);
    const citeChips = await page.locator(`${SHELL} [data-component-id^="ans-cite-"]`).count();
    expect(citeChips, 'answer card lists both matching notes as sources').toBe(2);
    const grow1 = answerWords(await answerText()).length;
    await expect.poll(async () => answerWords(await answerText()).length, { timeout: 5_000 })
      .toBeGreaterThan(grow1 + 5);
    expect(model.streams.length).toBe(streamsBefore + 1);

    // A scope chip re-runs the search: the old answer must end and the new
    // one start from its first word, never interleaved with the old one.
    const mineLabel = await text(page, 'notes.search.scope_mine');
    await page.locator(`${SHELL} [data-component-id="search-scope-chips"]`).getByText(mineLabel, { exact: true }).click();
    await expect.poll(() => model.streams.length, { timeout: 10_000 }).toBe(streamsBefore + 2);
    await expect.poll(() => model.streams[streamsBefore].aborted, {
      timeout: 10_000, message: 'superseded answer stream was not closed upstream',
    }).toBe(true);
    await expect.poll(async () => answerWords(await answerText()).length, { timeout: 15_000 }).toBeGreaterThan(30);

    // --- Leaving the search tab for the graph while the second answer streams
    // ends it (plan C.8); the graph tab draws the note graph. ---
    const setPaneWhileStreaming = await measure(page, {
      kind: 'viewIs', arg: 'graph', action: () => tid(page, PANE_CHIP.graph).click(),
    });
    await expect(tid(page, 'g-canvas')).toBeVisible();
    await expect(page.locator(`${SHELL} [data-component-id="g-counter"]`)).toHaveText(/^[1-9]\d* /, { timeout: 15_000 });
    const frozenAt = await answerText();
    await expect.poll(() => model.streams[streamsBefore + 1].aborted, {
      timeout: 10_000, message: 'answer stream kept running upstream after leaving the search tab',
    }).toBe(true);
    // The text written so far stays and does not grow for 3 s.
    const stopT0 = Date.now();
    const lengths = [];
    await expect.poll(async () => {
      lengths.push((await answerText()).length);
      return Date.now() - stopT0;
    }, { timeout: SETTLE_WATCH_MS + 5_000, intervals: [100] }).toBeGreaterThanOrEqual(SETTLE_WATCH_MS);
    const log1 = await collectAnswer();
    expect(new Set(lengths).size, `answer still grew after leaving search: ${lengths.join(',')}`).toBe(1);
    expect(frozenAt.length).toBeGreaterThan(0);
    // Back in search: the streaming flag is down, the text is what it was.
    await tid(page, PANE_CHIP.search).click();
    await page.waitForFunction(() => window.__ord.predicates.viewIs('search'));
    await expect(streaming).toBeHidden();
    expect((await answerText()).length).toBe(lengths[0]);

    // --- Stream 3: while it runs, a second tab of the same user works. ---
    await watchAnswer();
    await runQuery(word.toUpperCase());
    await expect.poll(() => model.streams.length, { timeout: 10_000 }).toBe(streamsBefore + 3);
    await expect.poll(async () => answerWords(await answerText()).length, { timeout: 15_000 }).toBeGreaterThan(10);
    const pageB = await context.newPage();
    await pageB.goto(`${baseUrl(PORT)}/`);
    await openNotes(pageB);
    const samplesB = { open_note: [], set_mode: [] };
    const bTitles = [`Strumien ${tag} A`, `Strumien ${tag} B`, ...others];
    const streamStartWords = answerWords(await answerText()).length;
    let currentB = null;
    for (let k = 0; k < 10; k += 1) {
      const t = bTitles[k % bTitles.length];
      const target = t === currentB ? bTitles[(k + 1) % bTitles.length] : t;
      const row = await cardByTitle(pageB, target);
      samplesB.open_note.push(await measure(pageB, { kind: 'titleIs', arg: target, action: () => row.click() }));
      currentB = target;
    }
    for (let k = 0; k < 4; k += 1) {
      const toGraph = k % 2 === 0;
      const target = toGraph ? tid(pageB, PANE_CHIP.graph) : await tabByTitle(pageB, currentB);
      samplesB.set_mode.push(await measure(pageB, {
        kind: 'viewIs', arg: toGraph ? 'graph' : 'note', action: () => target.click(),
      }));
    }
    // Tab A's stream ran on through all of it.
    const streamEndWords = answerWords(await answerText()).length;
    expect(model.streams[streamsBefore + 2].aborted, 'tab B ended tab A\'s stream').toBe(false);
    expect(streamEndWords, 'tab A answer stopped growing while tab B worked').toBeGreaterThan(streamStartWords);

    // --- Stream 3 ends by a citation click, which opens its note. ---
    const openFromCitation = await measure(page, {
      kind: 'titleIs',
      arg: `Strumien ${tag} A`,
      action: async () => {
        const chips = page.locator(`${SHELL} [data-component-id^="ans-cite-"]`);
        const n = await chips.count();
        for (let c = 0; c < n; c += 1) {
          if ((await chips.nth(c).textContent()).includes(`Strumien ${tag} A`)) return chips.nth(c).click();
        }
        throw new Error('no citation chip for note A');
      },
    });
    await expect.poll(() => model.streams[streamsBefore + 2].aborted, { timeout: 10_000 }).toBe(true);
    const log3 = await collectAnswer();
    await pageB.close();

    // --- What every sampled answer looked like. ---
    const bad = [];
    for (const text of seenAnswers) {
      const words = answerWords(text);
      // Words 0..n-1 in order, each once: one stream, never two interleaved.
      if (!words.every((w, k) => w === k)) bad.push(`out of order: ${text.slice(0, 120)}`);
      for (const c of OUT_OF_RANGE_CITATIONS) if (text.includes(c)) bad.push(`${c} in: ${text.slice(0, 160)}`);
    }
    const longest = [...seenAnswers].sort((a, b) => b.length - a.length)[0] ?? '';
    const report = {
      answers_sampled: seenAnswers.size,
      samples: log1.length + log3.length,
      set_pane_while_streaming_ms: Math.round(setPaneWhileStreaming * 10) / 10,
      open_from_citation_while_streaming_ms: Math.round(openFromCitation * 10) / 10,
      tab_b_while_streaming: Object.fromEntries(Object.entries(samplesB).map(([k, v]) => [k, {
        ...stats(v), target_p95_ms: TARGET_P95_MS[k], samples_ms: v.map((x) => Math.round(x * 10) / 10),
      }])),
      streams: model.streams.slice(streamsBefore).map((s) => ({
        chunksSent: s.chunksSent, total: s.total, aborted: s.aborted,
        ran_ms: (s.abortedAt ?? s.finishedAt ?? Date.now()) - s.startedAt,
      })),
    };
    console.log(`[addon-ordering] stream ${JSON.stringify(report)}`);

    expect(bad, 'answer text with stray citations or mixed streams').toEqual([]);
    expect(longest, 'valid citations survive the filter').toContain('[1]');
    expect(longest).toContain('[2]');
    for (const v of [setPaneWhileStreaming, openFromCitation, ...samplesB.open_note, ...samplesB.set_mode]) {
      expect(v, 'an action round over the 2 s handler cap while an answer streamed').toBeLessThan(SANITY_MAX_MS);
    }
  });

  test('node restart: the panel resyncs, an edit typed while the node is down is held, reported and saved once', async ({ page }) => {
    test.setTimeout(240_000);
    await page.addInitScript(installWireTap);
    await loginAsAdmin(page, { port: PORT });
    await openNotes(page);
    const tag = Date.now().toString(36);
    const titles = [0, 1, 2].map((k) => `Restart ${tag} ${k}`);
    for (const t of titles) await createNote(page, t, `Tresc ${t}.`);
    await (await cardByTitle(page, titles[1])).click();
    await page.waitForFunction((t) => window.__ord.predicates.titleIs(t), titles[1]);
    const cardsBefore = await page.evaluate(() => window.__ord.cardTitles());
    const activeBefore = (await read(page)).seg;
    expect(new Set(cardsBefore).size, 'duplicate rows before the restart').toBe(cardsBefore.length);

    // The user is in the title field when the node goes away and types the
    // whole new title while it is down, so no keystroke reached the node.
    const db = addonDb(PORT, addonId);
    const savedRows = (title) => sqlite(db, `SELECT id FROM notes WHERE title = ${q(title)};`, { json: true });
    const unsent = `Niewyslany tytul ${tag}`;
    await titleBox(page).click();
    const exited = new Promise((resolve) => proc.once('exit', resolve));
    proc.kill('SIGTERM');
    await exited;
    await page.waitForFunction(async () => {
      const { ApiBinary } = await import('/js/protocol/api-binary-shim.js');
      return !ApiBinary.isConnected();
    }, null, { timeout: 15_000 });
    const noteId = savedRows(titles[1])[0]?.id;
    expect(noteId, 'the edited note is not in the addon db').toBeTruthy();
    // The platform overlay now covers the app, so the mouse cannot reach the
    // panel; the keyboard still can.
    const heldText = await page.evaluate(async () => {
      const { I18n } = await import('/js/i18n.js');
      return I18n.t('addon.edit_held');
    });
    expect(heldText).not.toBe('addon.edit_held');
    await page.keyboard.press('ControlOrMeta+a');
    await page.keyboard.type(unsent, { delay: 20 });
    // Held the moment the debounce fired, before the field is left: one toast
    // for the whole edit, not one per keystroke.
    const heldToast = page.locator('.toast').filter({ hasText: heldText });
    await expect(heldToast).toBeVisible({ timeout: 5_000 });
    await page.keyboard.press('Tab');
    await expect(heldToast).toHaveCount(1);
    await expect(heldToast, 'the hold was reported more than once').not.toContainText('×');
    // Nothing claims the edit is saved while the node is down.
    await expect(tid(page, 'ws-ed-saved')).toBeHidden();
    expect(await page.evaluate((t) => window.__ord.cardTitles().includes(t), unsent), 'the held title shows as saved').toBe(false);
    expect(savedRows(unsent), 'the held title reached the db while the node was down').toEqual([]);
    // CR-002: another writer moves the stored title on while the node is
    // down (as a replicated change would), so the held save is based on an
    // older version than the one stored and must ask, not overwrite.
    const foreign = `Obcy tytul ${tag}`;
    sqlite(db, `UPDATE notes SET title = ${q(foreign)}, title_ms = ${Date.now()} WHERE id = ${q(noteId)};`);
    const resendMark = await wireMark(page);

    // Same data dir, same port: the node comes back, the socket reconnects
    // and the panel rebuilds itself.
    proc = startBinary({ port: PORT, db: DB, keepDb: true });
    attachOutput(proc);
    await waitForServer(PORT);
    await page.waitForFunction(async () => {
      const { ApiBinary } = await import('/js/protocol/api-binary-shim.js');
      return ApiBinary.isConnected();
    }, null, { timeout: 60_000 });
    await expect(page.locator('.conn-overlay.visible')).toHaveCount(0, { timeout: 15_000 });
    // A fresh shell: the probe lives on window, the shell element is new.
    await expect.poll(() => page.evaluate(() => window.__ord.cardTitles().length), {
      timeout: 20_000, message: `panel did not resync\n${serverTail()}`,
    }).toBe(cardsBefore.length);
    // The held edit leaves under the new panel epoch and meets the newer
    // title: the conflict callout asks, the stored title stays the other
    // writer's until the user overwrites it.
    await expect(tid(page, 'ws-conflict'), `the held save over a newer version did not ask\n${serverTail()}`)
      .toBeVisible({ timeout: 20_000 });
    expect(savedRows(foreign).map((r) => r.id), 'the held save overwrote the newer title silently').toEqual([noteId]);
    await tid(page, 'ws-conflict-overwrite').click();
    await expect(tid(page, 'ws-conflict')).toBeHidden({ timeout: 10_000 });
    await page.waitForFunction((t) => window.__ord.predicates.titleIs(t), unsent, { timeout: 20_000 });
    const expected = cardsBefore.map((t) => (t === titles[1] ? unsent : t));
    await expect.poll(async () => [...(await page.evaluate(() => window.__ord.cardTitles()))].sort(), {
      timeout: 20_000, message: `the held title never reached the list\n${serverTail()}`,
    }).toEqual([...expected].sort());
    const cardsAfter = await page.evaluate(() => window.__ord.cardTitles());
    expect(savedRows(unsent).map((r) => r.id), 'the held title is saved, on its own note').toEqual([noteId]);
    // Exactly once: one save_note left after the reconnect, none before it.
    await page.waitForTimeout(800);
    const saves = (await sentSince(page, resendMark))
      .filter((f) => f.variant === 'UiChannelCbor' && f.ui?.actionId === 'save_note');
    expect(saves.length, 'the held edit was not sent exactly once').toBe(1);
    const shellCounts = await page.evaluate((sel) => ({
      shells: document.querySelectorAll(sel).length,
      roots: document.querySelectorAll(`${sel} [data-component-id="ws-root"]`).length,
      lists: document.querySelectorAll(`${sel} [data-testid="ws-note-list"]`).length,
      errors: [...document.querySelectorAll(`${sel} .error`)].map((e) => e.textContent),
    }), SHELL);
    expect(shellCounts).toEqual({ shells: 1, roots: 1, lists: 1, errors: [] });
    const state = await read(page);
    expect(state.view).toBe('note');
    expect(state.seg).toBe(activeBefore);

    // The rebuilt panel works: open a note, rename it, and the list shows it.
    const row = await cardByTitle(page, titles[2]);
    const opened = await measure(page, { kind: 'titleIs', arg: titles[2], action: () => row.click() });
    expect(opened).toBeLessThan(SANITY_MAX_MS);
    await expect(contentBox(page)).toHaveValue(`Tresc ${titles[2]}.`);
    const renamed = `${titles[2]} po restarcie`;
    await titleBox(page).fill(renamed);
    await titleBox(page).press('Tab');
    await expect.poll(() => page.evaluate((t) => window.__ord.cardTitles().includes(t), renamed)).toBe(true);
    console.log(`[addon-ordering] restart ${JSON.stringify({ cards: cardsAfter.length, reopen_ms: Math.round(opened) })}`);
  });
});
