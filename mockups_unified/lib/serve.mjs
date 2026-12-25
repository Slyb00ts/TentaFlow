// =============================================================================
// File: mockups_unified/lib/serve.mjs
// Purpose: Serves the catalogue of controls and mockups made of them. The files
//          of mockups_unified come as they are; the fonts come from the program
//          (tentaflow-core/www).
//          With the address of a running TentaFlow everything else, its socket
//          included, comes from there. Then /mockups_unified/program.html is the
//          program in Rust, and / the one in JavaScript, both of one server and
//          with one session. With --www the files of the program in JavaScript
//          are those of tentaflow-core/www, not the ones the server has.
// Usage:   bash mockups_unified/lib/view.sh && node mockups_unified/lib/serve.mjs [port] [https://127.0.0.1:8080 [--www]]
// =============================================================================
import { createServer, request as plain } from 'node:http';
import { request as secure } from 'node:https';
import { existsSync } from 'node:fs';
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

/** Asks the running program what the page asked. */
function forward(behind, req) {
  const { protocol, hostname, port, origin } = new URL(behind);
  // A program somebody runs to try it signs its own certificate; it is trusted only on this computer.
  const own = ['127.0.0.1', 'localhost', '[::1]'].includes(hostname);
  const headers = { ...req.headers, host: new URL(behind).host, ...(req.headers.origin && { origin }) };
  return (protocol === 'https:' ? secure : plain)({ hostname, port, path: req.url, method: req.method, headers, rejectUnauthorized: !own });
}

const spoken = ({ statusCode, statusMessage, rawHeaders }) => {
  const lines = [`HTTP/1.1 ${statusCode} ${statusMessage}`];
  for (let at = 0; at < rawHeaders.length; at += 2) lines.push(`${rawHeaders[at]}: ${rawHeaders[at + 1]}`);
  return `${lines.join('\r\n')}\r\n\r\n`;
};

export function serve(port = 0, behind = '', www = false) {
  const server = createServer(async (req, res) => {
    const { pathname: asked } = new URL(req.url, 'http://127.0.0.1');
    const pathname = www && asked === '/' ? '/index.html' : asked;
    // What the build says about itself comes from the server, or the page would
    // take itself for an old one.
    const isFile = () => !pathname.startsWith('/js/generated/') && existsSync(inside(WWW, pathname)) && extname(pathname) !== '';
    if (behind && !pathname.startsWith('/mockups_unified/') && !(www && isFile())) {
      const asks = forward(behind, req);
      asks.on('response', (answer) => { res.writeHead(answer.statusCode, answer.headers); answer.pipe(res); });
      asks.on('error', () => { if (res.headersSent) res.destroy(); else res.writeHead(502).end('the program does not answer'); });
      req.pipe(asks);
      return;
    }
    if (pathname === '/') { res.writeHead(302, { location: '/mockups_unified/rust.html' }).end(); return; }
    try {
      const body = await readFile(inside(pathname.startsWith('/mockups_unified/') ? ROOT : WWW, pathname));
      res.writeHead(200, { 'content-type': TYPES[extname(pathname)] || 'application/octet-stream', 'cache-control': 'no-store' }).end(body);
    } catch { res.writeHead(404).end('not found'); }
  });
  server.on('upgrade', (req, socket, head) => {
    socket.on('error', () => socket.destroy());
    if (!behind) { socket.destroy(); return; }
    const asks = forward(behind, req);
    asks.on('upgrade', (answer, other, first) => {
      other.on('error', () => socket.destroy());
      other.on('close', () => socket.destroy());
      socket.on('close', () => other.destroy());
      socket.write(spoken(answer));
      if (first.length) socket.write(first);
      if (head.length) other.write(head);
      other.pipe(socket).pipe(other);
    });
    asks.on('response', (answer) => { socket.write(spoken(answer)); answer.pipe(socket); });
    asks.on('error', () => socket.destroy());
    asks.end();
  });
  return new Promise((done) => { server.listen(port, '127.0.0.1', () => done({ server, url: `http://127.0.0.1:${server.address().port}` })); });
}

if (process.argv[1] === fileURLToPath(import.meta.url)) {
  const { url } = await serve(Number(process.argv[2] || 4173), process.argv[3], process.argv[4] === '--www');
  console.log(`${url}/mockups_unified/rust.html`);
}
