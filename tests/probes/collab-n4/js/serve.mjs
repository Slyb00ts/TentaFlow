// Prosty serwer statyczny sondy (bez serwera TentaFlow).
import { createServer } from 'node:http';
import { readFile } from 'node:fs/promises';
import { extname, join, normalize } from 'node:path';
const root = new URL('../web/', import.meta.url).pathname;
const types = { '.html': 'text/html; charset=utf-8', '.js': 'text/javascript', '.mjs': 'text/javascript', '.bin': 'application/octet-stream' };
export function serve(port = 0) {
  return new Promise((res) => {
    const s = createServer(async (req, rsp) => {
      const p = normalize(decodeURIComponent(new URL(req.url, 'http://x').pathname)).replace(/^\/+/, '') || 'index.html';
      if (p.includes('..')) { rsp.writeHead(400).end(); return; }
      try {
        const body = await readFile(join(root, p));
        rsp.writeHead(200, { 'content-type': types[extname(p)] || 'application/octet-stream', 'cache-control': 'no-store' }).end(body);
      } catch { rsp.writeHead(404).end(); }
    });
    s.listen(port, '127.0.0.1', () => res(s));
  });
}
