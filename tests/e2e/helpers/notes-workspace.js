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
//   proc = startBinary({ port: PORT, home: homeForPort(PORT), db: DB, keepDb: true });
//   await openNotes(page, addonId);
//   expect((await listView(page)).rowcount).toBe(2000);
// =============================================================================

const fs = require('fs');
const path = require('path');
const { execFileSync } = require('child_process');
const { createHash } = require('node:crypto');
const { expect } = require('@playwright/test');
const zlib = require('zlib');
const { homeForPort, startBinary, waitForServer } = require('./spawn');

const SHELL = '.addon-app-shell';
// N4: the editor is a collaborative room (`collab`) whose images are addon
// files (`file.read`, `file.write`).
const NOTES_PERMISSIONS = ['ui', 'sql.read', 'sql.write', 'state.read', 'state.write', 'directory.read', 'user_info', 'collab', 'file.read', 'file.write', 'knowledge.read', 'knowledge.write'];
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
const EDITOR = `${SHELL} tf-rich-editor[data-testid="note-editor"]`;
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
    // Presence widgets include the peer's name inside the editable DOM.
    const content = (selector) => {
      const el = host.querySelector(selector);
      if (!el?.querySelector('.ProseMirror-yjs-cursor')) return el;
      const copy = el.cloneNode(true);
      for (const cursor of copy.querySelectorAll('.ProseMirror-yjs-cursor')) cursor.remove();
      return copy;
    };
    const title = content('.tf-rich-editor__title-content');
    const body = content('.tf-rich-editor__content');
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
  if (!proc || proc.exitCode != null || proc.signalCode != null) return;
  const exited = new Promise((resolve) => proc.once('exit', resolve));
  proc.kill('SIGTERM');
  await exited;
}

// The addon's own SQLite file (orgs/<org>/addons/<instance>/data.db under the
// node's home), found by the instance id so the org directory is not assumed.
function addonDb(port, addonId) {
  const home = homeForPort(port);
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

// A durable edit can precede its index entry. Never open a missing SQLite
// file here because the indexing worker owns its initialization.
async function waitKnowledgeMatches(port, addonId, coreDb, term, count) {
  const owner = createHash('sha256').update(userId(coreDb, 'admin')).digest('hex');
  const db = path.join(path.dirname(addonDb(port, addonId)), 'knowledge', 'notes', 'u', owner, 'knowledge.db');
  await expect.poll(() => fs.existsSync(db)
    && sqlite(db, ".timeout 5000\nSELECT count(*) FROM sqlite_master WHERE name='kn_text';").trim() === '1'
    && sqlite(db, `.timeout 5000\nSELECT count(*) FROM kn_text WHERE kn_text MATCH ${q(term)};`).trim(),
  { timeout: 45_000, message: 'the private knowledge index did not catch up' }).toBe(String(count));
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

// ----- a connection that can fail -----------------------------------------------

// Puts the page's WebSocket behind a route that forwards to the node. `cut()`
// closes it and refuses every reconnect until `restore()`. Before that a
// network can die without closing the socket: `stall('out')` loses what the
// page sends, `stall('in')` what the node answers; `cut()` ends the stall.
// Call before the page opens its connection.
async function cuttableLink(page) {
  const link = { down: false, stalled: null, live: [] };
  await page.routeWebSocket(/\/ws\/api/, (ws) => {
    if (link.down) {
      ws.close({ code: 1006, reason: 'network down' });
      return;
    }
    const server = ws.connectToServer();
    ws.onMessage((message) => { if (link.stalled !== 'out') server.send(message); });
    server.onMessage((message) => { if (link.stalled !== 'in') ws.send(message); });
    link.live.push(ws);
  });
  return {
    stall: (direction) => { link.stalled = direction; },
    cut: () => {
      link.down = true;
      link.stalled = null;
      for (const ws of link.live.splice(0)) ws.close({ code: 1006, reason: 'network down' });
    },
    restore: () => { link.down = false; },
  };
}

// ----- a node for one spec file ------------------------------------------------

async function createNotesUser(page, u) {
  const created = await page.evaluate(async (user) => {
    const { ApiBinary } = await import('/js/protocol/api-binary-shim.js');
    return ApiBinary.action('iamCreateUserRequest', {
      username: user.username, password: user.password, displayName: user.displayName, email: '', role: user.role ?? 'user', groupIds: [],
    });
  }, u);
  if (!created?.userId) throw new Error(`user ${u.username} not created: ${JSON.stringify(created)}`);
}

// A node with an empty storage root and database, the Notes addon installed
// with `permissions`. Additional users exercise the addon permission matrix.
// `seed(db, ids)` runs on the STOPPED node with the addon database path and
// the user ids by username (admin included), then the node starts again.
async function freshNotesNode(browser, { port, label, permissions = NOTES_PERMISSIONS, users = [], seed = null, rustLog = 'warn' }) {
  const { loginAsAdmin, resetFreshNodeLogins } = require('./auth');
  const { installAddonInstance } = require('./addon-setup');
  const db = `/tmp/e2e-${label}-${port}.db`;
  // Both starts must use the same test home, even when the worker inherits
  // the developer's TENTAFLOW_HOME.
  const home = homeForPort(port);
  fs.rmSync(home, { recursive: true, force: true });
  const start = (keepDb) => startBinary({ port, home, db, keepDb, rustLog, env: { TENTAFLOW_WWW_DIR: WWW_DIR } });
  resetFreshNodeLogins(port);
  let proc = start(false);
  try {
    await waitForServer(port, 90_000);
    const page = await browser.newPage({ ignoreHTTPSErrors: true });
    let addonId;
    try {
      await loginAsAdmin(page, { port });
      addonId = await installAddonInstance(page, { packageId: 'notes', displayName: `Notatki ${label}`, permissions });
      for (const u of users) await createNotesUser(page, u);
    } finally {
      await page.close();
    }
    if (seed) {
      await stopNode(proc);
      const ids = Object.fromEntries(['admin', ...users.map((u) => u.username)].map((name) => [name, userId(db, name)]));
      await seed(addonDb(port, addonId), ids);
      proc = start(true);
      await waitForServer(port, 90_000);
    }
    return { proc, port, addonId, db, restart: () => start(true) };
  } catch (error) {
    // The test receives no handle when setup fails, so its own teardown
    // cannot release the port or the storage lock for the next fixture.
    await stopNode(proc);
    throw error;
  }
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
    // Firefox gives a synthetic event its own transfer object.
    const paste = new ClipboardEvent('paste', { clipboardData: new DataTransfer(), bubbles: true, cancelable: true });
    paste.clipboardData.items.add(file);
    const target = document.querySelector(`${sel} .tf-rich-editor__content`);
    target.dispatchEvent(paste);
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

// Id of synthetic note `i` in the shape the addon mints (`note_` + 32 hex):
// the browser restores a tab only when its persisted id has that shape. The
// last five characters are the number of the note in decimal.
const syntheticNoteId = (prefix, i) => `note_${prefix.padEnd(27, '0')}${String(i).padStart(5, '0')}`;

// Deterministic notes of one owner: `prefix` (one hex letter) keeps ids of
// several owners apart. Note i carries TOKENS[i % 12] and two WORDS; every 50th is pinned.
function syntheticNotes({ owner, count, prefix, base = 1796000000, folders = [] }) {
  const out = [];
  for (let i = 0; i < count; i += 1) {
    const w1 = WORDS[i % WORDS.length];
    const w2 = WORDS[(i * 7 + 3) % WORDS.length];
    const token = TOKENS[i % TOKENS.length];
    out.push({
      id: syntheticNoteId(prefix, i),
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

// Measure inside the browser. Playwright actionability checks, polling,
// ZIP verification on the test host and the user's confirmation are outside
// these intervals. One sample is a trace, never a percentile.
async function noteTiming(page, label, { event = 'click', selector, contains, file } = {}) {
  const probe = await page.evaluateHandle(({ event, selector, contains, file }) => {
    const sample = { ms: null };
    const source = event === 'resize' ? visualViewport : window;
    source.addEventListener(event, () => {
      const start = performance.now();
      const finish = () => { sample.ms = performance.now() - start; };
      if (file) {
        const save = (e) => {
          if (e.target?.download !== file) return;
          window.removeEventListener('click', save, true);
          finish();
        };
        window.addEventListener('click', save, true);
        return;
      }
      if (event === 'resize') {
        const placed = () => {
          const box = document.querySelector(selector)?.getBoundingClientRect();
          if (box?.height && Math.abs(box.bottom - visualViewport.offsetTop - visualViewport.height) < 2) finish();
          else requestAnimationFrame(placed);
        };
        requestAnimationFrame(placed);
        return;
      }
      const observer = new MutationObserver(() => {
        const node = document.querySelector(selector);
        if (!node?.getClientRects().length || (contains && !node.textContent.includes(contains))) return;
        observer.disconnect();
        finish();
      });
      observer.observe(document.body, { childList: true, subtree: true, attributes: true, characterData: true });
    }, { capture: true, once: true });
    return sample;
  }, { event, selector, contains, file });
  return async () => {
    await expect.poll(() => probe.evaluate(sample => sample.ms)).not.toBeNull();
    const ms = await probe.evaluate(sample => sample.ms);
    await probe.dispose();
    console.log(`[notes-timing] ${label} ${ms.toFixed(1)} ms`);
  };
}

async function newNote(page, title) {
  await tid(page, 'ws-new-note').click();
  await expect(titleBox(page)).toBeVisible({ timeout: 20_000 });
  await titleBox(page).click();
  await page.keyboard.type(title);
  await page.keyboard.press('Enter');
  const id = (await tabsView(page)).active;
  expect(id).toMatch(/^note_/);
  return id;
}

// Tree row of the folder named `name`; its note count sits in its own cell.
const folderNode = (page, name) => tid(page, 'ws-folder-tree').locator('li[role="treeitem"]').filter({
  has: page.locator(':scope > .tf-tree__row > .tf-tree__label', { hasText: new RegExp(`^${name}$`) }),
});

// A new top-level folder comes from the section's "+" button.
async function newRootFolder(page) {
  await tid(page, 'ws-folder-new').click();
}

// Every other folder action is in the row's own menu.
async function folderMenu(page, name, item) {
  // The trigger shows only on a hovered or selected row.
  // A tree patch that lands while the menu is open (a count, a job's
  // progress) re-renders the row and closes it: open it again.
  const row = folderNode(page, name).locator(':scope > .tf-tree__row');
  const entry = tid(page, 'ws-folder-tree').locator(`tf-menu-item[action="${item}"]`);
  await expect(async () => {
    await row.hover();
    await row.locator('.tf-tree__more').click();
    await entry.click({ timeout: 2_000 });
  }).toPass({ timeout: 20_000 });
}

async function selectFolder(page, name) {
  const node = folderNode(page, name);
  await node.locator(':scope > .tf-tree__row').click();
  await expect(node).toHaveAttribute('aria-selected', 'true');
}

// A node gets aria-expanded only once the tree patch gave it children; wait
// for that before deciding, then end expanded.
async function expandFolder(page, name) {
  const node = folderNode(page, name);
  await expect(node).toHaveAttribute('aria-expanded', /^(true|false)$/);
  if ((await node.getAttribute('aria-expanded')) === 'false') {
    await node.locator(':scope > .tf-tree__row .tf-tree__caret').click();
  }
  await expect(node).toHaveAttribute('aria-expanded', 'true');
}

// Submits the dialog and waits until it closes (a refused name keeps it open
// with the error, which fails here with that error in view).
async function dialogText(page, value) {
  await expect(tid(page, 'ws-dialog-modal')).toHaveAttribute('open');
  await tid(page, 'ws-dlg-input').locator('input').fill(value);
  await tid(page, 'ws-dlg-submit').click();
  await expect(tid(page, 'ws-dialog-modal'), 'the dialog stayed open').not.toHaveAttribute('open');
}

// A recipient can occur both directly and through an ancestor. Only
// direct grants have a role control and can be changed by this dialog.
async function editRecipient(page, user, access) {
  const dialog = tid(page, 'share-modal');
  await expect(dialog).toHaveAttribute('open');
  const named = { has: page.getByText(user.displayName, { exact: true }) };
  const row = dialog.locator('.tf-share-row[data-subject="user"]:has(tf-select)').filter(named);
  if (access == null) {
    await row.locator('.tf-share-remove').click();
    await expect(row).toHaveCount(0);
  } else {
    if (!await row.count()) {
      await dialog.locator('tf-person-picker input').fill(user.displayName);
      await dialog.locator('tf-person-picker [role="option"][data-id^="user:"]').filter(named).click();
      await expect(row).toBeVisible();
    }
    await row.locator('tf-select select').selectOption({ value: access });
  }
}

async function setRecipient(page, user, access) {
  await editRecipient(page, user, access);
  await tid(page, 'share-save').click();
  await expect(tid(page, 'share-modal')).not.toHaveAttribute('open', { timeout: 15_000 });
}

async function chooseProject(page, button, name) {
  await tid(page, button).click();
  const dialog = tid(page, 'share-modal');
  await expect(dialog).toHaveAttribute('open');
  await dialog.locator('tf-person-picker input').fill(name);
  await dialog.locator('tf-person-picker [role="option"][data-id^="project:"]')
    .filter({ has: page.getByText(name, { exact: true }) }).click();
  await tid(page, 'share-save').click();
  await expect(dialog).not.toHaveAttribute('open', { timeout: 15_000 });
}

// Exercise the real history and preview endpoints independently of a model.
// Both answers used the same document, only the first one displayed a citation.
async function savedAnswers(page, node, projectId, docId, title, text) {
  const { api } = require('./code-studio');
  const { chat } = await api(page, 'projectStudioChatCreateRequest', { projectId, title: 'Private thread' });
  const home = homeForPort(node.port);
  const [session, org, user] = sqlite(path.join(home, 'data', 'projects.db'),
    `.timeout 5000\nSELECT c.session_id, p.org_id, c.user_id FROM project_chats c
     JOIN projects p ON p.project_id=c.project_id WHERE c.chat_id=${q(chat.chatId)};`).trim().split('|');
  expect(session && org && user).toBeTruthy();
  const owner = `${q(org)}, ${q(`user:${user}`)}`;
  const handle = `addon:${node.addonId}/notes`;
  const references = q(JSON.stringify([[handle, docId]]));
  const citations = q(JSON.stringify([{
    n: 1, handle, source_kind: 'addon', doc_id: docId, path: title, text,
  }]));
  sqlite(node.db, `.timeout 5000
    INSERT INTO conversation_messages(org_id, owner, session_id, seq, role, content, payload_kind, payload_ref, citations_json)
    VALUES (${owner}, ${q(session)}, 0, 'assistant', 'Cited answer', 'project_chat', ${references}, ${citations}),
           (${owner}, ${q(session)}, 1, 'assistant', 'Uncited answer', 'project_chat', ${references}, NULL);`);
  const history = async viewer => (await api(viewer, 'projectStudioChatHistoryRequest', {
    projectId, chatId: chat.chatId, limit: 10,
  })).messages.map(m => m.content);
  const preview = async () => (await api(page, 'projectStudioChatsListRequest', { projectId }))
    .chats.find(c => c.chatId === chat.chatId).lastMessagePreview;
  return { chatId: chat.chatId, history, preview };
}

async function projectTab(page, projectId, tab = 'notes') {
  await page.evaluate(async ({ projectId, tab }) => {
    const { Router } = await import('/js/router.js');
    await Router.navigate('projekty', { projectId, tab });
  }, { projectId, tab });
  await expect(page.locator('#ps-project-tabs')).toBeVisible({ timeout: 20_000 });
}

async function share(page, user, access) {
  await tid(page, 'btn-share-open').click();
  await setRecipient(page, user, access);
}

async function unshare(page, user) {
  await tid(page, 'btn-share-open').click();
  await setRecipient(page, user, null);
}

async function editorReady(page, id) {
  await page.waitForFunction(({ sel, id }) => {
    const el = document.querySelector(sel);
    return !!el?.entry && el.entry.docId === id && el.entry.ready === true && !!el.view;
  }, { sel: EDITOR, id }, { timeout: 30_000 });
}

// Opens note `id` from the list ("Udostępnione" for a recipient).
async function openShared(page, id) {
  const row = listRow(page, id);
  if (!(await row.isVisible().catch(() => false))) {
    await tid(page, 'ws-views-nav').locator('[data-item-id="shared"]').click().catch(() => {});
  }
  await expect(row).toBeVisible({ timeout: 20_000 });
  await row.click();
  await editorReady(page, id);
}

// Cursor names and resize badges are local editor UI, never document text.
const bodyText = (page) => page.evaluate((sel) => {
  const body = document.querySelector(`${sel} .tf-rich-editor__content`);
  if (!body) return null;
  const copy = body.cloneNode(true);
  for (const c of copy.querySelectorAll('.ProseMirror-yjs-cursor, .tf-rich-editor__image-badge')) c.remove();
  return copy.textContent;
}, EDITOR);
async function caretAtEnd(page) {
  await contentBox(page).click();
  await page.keyboard.press(DOC_END);
}

async function peerLatency(sender, receiver) {
  // Peer latency: A's keystroke (keydown at A) to the character shown at B.
  await caretAtEnd(sender);
  const peer = [];
  for (let k = 0; k < 20; k += 1) {
    const ch = String.fromCharCode(0x41 + (k % 26));
    const marker = `${ch}${k}`;
    await receiver.evaluate(({ sel, marker }) => {
      window.__seen = null;
      const body = document.querySelector(`${sel} .tf-rich-editor__content`);
      const count = (body.textContent.match(new RegExp(marker, 'g')) || []).length;
      const check = () => {
        if (window.__seen == null && (body.textContent.match(new RegExp(marker, 'g')) || []).length > count) {
          window.__seen = performance.timeOrigin + performance.now();
          obs.disconnect();
        }
      };
      const obs = new MutationObserver(check);
      obs.observe(body, { subtree: true, childList: true, characterData: true });
    }, { sel: EDITOR, marker });
    await sender.keyboard.type(marker.slice(0, -1));
    await sender.evaluate(() => {
      window.addEventListener('keydown', () => { window.__sent = performance.timeOrigin + performance.now(); }, { capture: true, once: true });
    });
    await sender.keyboard.type(marker.slice(-1));
    await receiver.waitForFunction(() => window.__seen != null, null, { timeout: 10_000 });
    const sent = await sender.evaluate(() => window.__sent);
    const seen = await receiver.evaluate(() => window.__seen);
    peer.push(seen - sent);
    await sender.waitForTimeout(150);
  }
  return peer;
}

const digest = (data) => createHash('sha256').update(data).digest('hex');

function zip(files) {
  const encoded = Object.entries(files).map(([name, value]) => [name, Buffer.from(value).toString('base64')]);
  return execFileSync('python3', ['-c', `
import base64, io, json, sys, zipfile
buf = io.BytesIO()
with zipfile.ZipFile(buf, "w") as archive:
    for name, value in json.load(sys.stdin):
        archive.writestr(name, base64.b64decode(value), compress_type=zipfile.ZIP_STORED if name.endswith(".bin") else zipfile.ZIP_DEFLATED)
sys.stdout.buffer.write(buf.getvalue())
`], { input: JSON.stringify(encoded), maxBuffer: 2 * 1024 * 1024 });
}

function unpack(input) {
  return JSON.parse(execFileSync('python3', ['-c', `
import hashlib, io, json, sys, zipfile
with zipfile.ZipFile(io.BytesIO(sys.stdin.buffer.read())) as archive:
    print(json.dumps({name: archive.read(name).decode() if name.endswith(".md") else hashlib.sha256(archive.read(name)).hexdigest() for name in archive.namelist()}))
`], { input, encoding: 'utf8' }));
}

async function noteTool(page, action) {
  const menu = tid(page, 'ws-note-tools');
  await menu.locator('tf-button').first().click();
  await menu.locator(`tf-menu-item[action="${action}"]`).click();
}

module.exports = {
  digest, zip, unpack, noteTool,
  noteTiming,
  folderNode, folderMenu, newRootFolder, selectFolder, expandFolder, dialogText, editRecipient, setRecipient,
  newNote, share, unshare, editorReady, openShared, bodyText, caretAtEnd, peerLatency,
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
  waitKnowledgeMatches,
  createNotesUser, freshNotesNode, chooseProject, projectTab, savedAnswers,
  pngBytes,
  pasteImage,
  watchForeignRequests,
  cuttableLink,
  syntheticNoteId,
  syntheticNotes,
  fold,
  stats,
  percentile,
  q,
};
