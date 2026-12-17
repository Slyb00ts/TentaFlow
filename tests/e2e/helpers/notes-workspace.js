// =============================================================================
// File: tests/e2e/helpers/notes-workspace.js
// Description: Shared helpers of the Notes browser specs (the N3 workspace
//              specs and the N4 editor specs): opening the panel, reading the
//              note list, the tab strip and the collaborative editor
//              (tf-rich-editor) as the user sees them, writing a title and a
//              body the way a user does, and preparing the addon database of a
//              STOPPED node (synthetic notes, folders, the pre-N3 state before
//              migration 006) with the sqlite3 command line tool.
// Example:
//   await stopNode(proc);
//   seedNotes(addonDb(PORT, addonId), syntheticNotes({ owner, count: 2000 }));
//   proc = startBinary({ port: PORT, db: DB, keepDb: true });
//   await openNotes(page, addonId);
//   expect((await listView(page)).rowcount).toBe(2000);
// =============================================================================

const fs = require('fs');
const path = require('path');
const { execFileSync } = require('child_process');
const { expect } = require('@playwright/test');
const zlib = require('zlib');
const { homeForPort, startBinary, waitForServer } = require('./spawn');

const SHELL = '.addon-app-shell';
// N4: the editor is a collaborative room (`collab`) whose images are addon
// files (`file.read`, `file.write`).
const NOTES_PERMISSIONS = ['ui', 'sql.read', 'sql.write', 'state.read', 'state.write', 'directory.read', 'user_info', 'collab', 'file.read', 'file.write'];
// The dashboard served from the working tree, so a spec sees the current
// front end even when the binary was built before the last change to www/.
const WWW_DIR = path.join(__dirname, '../../../tentaflow-core/www');
const MIGRATIONS_DIR = path.join(__dirname, '../../../tentaflow-core/addons/notes/migrations');
const I18N_DIR = path.join(__dirname, '../../../tentaflow-core/addons/notes/i18n');
const tables = new Map();

// Text of a Notes i18n key in the language the dashboard shows (it follows
// the browser's language), with `{name}` arguments filled in.
async function text(page, key, args = {}) {
  const lang = await page.evaluate(() => document.documentElement.lang || 'en');
  if (!tables.has(lang)) tables.set(lang, JSON.parse(fs.readFileSync(path.join(I18N_DIR, `${lang}.json`), 'utf8')));
  const raw = tables.get(lang)[key];
  if (raw == null) throw new Error(`no ${lang} text for ${key}`);
  return raw.replace(/\{(\w+)\}/g, (_, k) => String(args[k] ?? `{${k}}`));
}

const tid = (page, id) => page.locator(`${SHELL} [data-testid="${id}"]`).first();
const cid = (page, id) => page.locator(`${SHELL} [data-component-id="${id}"]`).first();
const EDITOR = `${SHELL} tf-rich-editor`;
const titleBox = (page) => page.locator(`${EDITOR} .tf-rich-editor__title-content`).first();
const contentBox = (page) => page.locator(`${EDITOR} .tf-rich-editor__content`).first();
const NOTE_LIST = `${SHELL} [data-testid="ws-note-list"]`;
const listRow = (page, noteId) => page.locator(`${NOTE_LIST} .tf-list-item[data-key="${noteId}"]`);
const tabItem = (page, id) => page.locator(`${SHELL} [data-testid="ws-tab-strip"] .tf-list-item[data-key="${id}"]`);

// Replaces the text of one editable (title or body) as a user does: click,
// select all of that editor, type. The editor saves on its own (every
// keystroke is a room update); nothing is "left" to commit it.
async function replaceText(page, box, value) {
  await box.click();
  await page.keyboard.press('ControlOrMeta+a');
  if (value === '') await page.keyboard.press('Backspace');
  else await page.keyboard.insertText(value);
}

// The end of the focused editable. WebKit on macOS ignores Meta+End (it
// scrolls), Meta+ArrowDown is the platform's "end of document" in both
// engines.
const DOC_END = process.platform === 'darwin' ? 'Meta+ArrowDown' : 'Control+End';

async function setTitle(page, value) {
  await replaceText(page, titleBox(page), value);
}

// The body as plain text (one paragraph): replaced in the visual editor.
async function saveBody(page, value) {
  await replaceText(page, contentBox(page), value);
  await waitSaved(page);
}

// Save state of the open note (`saved`, `saving`, `unsaved`, `offline`,
// `connecting`), as the editor keeps it for its status row.
async function saveState(page) {
  return page.evaluate((sel) => document.querySelector(`${sel} .tf-rich-editor__save-state`)?.dataset.state ?? null, EDITOR);
}

async function waitSaved(page, timeout = 15_000) {
  await expect.poll(() => saveState(page), { timeout, message: 'the note never reached "saved"' }).toBe('saved');
}

// Mode switch of the status row: visual | source | reading.
async function setMode(page, mode) {
  await page.evaluate(() => document.activeElement?.blur?.());
  await page.locator(`${EDITOR} .tf-rich-editor__status .tf-seg-opt[data-value="${mode}"]`).first().click();
}

// Writes the whole body as markdown through the source mode (tf-code-editor),
// the way a user pastes a prepared text there, and returns to the visual mode.
async function writeMarkdown(page, md) {
  await setMode(page, 'source');
  const code = page.locator(`${EDITOR} tf-code-editor`).first();
  await code.waitFor({ timeout: 20_000 });
  await page.waitForFunction((sel) => document.querySelector(`${sel} tf-code-editor`)?.readOnly === false, EDITOR, { timeout: 20_000 });
  await page.evaluate(({ sel, text }) => {
    const e = document.querySelector(`${sel} tf-code-editor`);
    e.focus();
    e.setSelection({ line: 0, ch: 0 }, { line: 1e6, ch: 0 });
    e.replaceSelection(text);
  }, { sel: EDITOR, text: md });
  await setMode(page, 'visual');
  await expect(contentBox(page)).toBeVisible({ timeout: 20_000 });
  await waitSaved(page);
}

// A tab of the context panel of an editable note (`links`, `toc`, `graph`,
// `info`; folder and tags are under `info`).
async function ctxTab(page, id) {
  await tid(page, 'ws-ctx-tabs').locator(`[role="tab"][data-tab-id="${id}"]`).click();
}

// "Do kosza" of the open note: the menu of its meta row (owner only). The
// move asks first (plan N3 C.5) in the workspace dialog; returns its confirm
// button for the caller to click.
async function trashOpenNote(page) {
  const menu = tid(page, 'ws-meta-menu');
  await menu.locator('tf-button').first().click();
  await menu.locator('tf-menu-item[action="trash"]').click();
  const dialog = page.locator('[data-testid="ws-dialog-modal"]').first();
  await expect(dialog, 'moving a note to the trash did not ask for confirmation').toHaveAttribute('open', /.*/, { timeout: 5_000 });
  return page.locator('[data-testid="ws-dlg-submit"]').first();
}

async function openNotes(page, addonId) {
  const nav = page.locator(`.addon-app-nav-item[data-addon-id="${addonId}"]`);
  await expect(nav).toBeVisible({ timeout: 15_000 });
  await nav.click();
  await waitNotes(page, addonId);
}

async function waitNotes(page, addonId) {
  await expect(page.locator(`${SHELL}[data-addon="${addonId}"]`)).toBeVisible({ timeout: 20_000 });
  await expect(tid(page, 'ws-new-note')).toBeVisible({ timeout: 20_000 });
}

// What the sidebar note list shows: the count the list reports and the
// rendered rows in list order (a virtual list recycles rows).
async function listView(page) {
  return page.evaluate((sel) => {
    const wrap = document.querySelector(sel);
    if (!wrap) return { rowcount: null, rows: [] };
    const items = [...wrap.querySelectorAll('.tf-list-item[data-key]')]
      .sort((a, b) => Number(a.dataset.index) - Number(b.dataset.index));
    return {
      rowcount: Number(wrap.getAttribute('aria-rowcount') ?? items.length),
      rows: items.map((el) => ({
        key: el.dataset.key,
        title: el.querySelector('[data-testid="ws-row-title"]')?.textContent.trim() ?? '',
      })),
    };
  }, NOTE_LIST);
}

// Open tabs in strip order and the active one.
async function tabsView(page) {
  return page.evaluate((shell) => {
    const strip = document.querySelector(`${shell} [data-testid="ws-tab-strip"]`);
    const items = strip ? [...strip.querySelectorAll('.tf-list-item[data-key]')] : [];
    return {
      keys: items.map((el) => el.dataset.key),
      labels: items.map((el) => el.querySelector('[data-testid="ws-tab-label"]')?.textContent.trim() ?? ''),
      active: items.find((el) => el.getAttribute('aria-selected') === 'true')?.dataset.key ?? null,
    };
  }, SHELL);
}

// The editor as shown: title and body text of the open note (null = no
// editor). The body is the text of its blocks joined by newlines.
async function editorView(page) {
  return page.evaluate((sel) => {
    const host = document.querySelector(sel);
    if (!host || !host.isConnected || host.getClientRects().length === 0) return { title: null, content: null };
    const title = host.querySelector('.tf-rich-editor__title-content');
    const body = host.querySelector('.tf-rich-editor__content');
    const blocks = body ? [...body.children].map((b) => b.textContent) : null;
    return { title: title ? title.textContent : null, content: blocks ? blocks.join('\n').trim() : null };
  }, EDITOR);
}

// The note as the node materialized it (note_view, written by Core from the
// room): title and canonical markdown.
function noteView(db, noteId) {
  return sqlite(db, `SELECT title, content FROM note_view WHERE note_id = ${q(noteId)};`, { json: true })[0] ?? null;
}

// Which pane of the stage is shown: note | search | graph | none | multi.
async function paneShown(page) {
  return page.evaluate((shell) => {
    const vis = (id) => {
      const el = document.querySelector(`${shell} [data-testid="${id}"]`);
      return !!el && el.isConnected && el.getClientRects().length > 0;
    };
    const shown = [vis('ws-note-pane') && 'note', vis('ws-search-pane') && 'search', vis('ws-graph-pane') && 'graph'].filter(Boolean);
    if (shown.length === 0) return 'none';
    return shown.length === 1 ? shown[0] : `multi:${shown.join('+')}`;
  }, SHELL);
}

// ----- node and databases --------------------------------------------------

async function stopNode(proc) {
  if (!proc || proc.exitCode != null) return;
  const exited = new Promise((resolve) => proc.once('exit', resolve));
  proc.kill('SIGTERM');
  await exited;
}

// The addon's own SQLite file (orgs/<org>/addons/<instance>/data.db under the
// node's home), found by the instance id so the org directory is not assumed.
function addonDb(port, addonId) {
  const home = process.env.TENTAFLOW_HOME ?? homeForPort(port);
  const found = [];
  const walk = (dir, depth) => {
    if (depth > 6) return;
    let entries;
    try { entries = fs.readdirSync(dir, { withFileTypes: true }); } catch { return; }
    for (const e of entries) {
      const full = path.join(dir, e.name);
      if (!e.isDirectory()) continue;
      if (e.name === addonId && fs.existsSync(path.join(full, 'data.db'))) found.push(path.join(full, 'data.db'));
      else walk(full, depth + 1);
    }
  };
  walk(path.join(home, 'orgs'), 0);
  if (found.length !== 1) throw new Error(`addon db of ${addonId} under ${home}: ${JSON.stringify(found)}`);
  return found[0];
}

// Runs SQL through the sqlite3 CLI; with `json` the rows of the last
// statement come back parsed.
function sqlite(db, sql, { json = false } = {}) {
  const args = json ? ['-json', db] : [db];
  const out = execFileSync('sqlite3', args, { input: sql, maxBuffer: 256 * 1024 * 1024 }).toString();
  if (!json) return out;
  const trimmed = out.trim();
  return trimmed ? JSON.parse(trimmed) : [];
}

const q = (s) => (s == null ? 'NULL' : `'${String(s).replace(/'/g, "''")}'`);

function userId(coreDb, username) {
  const rows = sqlite(coreDb, `SELECT id FROM user_accounts WHERE username = ${q(username)};`, { json: true });
  if (rows.length !== 1) throw new Error(`user ${username} not found in ${coreDb}`);
  return rows[0].id;
}

// INSERT statements of notes (and their shares and folders). The triggers of
// migration 006 run for every row, exactly as for a note the addon writes:
// change clock, word search, purge rules. Each note: {id, owner, title,
// content, created, updated, folder?, pinned?, tags?, deleted?, shares?}.
function notesSql(notes, { n3 = true } = {}) {
  const lines = [];
  for (const n of notes) {
    if (n3) {
      const ms = n.updated * 1000;
      lines.push(
        'INSERT INTO notes (id, org_id, owner_user_id, title, content, content_format, origin, created_at, updated_at, '
        + 'deleted_at, folder_id, pinned, props_json, title_ms, content_ms, props_ms, pinned_ms, folder_ms, trash_ms) VALUES ('
        + [q(n.id), q('org-default'), q(n.owner), q(n.title), q(n.content), q('markdown'), q('typed'), n.created, n.updated,
          n.deleted ?? 'NULL', q(n.folder ?? null), n.pinned ? 1 : 0, q(JSON.stringify({ tags: n.tags ?? [] })),
          ms, ms, ms, ms, ms, ms].join(', ')
        + ');',
      );
    } else {
      // Schema of migrations 001-005: no N3 column exists yet.
      lines.push(
        'INSERT INTO notes (id, org_id, owner_user_id, title, content, content_format, origin, created_at, updated_at, deleted_at) VALUES ('
        + [q(n.id), q('org-default'), q(n.owner), q(n.title), q(n.content), q('markdown'), q('typed'), n.created, n.updated,
          n.deleted ?? 'NULL'].join(', ')
        + ');',
      );
      for (const t of n.tags ?? []) lines.push(`INSERT INTO note_tags (note_id, tag) VALUES (${q(n.id)}, ${q(t)});`);
    }
    for (const s of n.shares ?? []) {
      lines.push(
        'INSERT INTO note_shares (note_id, subject_type, subject_id, access, created_by, created_at) VALUES ('
        + [q(n.id), q(s.type), q(s.id ?? ''), q(s.access ?? 'read'), q(n.owner), n.created].join(', ') + ');',
      );
    }
  }
  return lines.join('\n');
}

function foldersSql(folders) {
  return folders.map((f) => 'INSERT INTO folders (id, org_id, owner_user_id, parent_id, name, position, created_at, updated_at) VALUES ('
    + [q(f.id), q('org-default'), q(f.owner), q(f.parent ?? null), q(f.name), q(f.position), f.created, f.created].join(', ')
    + ');').join('\n');
}

// Writes notes (and folders) into the addon database of a stopped node.
function seedNotes(db, notes, folders = []) {
  sqlite(db, `PRAGMA foreign_keys = ON;\nBEGIN IMMEDIATE;\n${foldersSql(folders)}\n${notesSql(notes)}\nCOMMIT;\n`);
}

// Rebuilds the addon database of a stopped node as a node before N3 had it:
// every Notes object is dropped (the host's own `__tentaflow_*` bookkeeping
// stays), migrations 001-005 run, the pre-N3 rows go in, then 006 runs - the
// same files the host applies, each in its own transaction as the host does.
function rebuildBeforeN3(db, notes) {
  const objects = sqlite(db, "SELECT type, name FROM sqlite_master WHERE name NOT LIKE '__tentaflow_%' AND name NOT LIKE 'sqlite_%' AND type IN ('trigger', 'view', 'table');", { json: true });
  // A virtual table drops its own shadow tables; drop it before those.
  const shadow = new Set(objects.filter((o) => /^note_fts_(data|idx|content|docsize|config)$/.test(o.name)).map((o) => o.name));
  const drops = [
    ...objects.filter((o) => o.type === 'trigger').map((o) => `DROP TRIGGER IF EXISTS "${o.name}";`),
    ...objects.filter((o) => o.type === 'view').map((o) => `DROP VIEW IF EXISTS "${o.name}";`),
    ...objects.filter((o) => o.type === 'table' && !shadow.has(o.name)).map((o) => `DROP TABLE IF EXISTS "${o.name}";`),
  ];
  sqlite(db, `BEGIN IMMEDIATE;\n${drops.join('\n')}\nCOMMIT;\n`);
  const files = fs.readdirSync(MIGRATIONS_DIR).filter((f) => /^\d{3}_.*\.sql$/.test(f)).sort();
  const before = files.filter((f) => f < '006');
  const n3 = files.filter((f) => f >= '006');
  for (const f of before) sqlite(db, `BEGIN;\n${fs.readFileSync(path.join(MIGRATIONS_DIR, f), 'utf8')}\nCOMMIT;\n`);
  sqlite(db, `BEGIN;\n${notesSql(notes, { n3: false })}\nCOMMIT;\n`);
  const t0 = Date.now();
  for (const f of n3) sqlite(db, `BEGIN;\n${fs.readFileSync(path.join(MIGRATIONS_DIR, f), 'utf8')}\nCOMMIT;\n`);
  return { migrations_before: before, migrations_after: n3, migration_ms: Date.now() - t0 };
}

// Waits until the service tick derived tags / links of every note and sent
// every change to readers (marks 'indexed' and 'fanout' at the clock).
async function waitIndexed(db, { timeoutMs = 300_000 } = {}) {
  const t0 = Date.now();
  for (;;) {
    const [row] = sqlite(db, "SELECT (SELECT seq FROM note_feed_clock WHERE id = 1) AS clock, "
      + "(SELECT seq FROM note_feed_marks WHERE name = 'indexed') AS indexed, "
      + "(SELECT seq FROM note_feed_marks WHERE name = 'fanout') AS fanout;", { json: true });
    if (row && row.indexed >= row.clock && row.fanout >= row.clock) return { ...row, waited_ms: Date.now() - t0 };
    if (Date.now() - t0 > timeoutMs) throw new Error(`the tick never caught up: ${JSON.stringify(row)}`);
    await new Promise((r) => setTimeout(r, 500));
  }
}

// ----- a node for one spec file ------------------------------------------------

// A node with an empty storage root and database, the Notes addon installed
// with `permissions`, and the `users` created (admin role, directory names).
// `seed(db, ids)` runs on the STOPPED node with the addon database path and
// the user ids by username (admin included), then the node starts again.
async function freshNotesNode(browser, { port, label, permissions = NOTES_PERMISSIONS, users = [], seed = null, rustLog = 'warn' }) {
  const db = `/tmp/e2e-${label}-${port}.db`;
  fs.rmSync(homeForPort(port), { recursive: true, force: true });
  const start = (keepDb) => startBinary({ port, db, keepDb, rustLog, env: { TENTAFLOW_WWW_DIR: WWW_DIR } });
  let proc = start(false);
  await waitForServer(port, 90_000);
  const { loginAsAdmin } = require('./auth');
  const { installAddonInstance } = require('./addon-setup');
  const page = await browser.newPage({ ignoreHTTPSErrors: true });
  await loginAsAdmin(page, { port });
  const addonId = await installAddonInstance(page, { packageId: 'notes', displayName: `Notatki ${label}`, permissions });
  for (const u of users) {
    const created = await page.evaluate(async (user) => {
      const { ApiBinary } = await import('/js/protocol/api-binary-shim.js');
      return ApiBinary.action('iamCreateUserRequest', {
        username: user.username, password: user.password, displayName: user.displayName, email: '', role: 'admin', groupIds: [],
      });
    }, u);
    if (!created?.userId) throw new Error(`user ${u.username} not created: ${JSON.stringify(created)}`);
  }
  await page.close();
  if (seed) {
    await stopNode(proc);
    const ids = Object.fromEntries(['admin', ...users.map((u) => u.username)].map((name) => [name, userId(db, name)]));
    await seed(addonDb(port, addonId), ids);
    proc = start(true);
    await waitForServer(port, 90_000);
  }
  return { proc, addonId, db, restart: () => start(true) };
}

// ----- images ------------------------------------------------------------------

// A deterministic PNG of `w` x `h` pixels: a colour gradient, so a scaled or
// cropped rendering is visible in a screenshot.
function pngBytes(w = 320, h = 200) {
  const crcTable = Array.from({ length: 256 }, (_, n) => {
    let c = n;
    for (let k = 0; k < 8; k += 1) c = c & 1 ? 0xedb88320 ^ (c >>> 1) : c >>> 1;
    return c >>> 0;
  });
  const crc = (buf) => {
    let c = 0xffffffff;
    for (const b of buf) c = crcTable[(c ^ b) & 0xff] ^ (c >>> 8);
    return (c ^ 0xffffffff) >>> 0;
  };
  const chunk = (type, data) => {
    const len = Buffer.alloc(4);
    len.writeUInt32BE(data.length);
    const body = Buffer.concat([Buffer.from(type, 'ascii'), data]);
    const sum = Buffer.alloc(4);
    sum.writeUInt32BE(crc(body));
    return Buffer.concat([len, body, sum]);
  };
  const ihdr = Buffer.alloc(13);
  ihdr.writeUInt32BE(w, 0);
  ihdr.writeUInt32BE(h, 4);
  ihdr[8] = 8;
  ihdr[9] = 2;
  const raw = Buffer.alloc((w * 3 + 1) * h);
  for (let y = 0; y < h; y += 1) {
    const row = y * (w * 3 + 1);
    for (let x = 0; x < w; x += 1) {
      raw[row + 1 + x * 3] = Math.round((x / w) * 255);
      raw[row + 2 + x * 3] = Math.round((y / h) * 255);
      raw[row + 3 + x * 3] = 160;
    }
  }
  return Buffer.concat([
    Buffer.from([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a]),
    chunk('IHDR', ihdr),
    chunk('IDAT', zlib.deflateSync(raw)),
    chunk('IEND', Buffer.alloc(0)),
  ]);
}

// Pastes `bytes` as an image file into the body at the caret, as the
// clipboard of a screenshot tool delivers it.
async function pasteImage(page, bytes, name = 'obraz.png') {
  await page.evaluate(({ sel, data, name }) => {
    const file = new File([new Uint8Array(data)], name, { type: 'image/png' });
    const dt = new DataTransfer();
    dt.items.add(file);
    const target = document.querySelector(`${sel} .tf-rich-editor__content`);
    target.dispatchEvent(new ClipboardEvent('paste', { clipboardData: dt, bubbles: true, cancelable: true }));
  }, { sel: EDITOR, data: [...bytes], name });
}

// ----- foreign hosts --------------------------------------------------------------

// Records every request of `context` whose host is not the node's: a font,
// an image or a script from anywhere else is a privacy leak (plan C.7, P8d).
function watchForeignRequests(context, port) {
  const foreign = [];
  context.on('request', (req) => {
    const url = req.url();
    if (/^(data|blob):/.test(url)) return;
    let host = '';
    try { host = new URL(url).host; } catch { return; }
    if (host !== `127.0.0.1:${port}`) foreign.push(url);
  });
  return foreign;
}

// ----- synthetic data ------------------------------------------------------

const WORDS = ['projekt', 'spotkanie', 'budżet', 'klient', 'raport', 'zadanie', 'plan', 'notatka', 'pomysł', 'termin',
  'umowa', 'faktura', 'Kraków', 'Gdańsk', 'zespół', 'wdrożenie', 'serwer', 'analiza', 'decyzja', 'ryzyko'];
// Four-letter search tokens: none is a prefix of another, so a word query
// matches exactly the notes carrying that token.
const TOKENS = ['kwab', 'kwac', 'kwad', 'kwaf', 'kwag', 'kwah', 'kwaj', 'kwak', 'kwal', 'kwam', 'kwan', 'kwap'];

// Deterministic notes of one owner: `prefix` keeps ids of several owners
// apart. Note i carries TOKENS[i % 12] and two WORDS; every 50th is pinned.
function syntheticNotes({ owner, count, prefix, base = 1796000000, folders = [] }) {
  const out = [];
  for (let i = 0; i < count; i += 1) {
    const w1 = WORDS[i % WORDS.length];
    const w2 = WORDS[(i * 7 + 3) % WORDS.length];
    const token = TOKENS[i % TOKENS.length];
    out.push({
      id: `note_${prefix}_${String(i).padStart(5, '0')}`,
      owner,
      title: `${w1} ${w2} ${prefix} ${i}`,
      content: `Notatka ${i}: ${w1} i ${w2}. Znacznik ${token}. `
        + 'Treść syntetyczna do pomiaru budżetów obszaru roboczego, kilka zdań, żeby podgląd miał co pokazać. '.repeat(2),
      created: base + i * 60,
      updated: base + i * 60,
      pinned: i % 50 === 0,
      folder: folders.length ? folders[i % (folders.length + 1)]?.id ?? null : null,
      tags: i % 10 === 0 ? [w1.toLowerCase().normalize('NFD').replace(/\p{M}/gu, '').replace(/ł/g, 'l')] : [],
    });
  }
  return out;
}

// Same folding as the browser collection query (spec fold: diacritics off,
// ł -> l, lower case).
const fold = (t) => String(t).normalize('NFD').replace(/\p{M}/gu, '').replace(/ł/g, 'l').replace(/Ł/g, 'L').toLowerCase();

function percentile(sorted, p) {
  if (!sorted.length) return null;
  return sorted[Math.max(1, Math.ceil((p / 100) * sorted.length)) - 1];
}

function stats(samples) {
  const s = [...samples].filter((v) => v != null).sort((a, b) => a - b);
  const r = (v) => (v == null ? null : Math.round(v * 10) / 10);
  return { n: s.length, p50: r(percentile(s, 50)), p95: r(percentile(s, 95)), max: r(s[s.length - 1]) };
}

module.exports = {
  DOC_END,
  SHELL,
  EDITOR,
  WWW_DIR,
  NOTES_PERMISSIONS,
  NOTE_LIST,
  TOKENS,
  text,
  tid,
  cid,
  titleBox,
  contentBox,
  listRow,
  tabItem,
  saveBody,
  setTitle,
  replaceText,
  saveState,
  waitSaved,
  setMode,
  writeMarkdown,
  noteView,
  trashOpenNote,
  ctxTab,
  openNotes,
  waitNotes,
  listView,
  tabsView,
  editorView,
  paneShown,
  stopNode,
  addonDb,
  sqlite,
  userId,
  seedNotes,
  rebuildBeforeN3,
  waitIndexed,
  freshNotesNode,
  pngBytes,
  pasteImage,
  watchForeignRequests,
  syntheticNotes,
  fold,
  stats,
  percentile,
  q,
};
