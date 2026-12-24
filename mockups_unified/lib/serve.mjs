// =============================================================================
// File: mockups_unified/lib/serve.mjs
// Purpose: Serves the new controls. `kit/` lies over the dashboard assets
//          (tentaflow-core/www): a file that is in `kit/` wins, every other one
//          comes from the program, and the texts of `kit/i18n` are added to its
//          own. The program itself keeps its present controls until a screen is
//          moved to the new ones.
// Usage:   node mockups_unified/lib/serve.mjs [port]
//          The generated files of www (js/generated, *_glue*) appear after the
//          first build of tentaflow-core.
// =============================================================================
import { createServer } from 'node:http';
import { readFile } from 'node:fs/promises';
import { extname, join, normalize, sep } from 'node:path';
import { fileURLToPath } from 'node:url';

export const ROOT = fileURLToPath(new URL('../..', import.meta.url));
const WWW = join(ROOT, 'tentaflow-core', 'www');
const KIT = join(ROOT, 'mockups_unified', 'kit');
const TYPES = {
  '.html': 'text/html; charset=utf-8', '.js': 'text/javascript; charset=utf-8', '.mjs': 'text/javascript; charset=utf-8',
  '.css': 'text/css; charset=utf-8', '.json': 'application/json', '.svg': 'image/svg+xml', '.png': 'image/png',
  '.woff2': 'font/woff2', '.wasm': 'application/wasm', '.webmanifest': 'application/manifest+json',
};

const inside = (base, pathname) => {
  const file = normalize(join(base, decodeURIComponent(pathname)));
  return file.startsWith(base.endsWith(sep) ? base : base + sep) ? file : null;
};

const merged = (base, extra) => {
  for (const [key, value] of Object.entries(extra)) base[key] = value && typeof value === 'object' && base[key] ? merged(base[key], value) : value;
  return base;
};

async function bodyOf(pathname) {
  if (pathname.startsWith('/mockups_unified/')) return readFile(inside(ROOT, pathname));
  const kit = await readFile(inside(KIT, pathname)).catch(() => null);
  if (kit && !pathname.startsWith('/i18n/')) return kit;
  const own = await readFile(inside(WWW, pathname));
  return kit ? JSON.stringify(merged(JSON.parse(own), JSON.parse(kit))) : own;
}

export function serve(port = 0) {
  const server = createServer(async (req, res) => {
    const { pathname } = new URL(req.url, 'http://127.0.0.1');
    if (pathname === '/') { res.writeHead(302, { location: '/mockups_unified/controls.html' }).end(); return; }
    const file = pathname.endsWith('/') ? `${pathname}index.html` : pathname;
    try {
      const body = await bodyOf(file);
      res.writeHead(200, { 'content-type': TYPES[extname(file)] || 'application/octet-stream', 'cache-control': 'no-store' }).end(body);
    } catch { res.writeHead(404).end('not found'); }
  });
  return new Promise((done) => { server.listen(port, '127.0.0.1', () => done({ server, url: `http://127.0.0.1:${server.address().port}` })); });
}

if (process.argv[1] === fileURLToPath(import.meta.url)) {
  const { url } = await serve(Number(process.argv[2] || 4173));
  console.log(`${url}/mockups_unified/controls.html`);
}
