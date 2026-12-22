// =============================================================================
// File: tests/e2e/notes-external-images.spec.js
// Description: Web images in Notes N4 (plan docs/robocze/notatki-n4/plan-n4.md,
//              C.7), on a real node: a note carrying `![..](https://host/x.png)`
//              makes no request to that host from the editor, the read mode,
//              the source preview, the list or the word search - checked on
//              the network AND as CSP violations, so a blocked attempt is
//              caught too. "Załaduj" brings the picture through Core into a
//              `blob:` URL (the page never asks the web host), "Zapisz w
//              notatce" turns it into an `att:` attachment.
// Example: npx playwright test --project=notes-external-images --project=notes-external-images-webkit
// =============================================================================

const https = require('https');
const { test, expect } = require('@playwright/test');
const { binaryExists, baseUrl } = require('./helpers/spawn');
const { loginAsAdmin } = require('./helpers/auth');
const { collectConsoleErrors, diagnostics } = require('./helpers/addon-setup');
const {
  SHELL, EDITOR, tid, listRow, openNotes, editorView, setMode, noteView, sqlite, q, stopNode, freshNotesNode, addonDb,
  watchForeignRequests,
} = require('./helpers/notes-workspace');

const PORT = 18995;
const HOST = 'zewnetrzny.example';
const NOTE = { id: 'note_web_image', title: 'Notatka z obrazem z sieci', word: 'kwazar' };
// A public PNG Core can fetch; the test skips "Załaduj" when it is unreachable.
const PUBLIC_PNG = 'https://www.google.com/images/branding/googlelogo/2x/googlelogo_color_272x92dp.png';
const MD = [
  `Tekst przed obrazem, słowo ${NOTE.word}.`,
  '',
  `![Wykres z serwera](https://${HOST}/wykres.png)`,
  '',
  `![Logo](${PUBLIC_PNG})`,
  '',
  'Tekst po obrazie.',
].join('\n');

let node;
let db;

function reachable(url) {
  return new Promise((resolve) => {
    const req = https.get(url, { timeout: 8000 }, (res) => {
      res.resume();
      resolve(res.statusCode === 200 && /^image\/png/.test(res.headers['content-type'] ?? ''));
    });
    req.on('error', () => resolve(false));
    req.on('timeout', () => { req.destroy(); resolve(false); });
  });
}

test.beforeAll(async ({ browser }) => {
  test.skip(!binaryExists(), 'tentaflow binary not built (target_shared/{release-fast,release,debug})');
  test.setTimeout(240_000);
  node = await freshNotesNode(browser, {
    port: PORT,
    label: 'notes-external-images',
    seed: (path, ids) => {
      sqlite(path, `INSERT INTO notes (id, org_id, owner_user_id, title, content, content_format, origin, created_at, updated_at, props_json, title_ms, content_ms, props_ms, pinned_ms, folder_ms, trash_ms) VALUES (${q(NOTE.id)}, 'org-default', ${q(ids.admin)}, ${q(NOTE.title)}, ${q(MD)}, 'markdown', 'typed', 1796000000, 1796000000, '{}', 0, 0, 0, 0, 0, 0);`);
    },
  });
  db = addonDb(PORT, node.addonId);
});

test.afterAll(async () => {
  await stopNode(node?.proc);
});

test.use({ locale: 'pl-PL', viewport: { width: 1440, height: 900 } });

test('C.7 a web image is never requested by the page; "Załaduj" goes through Core, "Zapisz w notatce" makes an attachment', async ({ page, context }) => {
  test.setTimeout(180_000);
  const errors = collectConsoleErrors(page);
  const foreign = watchForeignRequests(context, PORT);
  // A request blocked by the CSP never reaches the network log: the
  // violation report is what shows the page tried.
  await context.addInitScript(() => {
    window.__cspViolations = [];
    document.addEventListener('securitypolicyviolation', (e) => window.__cspViolations.push(`${e.violatedDirective} ${e.blockedURI}`));
  });
  const violations = () => page.evaluate(() => window.__cspViolations);
  const webRefs = () => page.evaluate((host) => [...document.querySelectorAll('[src], [srcset], [href]')]
    .map((el) => el.getAttribute('src') ?? el.getAttribute('srcset') ?? el.getAttribute('href'))
    .filter((v) => String(v).includes(host) || String(v).includes('google.com')), HOST);

  // Read beside the page, not by navigating it: a navigation cut short by
  // the login leaves aborted loads in WebKit's console.
  const response = await context.request.get(`${baseUrl(PORT)}/`, { ignoreHTTPSErrors: true });
  const csp = response.headers()['content-security-policy'] ?? '';
  expect(csp, 'no img-src limit in the CSP').toMatch(/img-src 'self' data: blob:(;|$)/);
  await loginAsAdmin(page, { port: PORT });
  await openNotes(page, node.addonId);

  // The list (preview of the note).
  await expect(listRow(page, NOTE.id)).toBeVisible({ timeout: 20_000 });
  // The editor: both images are placeholders naming their host.
  await listRow(page, NOTE.id).click();
  await expect.poll(async () => (await editorView(page))?.title ?? '', { timeout: 20_000 }).toBe(NOTE.title);
  const placeholders = page.locator(`${EDITOR} .tf-rich-editor__content .tf-rich-editor__image--external`);
  await expect(placeholders).toHaveCount(2);
  await expect(placeholders.first().locator('.tf-rich-editor__image-label')).toContainText(HOST);
  await expect(placeholders.first().locator('.tf-rich-editor__image-alt')).toHaveText('Wykres z serwera');
  // Read mode and the source (with its preview when the pane is wide enough).
  await setMode(page, 'reading');
  await page.waitForTimeout(500);
  await setMode(page, 'source');
  await page.waitForTimeout(1500);
  const preview = page.locator(`${EDITOR} .tf-rich-editor__preview-body`);
  const previewShown = await preview.isVisible();
  if (previewShown) await expect(preview).toContainText('Tekst po obrazie');
  await setMode(page, 'visual');
  // The word search: the note is a hit with its snippet.
  await tid(page, 'ws-tab-search').click();
  await tid(page, 'ws-search-words').click();
  const box = page.locator(`${SHELL} [data-testid="ws-fts-box"] input`);
  await box.fill(NOTE.word);
  await box.press('Enter');
  await expect(page.locator(`${SHELL} [data-testid="ws-fts-list"] .tf-list-item[data-key]`)).toHaveCount(1, { timeout: 15_000 });
  await page.waitForTimeout(1000);
  expect(foreign, 'requests to a foreign host').toEqual([]);
  expect(await violations(), 'the page tried to load a web image (CSP)').toEqual([]);
  expect(await webRefs(), 'a web image URL in the DOM').toEqual([]);
  console.log(`[notes-external-images] no request in editor, read, source (preview ${previewShown ? 'shown' : 'not shown at this width'}), list, search`);

  // "Załaduj" - only through Core.
  test.skip(!(await reachable(PUBLIC_PNG)), `${PUBLIC_PNG} unreachable from this machine`);
  await page.locator(`${SHELL} [data-testid="ws-tab-strip"] .tf-list-item[data-key="${NOTE.id}"]`).click();
  const logo = placeholders.nth(1);
  await logo.locator('tf-button').filter({ hasText: 'Załaduj' }).click();
  const img = page.locator(`${EDITOR} .tf-rich-editor__content img.tf-rich-editor__image-img`).first();
  await expect(img).toBeVisible({ timeout: 30_000 });
  expect(await img.getAttribute('src')).toMatch(/^blob:/);
  expect(await img.evaluate((el) => el.naturalWidth)).toBeGreaterThan(100);
  // The other web image stays a placeholder.
  await expect(placeholders.first().locator('.tf-rich-editor__image-label')).toContainText(HOST);
  const before = noteView(db, NOTE.id)?.content ?? '';
  expect(before, 'loading changed the note').toContain(`](${PUBLIC_PNG})`);

  // "Zapisz w notatce" - the image becomes an attachment of the note.
  await logo.locator('.tf-rich-editor__image-save').click();
  await expect.poll(() => noteView(db, NOTE.id)?.content ?? '', { timeout: 30_000 }).toMatch(/!\[Logo\]\(att:[^)\s]+\)/);
  expect(noteView(db, NOTE.id).content, 'the other web image was rewritten').toContain(`](https://${HOST}/wykres.png)`);
  expect(foreign, 'requests to a foreign host').toEqual([]);
  expect(await violations(), 'the page tried to load a web image (CSP)').toEqual([]);
  expect(errors, diagnostics(errors, node.proc)).toEqual([]);
});
