// =============================================================================
// File: tests/e2e/notes-dictation.spec.js
// Description: Dictation beside typing in the Notes N4 editor (plan
//              docs/robocze/notatki-n4/plan-n4.md, C.5 and A.6.5), on a real
//              node with a real speech model behind `notes-stt` (mlx-whisper,
//              embedded, from the local Hugging Face cache): while the editor
//              is still transcribing, the user types in the same paragraph
//              and in another one; the dictated text lands at the anchor,
//              the typed text stays; two final answers delivered in reverse
//              order (and the first one twice) are inserted once each, in
//              the order they were spoken.
//              The capture is the one stand-in: the test browser on macOS
//              cannot open a microphone (getUserMedia never resolves, also
//              with Chromium's fake device), so getUserMedia returns a stream
//              playing a Polish recording made with `say -v Zosia`. The
//              worklet, VAD, WAV, upload, Transcribe frame, STT in Core and
//              the insertion are the product's.
// Example: npx playwright test --project=notes-dictation --project=notes-dictation-webkit
// =============================================================================

const fs = require('fs');
const path = require('path');
const { execFileSync } = require('child_process');
const { test, expect } = require('@playwright/test');
const { binaryExists } = require('./helpers/spawn');
const { loginAsAdmin } = require('./helpers/auth');
const { collectConsoleErrors, diagnostics } = require('./helpers/addon-setup');
const {
  EDITOR, NOTES_PERMISSIONS, tid, titleBox, openNotes, tabsView, waitSaved, noteView, stopNode, freshNotesNode, addonDb,
} = require('./helpers/notes-workspace');

const PORT = 18995;
const SHOTS = path.join(__dirname, 'test-results/notes-p9');
const SPEECH = path.join(SHOTS, 'dyktowanie.wav');
// Two sentences, 1.5 s of silence between them: two utterances for the VAD.
const SPOKEN = 'Spotkanie zespołu odbędzie się w czwartek rano. [[slnc 1800]] Trzeba przygotować raport kwartalny dla zarządu. [[slnc 1500]]';
const STT_ENGINE = { engineId: 'mlx-whisper', preset: 'whisper-large-v3-turbo-4bit', repo: 'mlx-community/whisper-large-v3-turbo-4bit' };
const HF_CACHE = path.join(process.env.HOME ?? '', '.cache/huggingface/hub/models--mlx-community--whisper-large-v3-turbo-4bit');

let node;
let db;

function haveSpeech() {
  if (process.platform !== 'darwin' || !fs.existsSync(HF_CACHE)) return false;
  fs.mkdirSync(SHOTS, { recursive: true });
  const aiff = SPEECH.replace(/\.wav$/, '.aiff');
  execFileSync('say', ['-v', 'Zosia', '-o', aiff, SPOKEN]);
  execFileSync('afconvert', ['-f', 'WAVE', '-d', 'LEI16@16000', '-c', '1', aiff, SPEECH]);
  return true;
}

async function api(page, action, payload) {
  return page.evaluate(async ([a, p]) => {
    const { ApiBinary } = await import('/js/protocol/api-binary-shim.js');
    return p === null ? ApiBinary.one(a) : ApiBinary.action(a, p);
  }, [action, payload === undefined ? null : payload]);
}

// The admin's path: deploy the speech engine on this node, then bind the
// Notes dictation alias to the model it serves.
async function bindNotesStt(page) {
  const nodes = await api(page, 'meshNodeListRequest');
  const local = (nodes?.nodes ?? []).find((n) => n.isLocal) ?? (nodes?.nodes ?? [])[0];
  const deployed = await api(page, 'serviceManifestDeployRequest', {
    engineId: STT_ENGINE.engineId,
    deployMethod: 'native',
    nodeId: local.nodeId,
    configJson: JSON.stringify({ model_preset_id: STT_ENGINE.preset, model_repo: STT_ENGINE.repo, container_name: 'notes-whisper' }),
  });
  expect(deployed?.deployId, `deploy refused: ${JSON.stringify(deployed)}`).toBeTruthy();
  let modelName = '';
  await expect.poll(async () => {
    const models = await api(page, 'modelListRequest');
    modelName = (models?.models ?? []).map((m) => m.modelName).find((n) => String(n).includes('whisper-large-v3-turbo')) ?? '';
    return modelName;
  }, { timeout: 180_000, intervals: [2000], message: 'the speech model never reached the catalogue' }).toBeTruthy();
  const aliases = await page.evaluate(async () => {
    const { ApiBinary } = await import('/js/protocol/api-binary-shim.js');
    return ApiBinary.list('modelAliasListRequest', { arrayKey: 'aliases' });
  });
  const alias = aliases.find((a) => a.alias === 'notes-stt');
  expect(alias, `notes-stt missing: ${aliases.map((a) => a.alias).join(', ')}`).toBeTruthy();
  if (alias.targetModel !== modelName || !alias.isActive) {
    await api(page, 'modelAliasUpdateRequest', {
      id: alias.id, alias: alias.alias, targetModel: modelName, isActive: true,
      strategy: alias.strategy ?? null, fallbackTargets: alias.fallbackTargets ?? null,
    });
  }
  return modelName;
}

test.beforeAll(async ({ browser }) => {
  test.skip(!binaryExists(), 'tentaflow binary not built (target_shared/{release-fast,release,debug})');
  test.skip(!haveSpeech(), 'needs macOS (say, afconvert, MLX) and the mlx-whisper model in the Hugging Face cache');
  test.setTimeout(420_000);
  node = await freshNotesNode(browser, {
    port: PORT,
    label: 'notes-dictation',
    permissions: [...NOTES_PERMISSIONS, 'stt', 'audio.capture', 'alias.read'],
  });
  db = addonDb(PORT, node.addonId);
  const page = await browser.newPage({ ignoreHTTPSErrors: true });
  await loginAsAdmin(page, { port: PORT });
  await bindNotesStt(page);
  await page.close();
});

test.afterAll(async () => {
  await stopNode(node?.proc);
});

// The recording is served by a route of the test; WebKit sends the page's
// fetch through the dashboard's service worker, which no route sees.
test.use({ locale: 'pl-PL', viewport: { width: 1440, height: 900 }, serviceWorkers: 'block' });

const paragraphs = (page) => page.evaluate((sel) => [...document.querySelector(`${sel} .tf-rich-editor__content`).children].map((b) => b.textContent), EDITOR);

test('C.5 dictation beside typing: text lands at the anchor, typing is kept, reversed and repeated answers insert once', async ({ page, context }) => {
  test.setTimeout(300_000);
  const errors = collectConsoleErrors(page);
  await context.route('**/__speech.wav', (route) => route.fulfill({ body: fs.readFileSync(SPEECH), contentType: 'audio/wav' }));
  await page.addInitScript(() => {
    Object.defineProperty(MediaDevices.prototype, 'getUserMedia', {
      configurable: true,
      writable: true,
      value: async () => {
        const ac = new AudioContext();
        await ac.resume();
        const bytes = await (await fetch('/__speech.wav')).arrayBuffer();
        const src = ac.createBufferSource();
        src.buffer = await ac.decodeAudioData(bytes);
        const dest = ac.createMediaStreamDestination();
        src.connect(dest);
        src.start();
        return dest.stream;
      },
    });
  });
  await loginAsAdmin(page, { port: PORT });
  await openNotes(page, node.addonId);
  await tid(page, 'ws-new-note').click();
  await expect(titleBox(page)).toBeVisible({ timeout: 20_000 });
  await titleBox(page).click();
  await page.keyboard.type('Notatka z dyktowania');
  await page.keyboard.press('Enter');
  const id = (await tabsView(page)).active;
  await page.keyboard.type('Wstęp:');
  await page.keyboard.press('Enter');
  await page.keyboard.type('Drugi akapit.');
  await waitSaved(page);
  // The anchor: the end of the first paragraph.
  await page.locator(`${EDITOR} .tf-rich-editor__content > p`).first().click();
  await page.keyboard.press('End');
  const mic = page.locator(`${EDITOR} .tf-rich-editor__mic`).first();
  await expect(mic, 'no microphone in the toolbar (notes-stt not bound?)').toBeVisible({ timeout: 20_000 });

  // Final answers of Core are held: the first until the second arrived, then
  // the second goes in first and the first twice.
  await page.evaluate((sel) => {
    const entry = document.querySelector(sel).entry;
    const deliver = entry.onFrame.bind(entry);
    const held = [];
    window.__finals = [];
    window.__finalsSent = 0;
    const send = entry.store.client.send.bind(entry.store.client);
    entry.store.client.send = (f) => {
      if (f.kind === 'transcribe' && f.final) window.__finalsSent += 1;
      return send(f);
    };
    entry.onFrame = (frame) => {
      if (frame.kind === 'transcript' && frame.final) {
        window.__finals.push({ seq: frame.seq, text: frame.text ?? '', error: frame.error ?? null });
        held.push(frame);
        if (held.length < 2) return undefined;
        const [first, second] = held.splice(0);
        deliver(second);
        deliver(first);
        deliver(first);
        return undefined;
      }
      return deliver(frame);
    };
  }, EDITOR);
  await mic.click();
  const dock = page.locator('.tf-rich-editor__dictation');
  await expect(dock).toBeVisible({ timeout: 10_000 });

  // While the first utterance is being transcribed the user types at the
  // start of the same paragraph and at the end of the other one.
  await page.waitForFunction(() => window.__finalsSent >= 1, null, { timeout: 60_000 });
  await page.locator(`${EDITOR} .tf-rich-editor__content > p`).first().click();
  await page.keyboard.press(process.platform === 'darwin' ? 'Meta+ArrowLeft' : 'Home');
  await page.keyboard.type('Uwaga ');
  await page.locator(`${EDITOR} .tf-rich-editor__content > p`).nth(1).click();
  await page.keyboard.press('End');
  await page.keyboard.type(' Dopisek.');

  // Both answers came; the session ends once nothing is pending.
  await page.waitForFunction(() => window.__finals.length >= 2, null, { timeout: 120_000 });
  await page.locator('.tf-rich-editor__dictation-acts tf-button[icon="stop"]').click();
  await expect(page.locator('.tf-rich-editor__dictation-mark')).toHaveCount(0, { timeout: 60_000 });
  await waitSaved(page);
  const finals = await page.evaluate(() => window.__finals);
  const [p1, p2, ...rest] = await paragraphs(page);
  console.log(`[notes-dictation] ${JSON.stringify({ finals, paragraphs: [p1, p2, ...rest] })}`);

  const texts = finals.sort((a, b) => a.seq - b.seq).map((f) => f.text.trim()).filter(Boolean);
  expect(texts.length, `the model gave no text for the utterances: ${JSON.stringify(finals)}`).toBe(2);
  expect(p1.startsWith('Uwaga Wstęp:'), `typing at the start of the dictated paragraph was lost: ${p1}`).toBe(true);
  const all = [p1, p2, ...rest].join('\n');
  for (const t of texts) {
    expect(all.split(t).length - 1, `"${t}" inserted other than once`).toBe(1);
  }
  // Spoken order, right after the anchor ("Wstęp:"), before the other paragraph.
  const at = texts.map((t) => all.indexOf(t));
  expect(at[0], 'the dictated text is not after the anchor').toBeGreaterThan(all.indexOf('Wstęp:'));
  expect(at[0], 'the utterances are not in spoken order').toBeLessThan(at[1]);
  expect(at[1]).toBeLessThan(all.indexOf('Drugi akapit.'));
  expect(all, 'typing in the other paragraph was lost').toContain('Drugi akapit. Dopisek.');
  await expect.poll(() => noteView(db, id)?.content ?? '', { timeout: 20_000 }).toContain(texts[1]);
  expect(errors, diagnostics(errors, node.proc)).toEqual([]);
});
