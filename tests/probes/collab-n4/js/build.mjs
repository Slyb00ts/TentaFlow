// =============================================================================
// Plik: tests/probes/collab-n4/js/build.mjs
// Opis: Budowa paczki sondy esbuild-em (K11) + pomiar rozmiaru i liczby kopii yjs.
// =============================================================================
import { build } from 'esbuild';
import { gzipSync, brotliCompressSync } from 'node:zlib';
import { readFileSync, writeFileSync, copyFileSync } from 'node:fs';

const root = new URL('..', import.meta.url).pathname;
const r = await build({
  entryPoints: [root + 'js/vendor-entry.mjs'],
  bundle: true, format: 'esm', minify: true, target: 'es2020',
  outfile: root + 'web/editor-vendor.js', metafile: true, legalComments: 'none',
});
copyFileSync(root + 'js/schema.mjs', root + 'web/schema-src.mjs');
const out = readFileSync(root + 'web/editor-vendor.js');
const inputs = Object.keys(r.metafile.inputs);
const yjsCopies = inputs.filter((p) => /node_modules\/yjs\/.*yjs\.mjs$/.test(p));
const lib0Dirs = new Set(inputs.filter((p) => p.includes('node_modules/') && p.includes('/lib0/')).map((p) => p.split('/lib0/')[0]));
const byPkg = {};
for (const [p, v] of Object.entries(r.metafile.outputs[Object.keys(r.metafile.outputs)[0]].inputs)) {
  const m = p.match(/node_modules\/((?:@[^/]+\/)?[^/]+)/);
  const k = m ? m[1] : p;
  byPkg[k] = (byPkg[k] || 0) + v.bytesInOutput;
}
const report = {
  minified: out.length,
  gzip: gzipSync(out, { level: 9 }).length,
  brotli: brotliCompressSync(out).length,
  yjsCopies, lib0Copies: [...lib0Dirs],
  evalUsed: /\beval\(|new Function\(/.test(out.toString()),
  byPackage: Object.fromEntries(Object.entries(byPkg).sort((a, b) => b[1] - a[1])),
};
writeFileSync(root + 'out/k11.json', JSON.stringify(report, null, 1));
console.log(JSON.stringify(report, null, 1));
