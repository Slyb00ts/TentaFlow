// =============================================================================
// File: tentaflow-view/tools/face.mjs
// Purpose: Writes the two faces of the console as small files the Rust control
//          reads: the head that is always there, and the portrait that is fetched
//          when somebody chose it. Run it again when the meshes change:
//            cd tentaflow-core/www
//            node --import ./js/_test-register.js ../../tentaflow-view/tools/face.mjs
// =============================================================================

import { writeFileSync } from 'node:fs';

globalThis.HTMLElement ??= class {};
globalThis.customElements ??= { define() {}, get() {} };

const { NUM_VERTICES, BASE_POSITIONS, BLENDSHAPE_DELTAS, LEFT_MASK, RIGHT_MASK, BS_INDEX } = await import('/js/data/face-data.js');
const { FACEMESH_CONTOURS, FACEMESH_FILL } = await import('/js/data/face-edges.js');
const { removeRigidMotion } = await import('/js/components/tf-face.js');
const doris = await import('/js/data/doris.js');
const out = new URL('../data/', import.meta.url);

class Bytes {
  all = [];
  u8(own) { this.all.push(Math.max(0, Math.min(255, Math.round(own)))); }
  u16(own) { if (own < 0 || own > 65535) throw new Error(`does not fit: ${own}`); this.all.push(own & 255, own >> 8); }
  i16(own) { const v = Math.round(own); if (v < -32768 || v > 32767) throw new Error(`does not fit: ${own}`); this.u16(v & 0xffff); }
  f32(own) { this.all.push(...new Uint8Array(new Float32Array([own]).buffer)); }
  /** Numbers of one kind, and before them how much one step of them is. */
  many(own) {
    const most = own.reduce((a, b) => Math.max(a, Math.abs(b)), 1e-9);
    this.f32(most / 32767);
    for (const v of own) this.i16((v / most) * 32767);
  }
  pairs(own) { this.u16(own.length); for (const [a, b, contour] of own) { this.u16(a | (contour ? 0x8000 : 0)); this.u16(b); } }
  write(name) { writeFileSync(new URL(name, out), new Uint8Array(this.all)); console.log(name, this.all.length); }
}

// ---- the head ---------------------------------------------------------------------

// As the console draws it: the face a little narrower than it was scanned, the nose
// once more.
const WIDE = 0.849;
const NOSE = 0.88;
const NOSE_X = -0.055;
const smooth = (low, high, v) => { const t = Math.max(0, Math.min(1, (v - low) / (high - low))); return t * t * (3 - 2 * t); };
const nose = Array.from({ length: NUM_VERTICES }, (_, i) => {
  const [x, y, z] = [BASE_POSITIONS[i * 3] - NOSE_X, BASE_POSITIONS[i * 3 + 1], BASE_POSITIONS[i * 3 + 2]];
  return (1 - smooth(0.28, 0.48, Math.abs(x))) * smooth(-0.42, -0.18, y) * (1 - smooth(0.2, 0.34, y)) * smooth(0.42, 0.58, z);
});
const wide = (i) => (1 - (1 - NOSE) * nose[i]) * WIDE;
const NAMES = ['mouth_open', 'smile', 'frown', 'blink', 'brow_up', 'cheek_puff', 'angry', 'vis_aa', 'vis_oo', 'vis_ee', 'vis_mm', 'vis_ff', 'vis_ll', 'vis_ss', 'vis_ch'];

const head = new Bytes();
head.u16(NUM_VERTICES);
head.u16(NAMES.length);
head.many(Array.from(BASE_POSITIONS, (v, j) => (j % 3 === 0 ? NOSE_X * WIDE + (v - NOSE_X) * wide(j / 3) : v)));
for (const own of nose) head.u8(own * 255);
for (const own of LEFT_MASK) head.u8(own * 255);
for (const own of RIGHT_MASK) head.u8(own * 255);
for (const name of NAMES) {
  const raw = BLENDSHAPE_DELTAS[BS_INDEX[name]];
  const own = removeRigidMotion(BASE_POSITIONS, raw, NUM_VERTICES);
  if (!own) throw new Error(`the head moves in ${name}`);
  head.many(Array.from(own, (v, j) => (j % 3 === 0 ? v * wide(j / 3) : v)));
}
const known = ([a, b]) => a < NUM_VERTICES && b < NUM_VERTICES;
head.pairs([...FACEMESH_FILL.filter(known).map(([a, b]) => [a, b, 0]), ...FACEMESH_CONTOURS.filter(known).map(([a, b]) => [a, b, 1])]);
head.write('head.mesh');

// ---- the portrait -----------------------------------------------------------------

const portrait = new Bytes();
const { points, edges, regions, body } = doris;
portrait.u16(points.length);
for (const own of [regions.neck, regions.hair, regions.eyes]) own.forEach((at) => portrait.u16(at));
for (let column = 0; column < 12; column++) portrait.many(points.map((own) => own[column]));
portrait.pairs(edges);
portrait.u16(body.vertices.length);
for (const [x, y, z, sight, arm, nx = 0, ny = 0, nz = 0] of body.vertices) [x, y, z, sight, arm, nx, ny, nz].forEach((own) => portrait.i16(own));
portrait.pairs(body.edges);
portrait.u16(body.frontEdgeCount);
portrait.write('portrait.mesh');
