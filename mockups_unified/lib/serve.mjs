// =============================================================================
// File: mockups_unified/lib/serve.mjs
// Purpose: Serves the catalogue of controls and mockups made of them. The files
//          of mockups_unified come as they are; the fonts come from the program
//          (tentaflow-core/www).
// Usage:   bash mockups_unified/lib/view.sh && node mockups_unified/lib/serve.mjs [port]
// =============================================================================
import { createServer } from 'node:http';
import { readFile } from 'node:fs/promises';
import { extname, join, normalize, sep } from 'node:path';
import { fileURLToPath } from 'node:url';

export const ROOT = fileURLToPath(new URL('../..', import.meta.url));
const WWW = join(ROOT, 'tentaflow-core', 'www');
const TYPES = {
  '.html': 'text/html; charset=utf-8', '.js': 'text/javascript; charset=utf-8', '.mjs': 'text/javascript; charset=utf-8',
  '.css': 'text/css; charset=utf-8', '.json': 'application/json', '.svg': 'image/svg+xml', '.png': 'image/png',
  '.woff2': 'font/woff2', '.wasm': 'application/wasm',
};

const inside = (base, pathname) => {
  const file = normalize(join(base, decodeURIComponent(pathname)));
  if (!file.startsWith(base.endsWith(sep) ? base : base + sep)) throw new Error('outside');
  return file;
};

export function serve(port = 0) {
  const server = createServer(async (req, res) => {
    const { pathname } = new URL(req.url, 'http://127.0.0.1');
    if (pathname === '/') { res.writeHead(302, { location: '/mockups_unified/rust.html' }).end(); return; }
    try {
      const body = await readFile(inside(pathname.startsWith('/mockups_unified/') ? ROOT : WWW, pathname));
      res.writeHead(200, { 'content-type': TYPES[extname(pathname)] || 'application/octet-stream', 'cache-control': 'no-store' }).end(body);
    } catch { res.writeHead(404).end('not found'); }
  });
  return new Promise((done) => { server.listen(port, '127.0.0.1', () => done({ server, url: `http://127.0.0.1:${server.address().port}` })); });
}

if (process.argv[1] === fileURLToPath(import.meta.url)) {
  const { url } = await serve(Number(process.argv[2] || 4173));
  console.log(`${url}/mockups_unified/rust.html`);
}
