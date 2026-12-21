// =============================================================================
// File: tests/e2e/addon-ordering.spec.js
// Description: Ordering and freshness of addon UI messages (stage N1 of
//              docs/NOTATKI_PLAN.md, section 4.1), on the Notes N3 workspace
//              (docs/robocze/notatki-n3/plan-n3.md). Drives the bundled Notes
//              addon on a real node as a user would: rapid clicking between
//              list rows, tabs and panes with no rollback, two tabs of one
//              user whose lists follow each other, whose tabs and panes stay
//              put while the other tab works, and whose editors show one room
//              (N4: concurrent edits of both tabs merge, nothing asks), a
//              node restart with the panel resyncing and a title that never
//              left the tab kept and stored once, and a long streamed
//              search answer that never freezes the panel and ends when the
//              search tab is left (C.8).
//              The model behind rag-llm is the scripted endpoint
//              (helpers/scripted-model.js), so the stream is deterministic.
// Example: npx playwright test --project=addon-ordering
// =============================================================================

const { test, expect } = require('@playwright/test');
const {
  startBinary, homeForPort, waitForServer, binaryExists, baseUrl,
} = require('./helpers/spawn');
const { loginAsAdmin } = require('./helpers/auth');
const { installAddonInstance } = require('./helpers/addon-setup');
const {
  startScriptedModel, streamSay, longAnswerChunks, say,
} = require('./helpers/scripted-model');
const {
  NOTES_PERMISSIONS, waitKnowledgeMatches, saveBody, setTitle, replaceText, saveState, waitSaved, noteView, titleBox, contentBox, addonDb, cuttableLink,
  WWW_DIR, stopNode,
} = require('./helpers/notes-workspace');

// Same cap as addon-action-budget.spec.js: section 3 of the plan, "Handler na
// torze szeregowym - twardy limit 2 s". A round over it is a broken panel.
const SANITY_MAX_MS = 2000;
// Section 3 targets, recorded next to the measurements (not enforced here).
const TARGET_P95_MS = { open_note: 150, set_mode: 16 };
// How long the panel is watched after the last click (task N1: "3 s").
const SETTLE_WATCH_MS = 3000;

const BASE_PORT = 18611;
const SHELL = '.addon-app-shell';
// Marker of the system prompt in addon/knowledge/query.rs.
const ANSWER_PROMPT_MARKER = 'Answer the question in its language using only the supplied sources.';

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
// the deploy wizard makes) and binds the knowledge alias to it, the way an
// admin does on Services -> Aliasy.
async function bindKnowledgeModel(page) {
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
  const alias = aliases.find((a) => a.alias === 'rag-llm');
  expect(alias, `rag-llm alias missing: ${aliases.map((a) => a.alias).join(', ')}`).toBeTruthy();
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
  proc = startBinary({ port: PORT, home: homeForPort(PORT), db: DB, env: { TENTAFLOW_WWW_DIR: WWW_DIR } });
  attachOutput(proc);
  await waitForServer(PORT);
  const page = await browser.newPage({ ignoreHTTPSErrors: true });
  await loginAsAdmin(page, { port: PORT });
  addonId = await installAddonInstance(page, {
    packageId: 'notes',
    displayName: 'Notatki Ordering E2E',
    permissions: NOTES_PERMISSIONS,
  });
  await bindKnowledgeModel(page);
  await page.close();
});

test.afterAll(async () => {
  await stopNode(proc);
  model?.stop();
});

// -----------------------------------------------------------------------------
// Panel helpers (N3 workspace: sidebar list, tab strip, stage panes)
// -----------------------------------------------------------------------------

const tid = (page, id) => page.locator(`${SHELL} [data-testid="${id}"]`).first();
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
    const visible = (el) => !!el && el.isConnected && el.getClientRects().length > 0;
    // The editor (tf-rich-editor): title and body as their text.
    const box = (part) => shell()?.querySelector(`tf-rich-editor .tf-rich-editor__${part}`) ?? null;
    const field = (part) => {
      const el = box(part);
      if (!el) return null;
      if (part !== 'content') return el.textContent;
      // Another tab's caret (y-prosemirror widget with the user's name) is
      // not text of the note.
      const textOf = (b) => {
        const copy = b.cloneNode(true);
        for (const c of copy.querySelectorAll('.ProseMirror-yjs-cursor')) c.remove();
        return copy.textContent;
      };
      return [...el.children].map(textOf).join('\n').trim();
    };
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
      title: field('title-content'),
      content: field('content'),
      cards: cardTitles().join('\u0001'),
      answer: byTid('ws-sem-results')?.querySelector('.tf-knowledge-answer')?.textContent ?? null,
    });
    const predicates = {
      titleIs: (t) => visible(box('title-content')) && field('title-content') === t,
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
        // Fixed coordinates can hit a different tab if the strip scrolls
        // between two presses, even when the final selection is correct.
        const hits = [];
        const onPress = (e) => {
          const row = e.target?.closest?.('.tf-list-item[data-key]');
          if (row && byTid('ws-note-list')?.contains(row)) hits.push(rowTitle(row));
          else hits.push(row && byTid('ws-tab-strip')?.contains(row) ? row.dataset.key : null);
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

// Creates a note through the UI, typing its title (and content); the room
// keeps every keystroke. Returns when the list shows it.
async function createNote(page, title, content) {
  await tid(page, 'ws-new-note').click();
  await page.waitForFunction(() => window.__ord.predicates.titleIs(''));
  await setTitle(page, title);
  await expect.poll(() => page.evaluate((t) => window.__ord.cardTitles().includes(t), title), { timeout: 15_000 }).toBe(true);
  if (content != null) {
    await saveBody(page, content);
    await expect.poll(() => previewShows(page, content), { timeout: 15_000 }).toBe(true);
  } else {
    await waitSaved(page);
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
      // The graph and search tabs hold no document, so the editor has none.
      const expectTitle = last[0] === 'pane' ? null : last[1];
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
        tab_clicks_landed_on: hits.filter((_, i) => burst.steps[i]?.[0] === 'tab'),
      };
      console.log(`[addon-ordering] burst ${JSON.stringify(entry)}`);

      expect(clicks.length, `${burst.name}: every click reached the page`).toBe(burst.steps.length);
      expect(entry.row_clicks_landed_on, `${burst.name}: every row click landed on the row it aimed at`).toEqual(rowClicks);
      expect(entry.tab_clicks_landed_on, `${burst.name}: the strip moved under the pointer`)
        .toEqual(burst.steps.filter(([kind]) => kind === 'tab').map(keyOf));
      expect(final.title, `${burst.name}: the editor does not hold the note of the last click`).toBe(expectTitle);
      expect(final.seg, `${burst.name}: the active tab is the last chosen one`).toBe(expectSeg);
      expect(final.view, `${burst.name}: the visible pane is the last chosen one`).toBe(expectView);
      expect(settledAt, `${burst.name}: final state reached and then held to the end of the watch`).not.toBeNull();
      expect(views.filter((v) => v === 'none' || v.startsWith('multi')),
        `${burst.name}: no frame without exactly one pane`).toEqual([]);
      expect(findRollback(titles_, noteClicks, initial.title), `${burst.name}: editor went back to an earlier note`).toBeNull();
      expect(findRollback(segs, keyClicks, initial.seg), `${burst.name}: tab strip went back to an earlier tab`).toBeNull();
      expect(findRollback(views, viewClicks, initial.view), `${burst.name}: pane went back to an earlier one`).toBeNull();
    }

    const strip = tid(page, 'ws-tab-strip').locator('[role="tablist"]');
    for (const [key, id] of [['Home', ids[titles[0]]], ['End', 'graph']]) {
      await strip.press(key);
      const selected = strip.locator('[aria-selected="true"]');
      await expect(selected).toHaveAttribute('data-key', id);
      await expect(selected).toBeInViewport({ ratio: 0.98 });
    }

    // The note chosen before the last pane burst is the one its tab shows.
    await (await tabByTitle(page, titles[2])).click();
    await page.waitForFunction((t) => window.__ord.predicates.titleIs(t), titles[2]);
    await expect(titleBox(page)).toHaveText(titles[2]);

    // Typing in the body and moving on at once - to another note, or to a
    // new one - while the body's save is still pending: the edited note never
    // comes back into the editor and the edit is saved.
    for (const next of ['row', 'new']) {
      await (await cardByTitle(page, titles[0])).click();
      await page.waitForFunction((t) => window.__ord.predicates.titleIs(t), titles[0]);
      await replaceText(page, contentBox(page), `Szybka zmiana ${next} ${tag}.`);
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
      // null: no document in the editor, the state a note not yet open shows
      // on the way, never at the end.
      const seen = distinct(log.map((s) => s.title).filter((v) => v !== null));
      const want = next === 'row' ? titles[1] : '';
      console.log(`[addon-ordering] body-then-${next} ${JSON.stringify(seen)}`);
      expect(log[log.length - 1].title, `body then ${next}: the editor does not show the chosen note`).toBe(want);
      expect(findRollback(seen, [want], titles[0]), `body then ${next}: the edited note came back into the editor`).toBeNull();
      // The switch flushed the pending body: the edit is stored, not lost.
      await expect.poll(() => previewShows(page, `Szybka zmiana ${next} ${tag}.`), { timeout: 15_000, message: `body then ${next}: the pending edit was lost` }).toBe(true);
    }
  });

  test('two tabs of one user: the list follows, the other tab stays put, one room merges both tabs\' edits', async ({ page, context }) => {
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
    // A title of its own; tab A's list shows it.
    const yTitleB = `${y} od B`;
    await setTitle(pageB, yTitleB);
    await expect.poll(() => pageB.evaluate((t) => window.__ord.cardTitles().includes(t), yTitleB), { timeout: 15_000 }).toBe(true);
    await expect.poll(() => page.evaluate((t) => window.__ord.cardTitles().includes(t), yTitleB), {
      timeout: 15_000, message: 'tab A list did not follow the rename made in tab B',
    }).toBe(true);
    const before = await read(pageB);
    await pageB.evaluate(() => window.__ord.startSampling(['seg', 'view']));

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
    await setTitle(page, yTitleA);
    const contentA = `Tresc ${y} poprawiona w karcie A.`;
    await saveBody(page, contentA);

    // B's list follows A (same user, plan C.2); its tab and pane do not
    // move, and its editor shows the room A writes to.
    await expect.poll(() => pageB.evaluate(({ f, t }) => {
      const c = window.__ord.cardTitles();
      return c.includes(f) && c.includes(t);
    }, { f: fresh, t: yTitleA }), { timeout: 15_000, message: 'tab B list did not follow tab A' }).toBe(true);
    await expect.poll(async () => { const r = await read(pageB); return [r.title, r.content]; }, {
      timeout: 10_000, message: 'tab B editor does not show the room tab A wrote',
    }).toEqual([yTitleA, contentA]);
    const { log: logB } = await pageB.evaluate(() => {
      window.__ord.sampler.stop();
      return { log: window.__ord.sampler.log };
    });
    const after = await read(pageB);
    expect(after.seg).toBe(before.seg);
    expect(after.view).toBe(before.view);
    expect(logB.length, `B tab or pane changed while A worked: ${JSON.stringify(logB.slice(1, 4))}`).toBe(1);

    // Both tabs type at once into the same paragraph (A at its end, B at its
    // start): nothing asks (no stale save in N4), both edits stay.
    const yId = (await page.evaluate(() => window.__ord.cardIds()))[yTitleA];
    const endKey = process.platform === 'darwin' ? 'Meta+ArrowRight' : 'End';
    await contentBox(page).click();
    await page.keyboard.press(endKey);
    // B's caret: a click at the very start of the paragraph.
    await contentBox(pageB).locator('p').first().click({ position: { x: 1, y: 4 } });
    expect(await pageB.evaluate(() => getSelection().anchorOffset), 'B caret is not at the start').toBe(0);
    await Promise.all([
      page.keyboard.type(' Dopisek A.', { delay: 15 }),
      pageB.keyboard.type('Wstep B. ', { delay: 15 }),
    ]);
    await waitSaved(page);
    await waitSaved(pageB);
    const merged = `Wstep B. ${contentA} Dopisek A.`;
    await expect.poll(async () => [(await read(page)).content, (await read(pageB)).content], {
      timeout: 15_000, message: 'the two tabs did not converge',
    }).toEqual([merged, merged]);
    await expect.poll(() => noteView(addonDb(PORT, addonId), yId)?.content?.trim(), {
      timeout: 15_000, message: 'the merged text never reached the materialization',
    }).toBe(merged);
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

    // Keep an unrelated late index update out of the cancellation probe.
    await waitKnowledgeMatches(PORT, addonId, DB, tag, 5);
    await waitKnowledgeMatches(PORT, addonId, DB, word, 2);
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

    const heroBox = tid(page, 'ws-find-query').locator('input');
    const results = tid(page, 'ws-sem-results');
    const sources = results.locator('.tf-knowledge-source');
    const runQuery = async q => {
      await heroBox.fill(q);
      await tid(page, 'ws-find-ask').click();
    };
    const streaming = results.locator('.tf-knowledge-answer[aria-busy=true]');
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
    await expect(sources, 'answer card lists both matching notes as sources').toHaveCount(2);
    await expect(results.locator('.tf-knowledge-citation')).toHaveText(['[1]', '[2]']);
    expect((await sources.locator('.tf-knowledge-title').allTextContents()).sort()).toEqual([
      `Strumien ${tag} A`, `Strumien ${tag} B`,
    ]);
    const firstAnswer = await streaming.elementHandle();
    const grow1 = answerWords(await answerText()).length;
    await expect.poll(async () => answerWords(await answerText()).length, { timeout: 5_000 })
      .toBeGreaterThan(grow1 + 5);
    expect(model.streams.length).toBe(streamsBefore + 1);

    // Reducing the source set must stop the broad stream immediately.
    // Billing another answer requires an explicit request.
    await tid(page, 'ws-find-toggle').click();
    const mine = tid(page, 'ws-find-mine').getByRole('switch');
    await mine.click();
    await expect(mine).toHaveAttribute('aria-checked', 'true');
    await expect.poll(() => firstAnswer.evaluate(el => el.isConnected)).toBe(false);
    await expect(sources).toHaveCount(0);
    expect(model.streams.length).toBe(streamsBefore + 1);
    await tid(page, 'ws-find-ask').click();
    await expect.poll(() => model.streams.length, { timeout: 10_000 }).toBe(streamsBefore + 2);
    await expect.poll(() => model.streams[streamsBefore].aborted, {
      timeout: 10_000, message: 'superseded answer stream was not closed upstream',
    }).toBe(true);
    await expect.poll(async () => answerWords(await answerText()).length, { timeout: 15_000 }).toBeGreaterThan(30);

    // --- Leaving the search tab for the graph while the second answer streams
    // ends it (plan C.8); the graph tab draws the note graph. ---
    const secondAnswer = await streaming.elementHandle();
    const setPaneWhileStreaming = await measure(page, {
      kind: 'viewIs', arg: 'graph', action: () => tid(page, PANE_CHIP.graph).click(),
    });
    const graph = tid(page, 'ws-graph-view').locator('tf-relation-graph');
    await expect(graph).toBeVisible({ timeout: 15_000 });
    await expect(graph.locator('.tf-graph-counts')).toHaveText(/^[1-9]\d* /, { timeout: 15_000 });
    await expect.poll(() => secondAnswer.evaluate(el => el.isConnected)).toBe(false);
    const stoppedText = () => secondAnswer.evaluate(el => el.textContent);
    const frozenAt = await stoppedText();
    await expect.poll(() => model.streams[streamsBefore + 1].aborted, {
      timeout: 10_000, message: 'answer stream kept running upstream after leaving the search tab',
    }).toBe(true);
    // A released view detaches the answer. Watch the original article too,
    // so clearing its host cannot conceal a stale callback that still appends.
    const stopT0 = Date.now();
    const lengths = [];
    await expect.poll(async () => {
      expect(await answerText()).toBe('');
      lengths.push((await stoppedText()).length);
      return Date.now() - stopT0;
    }, { timeout: SETTLE_WATCH_MS + 5_000, intervals: [100] }).toBeGreaterThanOrEqual(SETTLE_WATCH_MS);
    const log1 = await collectAnswer();
    expect(new Set(lengths).size, `answer still grew after leaving search: ${lengths.join(',')}`).toBe(1);
    expect(frozenAt.length).toBeGreaterThan(0);
    // Returning must never resurrect content from a released view.
    await tid(page, PANE_CHIP.search).click();
    await page.waitForFunction(() => window.__ord.predicates.viewIs('search'));
    await expect(streaming).toBeHidden();
    expect(await stoppedText()).toBe(frozenAt);
    expect(await answerText()).toBe('');
    await expect(sources).toHaveCount(0);
    await firstAnswer.dispose();
    await secondAnswer.dispose();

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

    // A reference focuses its numbered source. The source opens the note.
    const sourceA = sources.filter({ has: page.getByText(`Strumien ${tag} A`, { exact: true }) });
    const number = await sourceA.locator('.tf-knowledge-number').textContent();
    await results.locator('.tf-knowledge-citation').getByText(number, { exact: true }).click();
    await expect(sourceA).toBeFocused();
    const openFromCitation = await measure(page, {
      kind: 'titleIs',
      arg: `Strumien ${tag} A`,
      action: () => sourceA.locator('.tf-knowledge-open').click(),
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

  test('node restart: the panel resyncs, a title that never left the tab is kept and stored once', async ({ page }) => {
    test.setTimeout(240_000);
    const link = await cuttableLink(page);
    await loginAsAdmin(page, { port: PORT });
    await openNotes(page);
    const tag = Date.now().toString(36);
    const titles = [0, 1, 2].map((k) => `Restart ${tag} ${k}`);
    for (const t of titles) await createNote(page, t, `Tresc ${t}.`);
    await (await cardByTitle(page, titles[1])).click();
    await page.waitForFunction((t) => window.__ord.predicates.titleIs(t), titles[1]);
    const cardsBefore = await page.evaluate(() => window.__ord.cardTitles());
    const activeBefore = (await read(page)).seg;
    const noteId = activeBefore;
    expect(new Set(cardsBefore).size, 'duplicate rows before the restart').toBe(cardsBefore.length);

    // The network loses what the page sends while the user types the whole
    // new title, then the node stops: no keystroke reached it.
    const db = addonDb(PORT, addonId);
    const unsent = `Niewyslany tytul ${tag}`;
    await titleBox(page).click();
    link.stall('out');
    await page.keyboard.press('ControlOrMeta+a');
    await page.keyboard.type(unsent, { delay: 20 });
    await stopNode(proc);
    link.cut();
    await page.waitForFunction(async () => {
      const { ApiBinary } = await import('/js/protocol/api-binary-shim.js');
      return !ApiBinary.isConnected();
    }, null, { timeout: 15_000 });
    // Nothing claims the edit is saved while the node is down.
    await expect.poll(() => saveState(page), { timeout: 10_000 }).not.toBe('saved');
    expect(await page.evaluate((t) => window.__ord.cardTitles().includes(t), unsent), 'the unsent title shows as stored').toBe(false);
    expect(noteView(db, noteId)?.title, 'the unsent title reached the db while the node was down').toBe(titles[1]);

    // Same data dir, same port: the node comes back, the socket reconnects,
    // the panel rebuilds itself and the room takes the unsent edit.
    proc = startBinary({ port: PORT, home: homeForPort(PORT), db: DB, keepDb: true, env: { TENTAFLOW_WWW_DIR: WWW_DIR } });
    attachOutput(proc);
    await waitForServer(PORT);
    link.restore();
    await page.waitForFunction(async () => {
      const { ApiBinary } = await import('/js/protocol/api-binary-shim.js');
      return ApiBinary.isConnected();
    }, null, { timeout: 60_000 });
    await expect(page.locator('.conn-bar')).toBeHidden({ timeout: 15_000 });
    await expect.poll(() => page.evaluate(() => window.__ord.cardTitles().length), {
      timeout: 20_000, message: `panel did not resync\n${serverTail()}`,
    }).toBe(cardsBefore.length);
    await waitSaved(page, 30_000);
    await page.waitForFunction((t) => window.__ord.predicates.titleIs(t), unsent, { timeout: 20_000 });
    const expected = cardsBefore.map((t) => (t === titles[1] ? unsent : t));
    await expect.poll(async () => [...(await page.evaluate(() => window.__ord.cardTitles()))].sort(), {
      timeout: 20_000, message: `the unsent title never reached the list\n${serverTail()}`,
    }).toEqual([...expected].sort());
    const cardsAfter = await page.evaluate(() => window.__ord.cardTitles());
    // Stored once: a replayed update would leave the text twice.
    await expect.poll(() => noteView(db, noteId)?.title, { timeout: 15_000 }).toBe(unsent);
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
    await expect(contentBox(page)).toHaveText(`Tresc ${titles[2]}.`);
    const renamed = `${titles[2]} po restarcie`;
    await setTitle(page, renamed);
    await expect.poll(() => page.evaluate((t) => window.__ord.cardTitles().includes(t), renamed), { timeout: 15_000 }).toBe(true);
    console.log(`[addon-ordering] restart ${JSON.stringify({ cards: cardsAfter.length, reopen_ms: Math.round(opened) })}`);
  });
});
