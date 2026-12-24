// =============================================================================
// File: mockups_unified/lib/single.mjs
// Purpose: Packs rust.html with its fonts, script and wasm into one file that
//          opens from a disk, with no server.
// Usage:   bash mockups_unified/lib/view.sh && node mockups_unified/lib/single.mjs <out.html>
// =============================================================================
import { readFile, writeFile } from 'node:fs/promises';
import { join } from 'node:path';
import { ROOT } from './serve.mjs';

const out = process.argv[2];
if (!out) throw new Error('usage: node single.mjs <out.html>');
const read = (path, as) => readFile(join(ROOT, path), as);
const inline = async (text, pattern, make) => {
  const parts = await Promise.all([...text.matchAll(pattern)].map(async (m) => [m[0], await make(m)]));
  return parts.reduce((all, [was, now]) => all.replace(was, () => now), text);
};

// Only the scripts the example shows; the program itself serves all of them.
const faces = (await read('tentaflow-core/www/fonts/fonts.css', 'utf8')).match(/@font-face \{[^}]*\}/g).filter((face) => /-latin(-ext)?\.woff2/.test(face)).join('\n');
const fonts = await inline(faces, /url\('(\/fonts\/[^']+)'\)/g, async ([, path]) => `url(data:font/woff2;base64,${await read(`tentaflow-core/www${path}`, 'base64')})`);
const script = (await read('mockups_unified/view/view.js', 'utf8'))
  .replace("new URL('view_bg.wasm', import.meta.url)", 'undefined')
  .replace(/^export \{[^}]*\};?$/gm, '')
  .replace(/^export /gm, '')
  .replaceAll('</script', '<\\/script');
const wasm = await read('mockups_unified/view/view_bg.wasm', 'base64');

let page = await read('mockups_unified/rust.html', 'utf8');
const put = (was, now) => {
  if (!page.includes(was)) throw new Error(`rust.html has no: ${was}`);
  page = page.replace(was, () => now);
};
put('<link rel="stylesheet" href="/fonts/fonts.css">', `<style>${fonts}</style>`);
const [, names] = page.match(/import init, \{ ([\w, ]+) \} from '\.\/view\/view\.js';/);
put(`import init, { ${names} } from './view/view.js';`, `const { init, ${names} } = (() => {\n${script}\nreturn { init: __wbg_init, ${names} };\n})();`);
put('src="./logo.png"', `src="data:image/png;base64,${await read('mockups_unified/logo.png', 'base64')}"`);
put('await init();', `await init({ module_or_path: Uint8Array.from(atob(document.getElementById('wasm').textContent), (c) => c.charCodeAt(0)) });`);
put('<script type="module">', `<script type="text/plain" id="wasm">${wasm}</script>\n<script type="module">`);
await writeFile(out, page);
console.log(`${out}: ${Math.round(page.length / 1024)} kB`);
