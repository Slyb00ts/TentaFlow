// =============================================================================
// File: tests/e2e/notes-editor.spec.js
// Description: The Notes N4 editor (tf-rich-editor on a Core room) driven as a
//              user on a real node (plan docs/robocze/notatki-n4/plan-n4.md,
//              section C and "Kolejność" item 6):
//              - C.1: every file of the canonical richdoc corpus, stored as a
//                pre-N4 note, opens in the editor without a single update
//                (K4), with as many blocks as the room's document, and the
//                node's materialization equal to the file;
//              - C.6: toolbar formatting, a table from the grid with Tab and
//                rows / columns added and removed, a pasted image that is
//                still there after a reload, the materialized GFM table and
//                `att:` image; a read grant of that image is useless on
//                another user's connection;
//              - table handles: rows and columns dragged, the header row
//                stays first, Alt+arrow moves a row;
//              - image width (one change on release, 10 px steps) and caption;
//              - C.4: "saved" after the last keystroke, a reload after it, a
//                tab closed 100 ms after typing still reaches the
//                materialization and the word index;
//              - fonts and every other request stay on the node.
// Example: npx playwright test --project=notes-editor --project=notes-editor-webkit
// =============================================================================

const fs = require('fs');
const path = require('path');
const { test, expect } = require('@playwright/test');
const { binaryExists, baseUrl } = require('./helpers/spawn');
const { loginAsAdmin } = require('./helpers/auth');
const { collectConsoleErrors, diagnostics } = require('./helpers/addon-setup');
const {
  SHELL, EDITOR, tid, titleBox, contentBox, listRow, openNotes, tabsView, editorView, saveState, waitSaved, writeMarkdown,
  setMode, noteView, sqlite, q, stopNode, freshNotesNode, pngBytes, pasteImage, watchForeignRequests, stats,
  DOC_END,
} = require('./helpers/notes-workspace');

const PORT = 18995;
const USER_B = { username: 'edytorb', password: 'Edytor-B-pass-w0rd-1', displayName: 'Edytor B' };
const CORPUS_DIR = path.join(__dirname, '../../tentaflow-richdoc/tests/corpus/canonical');
const CORPUS = fs.readdirSync(CORPUS_DIR).filter((f) => f.endsWith('.md')).sort()
  .map((f, i) => ({ id: `note_corpus_${i}`, file: f, title: `Korpus ${f.replace(/\.md$/, '')}`, md: fs.readFileSync(path.join(CORPUS_DIR, f), 'utf8') }));
// Plan C.4: "Zapisano" within 600 ms (p95) of the last keystroke.
const SAVED_P95_MS = 600;
const SAVE_ROUNDS = 20;

let node;
let addonDbPath;

test.beforeAll(async ({ browser }) => {
  test.skip(!binaryExists(), 'tentaflow binary not built (target_shared/{release-fast,release,debug})');
  test.setTimeout(300_000);
  node = await freshNotesNode(browser, {
    port: PORT,
    label: 'notes-editor',
    users: [USER_B],
    // The corpus as notes written before N4: Core builds their first room
    // update from the stored markdown (plan A.3.2).
    seed: (db, ids) => {
      const base = 1796000000;
      const rows = CORPUS.map((c, i) => `INSERT INTO notes (id, org_id, owner_user_id, title, content, content_format, origin, created_at, updated_at, props_json, title_ms, content_ms, props_ms, pinned_ms, folder_ms, trash_ms) VALUES (${q(c.id)}, 'org-default', ${q(ids.admin)}, ${q(c.title)}, ${q(c.md)}, 'markdown', 'typed', ${base + i}, ${base + i}, '{}', 0, 0, 0, 0, 0, 0);`);
      sqlite(db, `BEGIN IMMEDIATE;\n${rows.join('\n')}\nCOMMIT;\n`);
    },
  });
  addonDbPath = require('./helpers/notes-workspace').addonDb(PORT, node.addonId);
});

test.afterAll(async () => {
  await stopNode(node?.proc);
});

test.use({ locale: 'pl-PL', viewport: { width: 1440, height: 900 } });

// ----- driving the editor ---------------------------------------------------------

const toolbarButton = (page, icon) => page.locator(`${EDITOR} .tf-rich-editor__toolbar tf-button[icon="${icon}"]`).first();
// "More" keeps what the row has no room for (lists, link, image, table fold
// first): a button is clicked where the user finds it.
const FOLDED = { list: 'bullet_list', 'list-ordered': 'ordered_list', link: 'link', table: 'table' };

async function toolbar(page, icon) {
  if (await toolbarButton(page, icon).isVisible()) {
    await toolbarButton(page, icon).click();
    return;
  }
  await toolbarButton(page, 'more').click();
  await page.locator(`tf-menu.tf-rich-editor__menu[open] tf-menu-item[action="${FOLDED[icon]}"]`).click();
}

// An entry of the toolbar's table menu for the cell at the caret (inside
// "more" when the table button is folded).
async function tableMenu(page, action) {
  if (await toolbarButton(page, 'table').isVisible()) {
    await toolbarButton(page, 'table').click();
    await page.locator(`tf-menu.tf-rich-editor__menu[open] tf-menu-item[action="${action}"]`).click();
    return;
  }
  await toolbarButton(page, 'more').click();
  await page.locator(`tf-menu.tf-rich-editor__menu[open] tf-menu-item[action="table:${action}"]`).click();
}

async function selectBack(page, chars) {
  for (let i = 0; i < chars; i += 1) await page.keyboard.press('Shift+ArrowLeft');
}

// A new note with `title`; the caret ends in the empty body. Returns its id.
async function newNote(page, title) {
  await tid(page, 'ws-new-note').click();
  await expect(titleBox(page)).toBeVisible({ timeout: 20_000 });
  await titleBox(page).click();
  await page.keyboard.type(title);
  await page.keyboard.press('Enter');
  const id = (await tabsView(page)).active;
  expect(id, 'the new note has no tab').toMatch(/^note_/);
  return id;
}

// The editor of `id` bound to its room and showing it.
async function editorReady(page, id) {
  await page.waitForFunction(({ sel, id }) => {
    const el = document.querySelector(sel);
    return !!el?.entry && el.entry.docId === id && el.entry.ready === true && !!el.view;
  }, { sel: EDITOR, id }, { timeout: 30_000 });
}

const docOf = (db, id) => noteView(db, id)?.content ?? '';

async function images(page) {
  return page.evaluate((sel) => {
    const el = document.querySelector(sel);
    const out = [];
    el.view.state.doc.descendants((n) => {
      if (n.type.name === 'image') out.push({ src: n.attrs.src, width: n.attrs.width, title: n.attrs.title });
    });
    return out;
  }, EDITOR);
}

// ----- tests ------------------------------------------------------------------------

test.describe('Notes N4 editor', () => {
  test('C.1 corpus: opening a converted note writes nothing, keeps every block, materializes back to the file', async ({ page }) => {
    test.setTimeout(240_000);
    const errors = collectConsoleErrors(page);
    await loginAsAdmin(page, { port: PORT });
    await openNotes(page, node.addonId);
    const results = [];
    for (const c of CORPUS) {
      // Core built the first update in the background and materialized it.
      await expect.poll(() => docOf(addonDbPath, c.id).trimEnd(), { timeout: 60_000, message: `${c.file}: materialization differs from the file` })
        .toBe(c.md.trimEnd());
      await tid(page, 'ws-filter').locator('input').fill(c.title);
      await listRow(page, c.id).click();
      await editorReady(page, c.id);
      // Long enough for any "repair" of the binding to have been sent.
      await page.waitForTimeout(1500);
      const probe = await page.evaluate((sel) => {
        const el = document.querySelector(sel);
        const e = el.entry;
        let pm = 0;
        el.view.state.doc.descendants((n) => { if (!n.isText) pm += 1; });
        const countY = (frag) => {
          let n = 0;
          for (const child of frag.toArray()) {
            // An XmlElement has a node name; XmlText (marked text) has none.
            if (typeof child.nodeName === 'string') n += 1 + countY(child);
          }
          return n;
        };
        const body = e.ydoc.getXmlFragment('body');
        return {
          localUpdates: e.seq, pending: e.pending.length, pmBlocks: el.view.state.doc.childCount, yBlocks: body.length,
          pmNodes: pm, yNodes: countY(body), title: el.titleView?.state.doc.textContent ?? null, yTitle: e.ydoc.getText('title').toString(),
        };
      }, EDITOR);
      results.push({ file: c.file, ...probe });
      expect(probe.localUpdates, `${c.file}: opening the note wrote an update (K4)`).toBe(0);
      expect(probe.pending, `${c.file}: an unsaved local change after opening`).toBe(0);
      expect(probe.pmBlocks, `${c.file}: the editor shows another number of blocks than the room holds`).toBe(probe.yBlocks);
      expect(probe.pmNodes, `${c.file}: the editor dropped or added nodes of the room's document`).toBe(probe.yNodes);
      expect(probe.title).toBe(probe.yTitle);
    }
    await tid(page, 'ws-filter').locator('input').fill('');
    // The rooms took no edit: only the first update of each note exists, and
    // the materialization is still the file.
    const edits = sqlite(addonDbPath, `SELECT note_id, kind FROM note_updates WHERE note_id LIKE 'note_corpus_%' AND kind <> 0;`, { json: true });
    console.log(`[notes-editor] corpus ${JSON.stringify(results)}`);
    expect(edits, 'opening the corpus stored edits').toEqual([]);
    for (const c of CORPUS) expect(docOf(addonDbPath, c.id).trimEnd(), c.file).toBe(c.md.trimEnd());
    expect(errors, diagnostics(errors, node.proc)).toEqual([]);
  });

  test('C.6 toolbar, table and pasted image reach the materialization; the image survives a reload; a grant is useless to another user', async ({ page, browser }) => {
    test.setTimeout(240_000);
    const errors = collectConsoleErrors(page);
    await loginAsAdmin(page, { port: PORT });
    await openNotes(page, node.addonId);
    const k = page.keyboard;
    const id = await newNote(page, `Formatowanie ${Date.now().toString(36)}`);
    await editorReady(page, id);

    // Heading from the block menu, then B / I / U, a list, a size, a link.
    await page.locator(`${EDITOR} .tf-rich-editor__toolbar .tf-rich-editor__select`).first().click();
    await page.locator('tf-menu.tf-rich-editor__menu[open] tf-menu-item[action="h2"]').click();
    await k.type('Cel wdrożenia');
    await k.press('Enter');
    for (const [icon, word] of [['bold', 'gruby'], ['italic', 'kursywa'], ['underline', 'podkreślony']]) {
      await toolbar(page, icon);
      await k.type(word);
      await toolbar(page, icon);
      await k.type(' ');
    }
    await k.press('Enter');
    await toolbar(page, 'list');
    await k.type('punkt jeden');
    await k.press('Enter');
    await k.type('punkt dwa');
    await k.press('Enter');
    await k.press('Enter');
    await k.type('duży tekst');
    await selectBack(page, 'duży tekst'.length);
    await page.locator(`${EDITOR} .tf-rich-editor__toolbar .tf-rich-editor__select`).nth(1).click();
    await page.locator('tf-menu.tf-rich-editor__menu[open] tf-menu-item[action="l"]').click();
    await k.press('ArrowRight');
    await k.press('Enter');
    await k.type('link tutaj');
    await selectBack(page, 5);
    await toolbar(page, 'link');
    await page.locator('tf-modal[open] tf-input input').fill('https://example.com/plan');
    await k.press('Enter');
    await expect(page.locator('tf-modal[open]')).toHaveCount(0);
    await k.press('ArrowRight');
    await k.press('Enter');

    // Table from the grid: 3 columns x 2 rows; Tab walks the cells and adds a
    // row at the end.
    await toolbar(page, 'table');
    await page.locator('tf-grid-picker .tf-grid-picker__row').nth(1).locator('.tf-grid-picker__cell').nth(2).click();
    for (const cell of ['Kto', 'Co', 'Kiedy', 'Ala', 'plan', 'pon']) {
      await k.type(cell);
      await k.press('Tab');
    }
    await k.type('Ola');
    const table = page.locator(`${EDITOR} .tf-rich-editor__content table`).first();
    await expect(table.locator('tr')).toHaveCount(3);
    // The toolbar's table menu at the caret: a column and a row added, then
    // removed again.
    await table.locator('td').first().click();
    // The commands act on the cell at the caret, which stays where it was:
    // the new column / row is clicked before it is deleted.
    await tableMenu(page, 'col-after');
    await expect(table.locator('tr').first().locator('th')).toHaveCount(4);
    await table.locator('tr').nth(1).locator('td').nth(1).click();
    await tableMenu(page, 'col-delete');
    await expect(table.locator('tr').first().locator('th')).toHaveCount(3);
    await tableMenu(page, 'row-after');
    await expect(table.locator('tr')).toHaveCount(4);
    await table.locator('tr').nth(2).locator('td').first().click();
    await tableMenu(page, 'row-delete');
    await expect(table.locator('tr')).toHaveCount(3);

    // An image pasted after the link paragraph.
    await page.locator(`${EDITOR} .tf-rich-editor__content a`).first().click();
    await pasteImage(page, pngBytes(320, 200), 'schemat.png');
    const img = page.locator(`${EDITOR} .tf-rich-editor__image-img`).first();
    await expect(img).toHaveAttribute('src', /^blob:/, { timeout: 30_000 });
    await waitSaved(page);
    const [image] = await images(page);
    expect(image.src).toMatch(/^att:[0-9a-f]{64}$/);

    const md = await expect.poll(() => docOf(addonDbPath, id), { timeout: 20_000 }).toContain('| Kto | Co | Kiedy |').then(() => docOf(addonDbPath, id));
    console.log(`[notes-editor] materialized ${JSON.stringify(md)}`);
    for (const part of ['## Cel wdrożenia', '**gruby**', '*kursywa*', '<u>podkreślony</u>', '- punkt jeden', '- punkt dwa',
      '[duży tekst]{size=l}', '[tutaj](https://example.com/plan)', '| --- | --- | --- |', '| Ala | plan | pon |', '| Ola |  |  |',
      `](${image.src})`]) {
      expect(md, `the materialization lacks ${part}`).toContain(part);
    }

    // A reload shows the image again, read through a fresh grant.
    await page.reload();
    await expect(tid(page, 'ws-new-note')).toBeVisible({ timeout: 20_000 });
    await editorReady(page, id);
    await expect(img).toHaveAttribute('src', /^blob:/, { timeout: 30_000 });
    expect(await img.evaluate((el) => el.naturalWidth)).toBe(320);

    // The read grant A's connection got is bound to it: B (no right to the
    // note) presenting it is refused.
    const grant = await page.evaluate(async ({ sel, fileId }) => {
      const reply = await document.querySelector(sel).entry.request({ kind: 'read_attachment', fileId }, (f) => f.kind === 'attachment' && f.fileId === fileId);
      return reply.grant ? [...reply.grant] : null;
    }, { sel: EDITOR, fileId: image.src.slice(4) });
    expect(grant, 'the owner got no read grant').not.toBeNull();
    const ctxB = await browser.newContext({ ignoreHTTPSErrors: true });
    const pageB = await ctxB.newPage();
    await loginAsAdmin(pageB, { port: PORT, username: USER_B.username, password: USER_B.password });
    const byB = await pageB.evaluate(async (g) => {
      const { ApiBinary } = await import('/js/protocol/api-binary-shim.js');
      try {
        const r = await ApiBinary.one('addonDocumentFileReadRequest', { grant: new Uint8Array(g), offset: 0, len: 1024 });
        return { ok: true, bytes: r?.data?.length ?? r?.bytes?.length ?? null };
      } catch (e) {
        return { ok: false, code: e?.code ?? null, message: String(e?.message ?? e).slice(0, 120) };
      }
    }, grant);
    console.log(`[notes-editor] foreign grant ${JSON.stringify(byB)}`);
    expect(byB.ok, 'another user read the attachment with a grant of the owner').toBe(false);
    await ctxB.close();
    expect(errors, diagnostics(errors, node.proc)).toEqual([]);
  });

  test('table handles: rows and columns move by dragging and Alt+arrow, the header row stays first', async ({ page }) => {
    test.setTimeout(180_000);
    const errors = collectConsoleErrors(page);
    await loginAsAdmin(page, { port: PORT });
    await openNotes(page, node.addonId);
    const id = await newNote(page, `Uchwyty tabeli ${Date.now().toString(36)}`);
    await editorReady(page, id);
    await page.keyboard.type('x');
    await writeMarkdown(page, [
      'Ocena pomysłów:', '',
      '| Pomysł | Kto | Dni |', '| --- | --- | ---: |',
      '| Pierwszy | Ala | 2 |', '| Drugi | Ola | 5 |', '| Trzeci | Ela | 8 |', '',
    ].join('\n'));
    const table = page.locator(`${EDITOR} .tf-rich-editor__content table`).first();
    await expect(table.locator('tr')).toHaveCount(4, { timeout: 20_000 });
    const rows = () => table.evaluate((t) => [...t.rows].map((r) => r.cells[0].textContent));
    const cols = () => table.evaluate((t) => [...t.rows[0].cells].map((c) => c.textContent));
    await table.locator('td').nth(1).click();
    const rowBar = (i) => page.locator('.tf-table-handles__bar[data-kind="row"]').nth(i);
    const colBar = (i) => page.locator('.tf-table-handles__bar[data-kind="col"]').nth(i);
    await expect(rowBar(0)).toBeVisible();

    // The header row offers neither "row above" nor "delete row".
    await rowBar(0).click();
    const headerMenu = await page.evaluate(() => [...document.querySelectorAll('tf-menu.tf-table-handles__menu[open] tf-menu-item')]
      .map((i) => [i.getAttribute('action'), i.hasAttribute('disabled')]));
    await page.keyboard.press('Escape');
    expect(Object.fromEntries(headerMenu)['row-before'], 'the header row can get a row above').toBe(true);
    expect(Object.fromEntries(headerMenu)['row-delete'], 'the header row can be deleted alone').toBe(true);

    const drag = async (bar, dx, dy) => {
      const b = await bar.boundingBox();
      const x = b.x + b.width / 2;
      const y = b.y + b.height / 2;
      await page.mouse.move(x, y);
      await page.mouse.down();
      await page.mouse.move(x + dx / 2, y + dy / 2, { steps: 4 });
      await page.mouse.move(x + dx, y + dy, { steps: 6 });
      await page.mouse.up();
    };
    const rowH = (await table.locator('tr').nth(1).boundingBox()).height;
    // "Pierwszy" dragged below "Trzeci".
    await drag(rowBar(1), 0, rowH * 2.2);
    await expect.poll(rows).toEqual(['Pomysł', 'Drugi', 'Trzeci', 'Pierwszy']);
    // A body row dragged above the header lands below it.
    await drag(rowBar(2), 0, -rowH * 3);
    await expect.poll(rows).toEqual(['Pomysł', 'Trzeci', 'Drugi', 'Pierwszy']);
    // The first column dragged to the right of the second.
    const colW = (await table.locator('th').first().boundingBox()).width;
    await drag(colBar(0), colW * 1.3, 0);
    await expect.poll(cols).toEqual(['Kto', 'Pomysł', 'Dni']);
    // Alt+ArrowDown on a focused row bar.
    await rowBar(1).locator('button').focus();
    await page.keyboard.press('Alt+ArrowDown');
    await expect.poll(rows).toEqual(['Kto', 'Ola', 'Ela', 'Ala']);
    await waitSaved(page);
    await expect.poll(() => docOf(addonDbPath, id), { timeout: 20_000 })
      .toContain('| Kto | Pomysł | Dni |\n| --- | --- | ---: |\n| Ola | Drugi | 5 |\n| Ela | Trzeci | 8 |\n| Ala | Pierwszy | 2 |');

    // "+" beside the last column and under the last row; the bar menus
    // delete what they were opened on.
    await table.locator('td').first().click();
    await page.locator('.tf-table-handles__add--col').click();
    await expect.poll(cols).toEqual(['Kto', 'Pomysł', 'Dni', '']);
    await page.locator('.tf-table-handles__add--row').click();
    await expect.poll(rows).toEqual(['Kto', 'Ola', 'Ela', 'Ala', '']);
    await colBar(3).click();
    await page.locator('tf-menu.tf-table-handles__menu[open] tf-menu-item[action="col-delete"]').click();
    await expect.poll(cols, { message: '"Usuń kolumnę" from the column handle did nothing' }).toEqual(['Kto', 'Pomysł', 'Dni']);
    await rowBar(4).click();
    await page.locator('tf-menu.tf-table-handles__menu[open] tf-menu-item[action="row-delete"]').click();
    await expect.poll(rows, { message: '"Usuń wiersz" from the row handle did nothing' }).toEqual(['Kto', 'Ola', 'Ela', 'Ala']);
    expect(errors, diagnostics(errors, node.proc)).toEqual([]);
  });

  test('image width snaps in 10 px steps with one change on release; the caption is the title; both survive a reload', async ({ page }) => {
    test.setTimeout(180_000);
    const errors = collectConsoleErrors(page);
    await loginAsAdmin(page, { port: PORT });
    await openNotes(page, node.addonId);
    const id = await newNote(page, `Obraz z podpisem ${Date.now().toString(36)}`);
    await editorReady(page, id);
    await page.keyboard.type('Obraz poniżej.');
    await pasteImage(page, pngBytes(640, 360), 'czasy-indeksowania.png');
    const img = page.locator(`${EDITOR} .tf-rich-editor__image-img`).first();
    await expect(img).toHaveAttribute('src', /^blob:/, { timeout: 30_000 });
    await waitSaved(page);
    await img.click();
    const right = page.locator('.tf-rich-editor__image--selected .tf-rich-editor__image-handle--right');
    await expect(right).toBeVisible();
    const before = await page.evaluate((sel) => document.querySelector(sel).entry.seq, EDITOR);
    const hb = await right.boundingBox();
    await page.mouse.move(hb.x + hb.width / 2, hb.y + hb.height / 2);
    await page.mouse.down();
    await page.mouse.move(hb.x - 40, hb.y + hb.height / 2, { steps: 5 });
    await page.mouse.move(hb.x - 133, hb.y + hb.height / 2, { steps: 5 });
    const badge = await page.locator('.tf-rich-editor__image--selected .tf-rich-editor__image-badge').textContent();
    const during = await page.evaluate((sel) => document.querySelector(sel).entry.seq, EDITOR);
    await page.mouse.up();
    await expect.poll(async () => (await images(page))[0].width).not.toBeNull();
    const after = await page.evaluate((sel) => document.querySelector(sel).entry.seq, EDITOR);
    const { width } = (await images(page))[0];
    console.log(`[notes-editor] resize ${JSON.stringify({ badge, width, updates_while_dragging: during - before, updates_on_release: after - during })}`);
    expect(during - before, 'dragging the handle wrote updates before the release').toBe(0);
    expect(after - during, 'the release wrote other than one change').toBe(1);
    expect(width % 10, 'the width is not a 10 px step').toBe(0);
    expect(width).toBeGreaterThanOrEqual(120);
    expect(width).toBeLessThanOrEqual(760);
    expect(badge).toContain(`${width}`);

    await page.locator(`${EDITOR} .tf-rich-editor__image-caption`).first().click();
    await page.keyboard.type('Czasy indeksowania na trzech maszynach');
    await page.keyboard.press('Enter');
    await expect.poll(async () => (await images(page))[0].title).toBe('Czasy indeksowania na trzech maszynach');
    await waitSaved(page);
    const src = (await images(page))[0].src;
    await expect.poll(() => docOf(addonDbPath, id), { timeout: 20_000 })
      .toContain(`](${src} "Czasy indeksowania na trzech maszynach"){width=${width}}`);

    await page.reload();
    await expect(tid(page, 'ws-new-note')).toBeVisible({ timeout: 20_000 });
    await editorReady(page, id);
    await expect(img).toHaveAttribute('src', /^blob:/, { timeout: 30_000 });
    expect((await images(page))[0]).toEqual({ src, width, title: 'Czasy indeksowania na trzech maszynach' });
    await expect(page.locator(`${EDITOR} figcaption`).first()).toHaveText('Czasy indeksowania na trzech maszynach');
    expect(Math.round((await img.boundingBox()).width)).toBe(width);
    expect(errors, diagnostics(errors, node.proc)).toEqual([]);
  });

  test('C.4 saved within budget after the last keystroke; reload shows it; a tab closed 100 ms after typing still reaches the index', async ({ page, context }) => {
    test.setTimeout(240_000);
    const errors = collectConsoleErrors(page);
    await loginAsAdmin(page, { port: PORT });
    await openNotes(page, node.addonId);
    const id = await newNote(page, `Zapis ${Date.now().toString(36)}`);
    await editorReady(page, id);
    await page.keyboard.type('Początek.');
    await waitSaved(page);

    // t0 = the last input event, t1 = the status says "saved".
    const samples = [];
    for (let k = 0; k < SAVE_ROUNDS; k += 1) {
      await page.evaluate((sel) => {
        const probe = { t0: null, t1: null };
        window.__save = probe;
        const host = document.querySelector(`${sel} .tf-rich-editor__save-state`);
        const check = () => {
          if (probe.t0 != null && probe.t1 == null && host.dataset.state === 'saved') {
            probe.t1 = performance.now();
            obs.disconnect();
          }
        };
        window.addEventListener('input', () => { probe.t0 = performance.now(); probe.t1 = null; }, true);
        const obs = new MutationObserver(check);
        obs.observe(host, { attributes: true, attributeFilter: ['data-state'] });
      }, EDITOR);
      await page.keyboard.type(` s${k}`, { delay: 30 });
      await page.waitForFunction(() => window.__save.t1 != null, null, { timeout: 10_000 });
      samples.push(await page.evaluate(() => window.__save.t1 - window.__save.t0));
    }
    const saved = stats(samples);
    console.log(`[notes-editor] saved_after_last_key ${JSON.stringify({ ...saved, samples: samples.map((v) => Math.round(v)) })}`);
    expect(saved.p95, '"saved" later than the budget after the last keystroke').toBeLessThan(SAVED_P95_MS);

    // Reload after "saved": the text is there.
    const shown = (await editorView(page)).content;
    await page.reload();
    await expect(tid(page, 'ws-new-note')).toBeVisible({ timeout: 20_000 });
    await editorReady(page, id);
    await expect.poll(async () => (await editorView(page)).content).toBe(shown);

    // A second tab types a new word and is closed 100 ms later: the room
    // still materializes it and the word index finds it.
    const word = `zamkniecie${Date.now().toString(36)}`;
    const tab = await context.newPage();
    await tab.goto(`${baseUrl(PORT)}/`);
    await openNotes(tab, node.addonId);
    await listRow(tab, id).click();
    await editorReady(tab, id);
    await contentBox(tab).click();
    await tab.keyboard.press(DOC_END);
    await tab.keyboard.type(` ${word}`);
    await tab.waitForTimeout(100);
    await tab.close();
    await expect.poll(() => docOf(addonDbPath, id), { timeout: 30_000, message: 'the word never reached the materialization' }).toContain(word);
    await expect.poll(() => sqlite(addonDbPath, `SELECT note_id FROM note_fts WHERE note_fts MATCH ${q(word)};`, { json: true }).map((r) => r.note_id), {
      timeout: 30_000, message: 'the word index never found the word',
    }).toEqual([id]);
    expect(errors, diagnostics(errors, node.proc)).toEqual([]);
  });

  test('fonts and every request stay on the node', async ({ page, context }) => {
    test.setTimeout(180_000);
    const foreign = watchForeignRequests(context, PORT);
    const errors = collectConsoleErrors(page);
    await loginAsAdmin(page, { port: PORT });
    // Asked for apart from the page: WebKit reports no headers for a document
    // it takes from its cache.
    const csp = (await page.request.get(`${baseUrl(PORT)}/`)).headers()['content-security-policy'] ?? '';
    await page.goto(`${baseUrl(PORT)}/`);
    await openNotes(page, node.addonId);
    const id = await newNote(page, 'Plan wdrożenia Q3');
    await editorReady(page, id);
    await page.keyboard.type('x');
    await writeMarkdown(page, [
      'Wdrożenie modułu notatek w trzecim kwartale. #projekt #q3', '',
      '## Cel', '', 'Jedna warstwa wiedzy dla notatek i projektów, **bez kopiowania danych**.', '',
      '## Kroki', '', '1. Przegląd', '2. Testy', '3. Wdrożenie', '',
      '| Krok | Kto | Dni |', '| --- | --- | ---: |', '| Przegląd | Ala | 2 |', '| Testy | Ola | 5 |', '',
    ].join('\n'));
    await page.locator(`${EDITOR} .tf-rich-editor__content ol`).first().click();
    await pasteImage(page, pngBytes(640, 360), 'czasy.png');
    await expect(page.locator(`${EDITOR} .tf-rich-editor__image-img`).first()).toHaveAttribute('src', /^blob:/, { timeout: 30_000 });
    await waitSaved(page);
    const fonts = await page.evaluate(async () => {
      await document.fonts.ready;
      return [...document.fonts].filter((f) => f.status === 'loaded').map((f) => f.family.replace(/"/g, ''));
    });
    console.log(`[notes-editor] fonts ${JSON.stringify({ fonts: [...new Set(fonts)], csp })}`);
    expect(csp, 'the CSP lets fonts come from elsewhere').toContain("font-src 'self' data:");
    expect([...new Set(fonts)], 'Manrope is not loaded').toContain('Manrope');
    expect(foreign, 'requests left the node (fonts, images, scripts)').toEqual([]);
    expect(errors, diagnostics(errors, node.proc)).toEqual([]);
  });
});
