// ===== File: b01-route.js - arrows and names on a diagram: right-angled ways around the steps, names that cover nothing (window.B1T) =====
// Used by the process editor and the flow editor. Everything is worked out in diagram units, before anything is drawn:
//   boxes  steps {id, x, y, w, h, host?}       host = the step this one sits on (an event on an edge)
//   edges  {id, from, to, a: [port], z: [port], label}   port = {x, y, d: 'r'|'l'|'t'|'b', c?: extra cost}
//   caps   names written beside small steps {id, w, h}    lines = positions of lane borders a name should not lie on
//   marks  fixed places an arrow keeps away from (the name of a loop)
// Returns {routes: {id: [[x, y]...]}, caps: {id: {x, y, w, h, al}}, labels: {id: {x, y, w, h}}}.
(function () {
  'use strict';
  const T = window.B1T = {}, DIR = { r: [1, 0], l: [-1, 0], t: [0, -1], b: [0, 1] }, STUB = 12, HEAD = 16, NEAR = 9, FAR = 1e5;
  const ctx = document.createElement('canvas').getContext('2d'), widths = {};
  T.width = (t, size) => { const k = (size || 11) + t; if (widths[k] === undefined || !T.ready) { ctx.font = `700 ${size || 11}px Manrope, sans-serif`; widths[k] = Math.ceil(ctx.measureText(t).width) + 1; } return widths[k]; };
  T.wrap = (t, max, size) => { const l = ['']; String(t || '').split(' ').forEach(w => { const s = (l[l.length - 1] + ' ' + w).trim(); if (l[l.length - 1] && T.width(s, size) > max) l.push(w); else l[l.length - 1] = s; }); return l.filter(Boolean); };
  const meets = (a, b, m) => a.x < b.x + b.w + m && a.x + a.w > b.x - m && a.y < b.y + b.h + m && a.y + a.h > b.y - m;
  // a piece of an arrow: h = lies flat, c = its fixed coordinate, a..b = from where to where
  const seg = (p, q) => p[1] === q[1] ? { h: true, c: p[1], a: Math.min(p[0], q[0]), b: Math.max(p[0], q[0]) } : { h: false, c: p[0], a: Math.min(p[1], q[1]), b: Math.max(p[1], q[1]) };
  const segs = (pts, id) => pts.slice(1).map((q, i) => Object.assign(seg(pts[i], q), { e: id }));
  const boxOf = s => s.h ? { x: s.a, y: s.c, w: s.b - s.a, h: 0 } : { x: s.c, y: s.a, w: 0, h: s.b - s.a };
  T.segs = segs; T.meets = meets; T.boxOf = boxOf;
  const clean = pts => { const o = []; pts.forEach(q => { const n = o.length; if (n && o[n - 1][0] === q[0] && o[n - 1][1] === q[1]) return; if (n > 1 && ((o[n - 1][0] === q[0] && o[n - 2][0] === q[0]) || (o[n - 1][1] === q[1] && o[n - 2][1] === q[1]))) o[n - 1] = q; else o.push(q); }); return o; };

  // what one straight piece costs: length, steps and names it would run over, arrows it would lie on or cross
  function cost(s, w, skip) {
    let k = s.b - s.a;
    for (const o of w.boxes) { if (skip && skip.some(q => o.id === q || o.id === w.host[q] || o.host === q)) continue; const m = o.host ? 3 : 8; if (s.h ? s.c > o.y - m && s.c < o.y + o.h + m && s.b > o.x - m && s.a < o.x + o.w + m : s.c > o.x - m && s.c < o.x + o.w + m && s.b > o.y - m && s.a < o.y + o.h + m) k += FAR; }
    for (const o of w.names) if (s.h ? s.c > o.y - 3 && s.c < o.y + o.h + 3 && s.b > o.x - 3 && s.a < o.x + o.w + 3 : s.c > o.x - 3 && s.c < o.x + o.w + 3 && s.b > o.y - 3 && s.a < o.y + o.h + 3) k += 700;
    for (const c of w.lines) if (s.h && Math.abs(s.c - c) < 6) k += 20 + (s.b - s.a);
    for (const q of w.segs) {
      if (q.h === s.h) { const d = Math.abs(q.c - s.c); if (d < NEAR) { const l = Math.min(s.b, q.b) - Math.max(s.a, q.a); if (l > 0) { const m = w.now && d < 1 && w.edge[q.e]; k += m && m.to === w.now.to ? 0 : m && m.from === w.now.from ? 50 + l * 3 : 60 + l * 7; } else if (l === 0 && d < 3) k += 60; } }
      else if (q.c > s.a && q.c <= s.b && s.c >= q.a && s.c <= q.b) k += w.now && w.edge[q.e] && w.edge[q.e].to === w.now.to ? 6 : s.c - q.a < 2 || q.b - s.c < 2 ? 160 : 44;
    }
    return k;
  }

  // a port where another arrow already runs the opposite way: one would lie on the other
  const taken = (p, into, w) => (w.ends || []).reduce((k, o) => k + (Math.abs(o.x - p.x) < 7 && Math.abs(o.y - p.y) < 7 ? o.into !== into ? 900 : into ? 10 : 90 : 0), 0);
  const total = (pts, e, w) => { const s = segs(pts, ''), n = s.length - 1; return s.reduce((k, q, i) => k + cost(q, w, [!i && e.from, i === n && e.to].filter(Boolean)), 0) + n * 28 + taken({ x: pts[0][0], y: pts[0][1] }, false, w) + taken({ x: pts[n + 1][0], y: pts[n + 1][1] }, true, w); };
  // two steps standing face to face are joined with a straight line, also when they are too close for a bend
  function straight(e, w) { let best = null; e.a.forEach(a => e.z.forEach(z => { const d = DIR[a.d], h = d[0] !== 0; if (DIR[z.d][0] !== -d[0] || DIR[z.d][1] !== -d[1] || (h ? a.y !== z.y : a.x !== z.x) || (h ? (z.x - a.x) * d[0] : (z.y - a.y) * d[1]) < 6) return; const pts = [[a.x, a.y], [z.x, z.y]], k = total(pts, e, w) + (a.c || 0) + (z.c || 0); if (k < FAR && (!best || k < best.k)) best = { k, pts }; })); return best; }
  // a small sidestep in a long line is taken out by moving one of its two halves, along the side of a step if it has to be
  function smooth(pts, e, w) {
    const room = (id, i, v) => { const o = w.at[id]; return o.slide && (i ? v >= o.y + 12 && v <= o.y + o.h - 12 : v >= o.x + 14 && v <= o.x + o.w - 14); };
    for (let again = 6; again; again--) { let done = true;
      for (let i = 1; i + 2 < pts.length; i++) { const a = pts[i], b = pts[i + 1], flat = a[1] === b[1], ax = flat ? 0 : 1; if (Math.abs(a[ax] - b[ax]) > 22) continue; const now = total(pts, e, w) + 8, mid = Math.round((a[ax] + b[ax]) / 2); let best = null;
        [[i - 1, i, b[ax]], [i + 1, i + 2, a[ax]]].forEach(([m, n, v]) => { if ((!m && !room(e.from, ax, v)) || (n === pts.length - 1 && !room(e.to, ax, v))) return; try1([[m, n, v]]); });
        if (i > 1 && i + 3 < pts.length) try1([[i - 1, i, mid], [i + 1, i + 2, mid]]);
        function try1(l) { const q = pts.map(t => t.slice()); l.forEach(([m, n, v]) => { q[m][ax] = v; q[n][ax] = v; }); const c = clean(q), k = total(c, e, w); if (k < now && (!best || k < best.k)) best = { k, c }; }
        if (best) { pts = best.c; done = false; break; } }
      if (done) break; }
    return pts;
  }

  // the cheapest way over a net of lines drawn around the steps (A*; a state = a crossing of the net and the direction of travel)
  const V = [[1, 0], [-1, 0], [0, 1], [0, -1]], dirOf = d => d === 'r' ? 0 : d === 'l' ? 1 : d === 'b' ? 2 : 3;
  function way(e, w) { w.now = e; const s = straight(e, w), n = smooth(net(e, w), e, w); return s && s.k <= total(n, e, w) + 40 ? s.pts : n; }
  function net(e, w) {
    const out = p => [p.x + DIR[p.d][0] * STUB, p.y + DIR[p.d][1] * STUB], inn = p => [p.x + DIR[p.d][0] * HEAD, p.y + DIR[p.d][1] * HEAD];
    const A = e.a.map(p => ({ p, q: out(p) })), Z = e.z.map(p => ({ p, q: inn(p) })), must = (l, i) => A.concat(Z).map(o => o.q[i]);
    const grid = (base, own, lo, hi) => { const l = base.filter(v => v >= lo && v <= hi && !own.some(o => Math.abs(o - v) < 3)).concat(own).sort((a, b) => a - b); return l.filter((v, i) => !i || v !== l[i - 1]); };
    const X = grid(w.X, must(0, 0), w.x0, w.x1), Y = grid(w.Y, must(0, 1), w.y0, w.y1), nx = X.length, ny = Y.length, ix = {}, iy = {}; X.forEach((v, i) => { ix[v] = i; }); Y.forEach((v, i) => { iy[v] = i; });
    const N = nx * ny, g = new Float64Array(N * 4).fill(Infinity), from = new Int32Array(N * 4).fill(-1), shut = new Uint8Array(N * 4), H = new Float32Array(N).fill(-1), W = new Float32Array(N).fill(-1);
    const step = (i, j, d) => { if (d < 2) { const a = d ? i - 1 : i, k = a * ny + j; if (H[k] < 0) H[k] = cost({ h: true, c: Y[j], a: X[a], b: X[a + 1] }, w); return H[k]; } const a = d === 3 ? j - 1 : j, k = i * ny + a; if (W[k] < 0) W[k] = cost({ h: false, c: X[i], a: Y[a], b: Y[a + 1] }, w); return W[k]; };
    const heap = [], up = (f, s) => { let i = heap.length; heap.push([f, s]); while (i) { const p = (i - 1) >> 1; if (heap[p][0] <= f) break; heap[i] = heap[p]; i = p; } heap[i] = [f, s]; };
    const pop = () => { const t = heap[0], l = heap.pop(); if (heap.length) { let i = 0; for (;;) { let c = 2 * i + 1; if (c >= heap.length) break; if (c + 1 < heap.length && heap[c + 1][0] < heap[c][0]) c++; if (heap[c][0] >= l[0]) break; heap[i] = heap[c]; i = c; } heap[i] = l; } return t; };
    const goal = {}; Z.forEach(o => { const k = ix[o.q[0]] * ny + iy[o.q[1]]; (goal[k] = goal[k] || []).push({ o, d: dirOf(o.p.d) ^ 1, c: (o.p.c || 0) + taken(o.p, true, w) + cost(seg(o.q, [o.p.x, o.p.y]), w, [e.to]) }); });
    const h = (i, j) => { let m = Infinity; for (const o of Z) { const d = Math.abs(X[i] - o.q[0]) + Math.abs(Y[j] - o.q[1]); if (d < m) m = d; } return m; };
    const src = {}; A.forEach(o => { const i = ix[o.q[0]], j = iy[o.q[1]], s = (i * ny + j) * 4 + dirOf(o.p.d), c = (o.p.c || 0) + taken(o.p, false, w) + cost(seg([o.p.x, o.p.y], o.q), w, [e.from]); if (c < g[s]) { g[s] = c; src[s] = o; up(c + h(i, j), s); } });
    let best = Infinity, end = null;
    while (heap.length) {
      const [f, s] = pop(); if (f >= best) break; if (shut[s]) continue; shut[s] = 1; const k = s >> 2, d = s & 3, i = (k / ny) | 0, j = k % ny;
      if (goal[k]) goal[k].forEach(t => { if ((t.d ^ 1) === d) return; const c = g[s] + t.c + (t.d === d ? 0 : 28); if (c < best) { best = c; end = { s, t: t.o }; } });
      for (let n = 0; n < 4; n++) { if ((n ^ 1) === d) continue; const a = i + V[n][0], b = j + V[n][1]; if (a < 0 || b < 0 || a >= nx || b >= ny) continue; const z = (a * ny + b) * 4 + n; if (shut[z]) continue; const c = g[s] + step(i, j, n) + (n === d ? 0 : 28); if (c < g[z]) { g[z] = c; from[z] = s; up(c + h(a, b), z); } }
    }
    if (!end) return [[A[0].p.x, A[0].p.y], [Z[0].p.x, Z[0].p.y]];
    const pts = [[end.t.p.x, end.t.p.y]]; let s = end.s, first = s; while (s >= 0) { const k = s >> 2; pts.push([X[(k / ny) | 0], Y[k % ny]]); first = s; s = from[s]; } pts.push([src[first].p.x, src[first].p.y]); return clean(pts.reverse());
  }

  // names of small steps: below, above, beside, in a corner - the first place that covers nothing
  const PLACES = (o, c) => { const mx = o.x + o.w / 2, my = o.y + o.h / 2, r = o.x + o.w, b = o.y + o.h; return [[mx - c.w / 2, b + 3, 'c', 0], [mx - c.w / 2, o.y - c.h - 3, 'c', 5], [r + 5, b - 6, 'l', 9], [o.x - c.w - 5, b - 6, 'r', 10], [r + 5, o.y - c.h + 6, 'l', 11], [o.x - c.w - 5, o.y - c.h + 6, 'r', 12], [r + 6, my - c.h / 2, 'l', 14], [o.x - c.w - 6, my - c.h / 2, 'r', 15], [mx + 5, b + 3, 'l', 16], [mx - c.w - 5, b + 3, 'r', 17], [mx + 5, o.y - c.h - 3, 'l', 18], [mx - c.w - 5, o.y - c.h - 3, 'r', 19]]; };
  const over = (q, w, own) => { let k = 0; w.boxes.forEach(o => { if (o.id !== own && meets(q, o, 2)) k += 1000; }); w.segs.forEach(s => { if (meets(q, boxOf(s), 1.5)) k += 500; }); if (q.x < w.x0 + 2 || q.y < 2 || q.y + q.h > w.y1 + 6) k += 900; w.lines.forEach(c => { if (q.y < c + 1 && q.y + q.h > c - 1) k += 40; }); return k; };
  function name(caps, w) { const out = {}, all = []; caps.forEach(c => { const o = w.at[c.id]; let best = null; PLACES(o, c).forEach(([x, y, al, k]) => { const q = { id: c.id, x: Math.round(x), y: Math.round(y), w: c.w, h: c.h, al }; q.k = k + over(q, w, c.id) + all.reduce((s, n) => s + (meets(q, n, 2) ? 1000 : 0), 0); if (!best || q.k < best.k) best = q; }); out[c.id] = best; all.push(best); }); return out; }
  // what is written on an arrow: as near its beginning as it can stand clear of everything
  function label(edges, routes, names, w) {
    const out = {}, all = names.slice(); edges.filter(e => e.label && routes[e.id]).forEach(e => {
      const W = T.width(e.label), H = 13; let best = null, gone = 0; const pts = routes[e.id];
      for (let i = 1; i < pts.length; i++) { const [x1, y1] = pts[i - 1], [x2, y2] = pts[i], len = Math.abs(x2 - x1) + Math.abs(y2 - y1), sx = Math.sign(x2 - x1), sy = Math.sign(y2 - y1);
        for (let t = 0; t <= len; t += 6) { const x = x1 + sx * t, y = y1 + sy * t, l = sx ? [[sx > 0 ? x + 4 : x - 4 - W, y - H - 3], [sx > 0 ? x + 4 : x - 4 - W, y + 4]] : [[x + 6, sy > 0 ? y + 3 : y - H - 3], [x - 6 - W, sy > 0 ? y + 3 : y - H - 3]];
          l.forEach((q, n) => { const b = { id: e.id, x: Math.round(q[0]), y: Math.round(q[1]), w: W, h: H }; b.k = (gone + t) * .3 + n * 4 + (w.segs.some(s => s.e !== e.id && s.h === !!sx && Math.abs(s.c - (sx ? y : x)) < 5 && s.a <= (sx ? Math.max(b.x, x1) : b.y + H) && s.b >= (sx ? b.x : b.y)) ? 80 : 0); if (best && b.k >= best.k) return; b.k += over(b, w) + all.reduce((s, o) => s + (meets(b, o, 2) ? 1000 : 0), 0); if (!best || b.k < best.k) best = b; }); }
        gone += len; }
      out[e.id] = best; all.push(best); }); return out;
  }

  T.layout = function (g) {
    const w = { boxes: g.boxes, names: g.marks || [], lines: g.lines || [], segs: [], at: {}, host: {}, edge: {}, x0: g.x0 || 4, y0: 5, x1: g.x1, y1: g.y1 }; g.boxes.forEach(b => { w.at[b.id] = b; if (b.host) w.host[b.id] = b.host; });
    const edges = g.edges.filter(e => w.at[e.from] && w.at[e.to]), uniq = l => { const o = []; l.sort((a, b) => a - b).forEach(v => { if (!o.length || v - o[o.length - 1] >= 4) o.push(v); }); return o; }, mids = l => { const o = []; l.sort((a, b) => a - b); for (let i = 1; i < l.length; i++) if (l[i] - l[i - 1] > 26) o.push(Math.round((l[i] + l[i - 1]) / 2)); return o; };
    w.X = uniq([].concat(...g.boxes.map(b => [b.x - 15, b.x + b.w + 15, b.x - 27, b.x + b.w + 27]), mids([].concat(...g.boxes.map(b => [b.x, b.x + b.w])))).map(Math.round)); w.Y = uniq([].concat(...g.boxes.map(b => [b.y - 15, b.y + b.h + 15, b.y - 27, b.y + b.h + 27, b.y - 39, b.y + b.h + 39]), mids([].concat(...g.boxes.map(b => [b.y, b.y + b.h])))).map(Math.round));
    edges.forEach(e => { w.edge[e.id] = e; }); const far = e => { const a = w.at[e.from], b = w.at[e.to]; return Math.abs(a.x - b.x) + Math.abs(a.y - b.y); }, order = edges.slice().sort((a, b) => far(a) - far(b)), routes = {}, keep = g.keep || {}, ends = no => [].concat(...Object.keys(routes).filter(id => id !== no).map(id => { const p = routes[id], z = p[p.length - 1]; return [{ x: p[0][0], y: p[0][1], into: false }, { x: z[0], y: z[1], into: true }]; })), all = no => [].concat(...Object.keys(routes).filter(id => id !== no).map(id => segs(routes[id], id)));
    order.forEach(e => { if (keep[e.id]) routes[e.id] = keep[e.id]; }); order.forEach(e => { if (keep[e.id]) return; w.segs = all(); w.ends = ends(); routes[e.id] = way(e, w); });
    let caps = {}; for (let i = 0; i < (g.quick ? 1 : 3); i++) { w.segs = all(); caps = name(g.caps, w); if (g.quick) break; w.names = (g.marks || []).concat(Object.keys(caps).map(k => caps[k])); order.forEach(e => { w.segs = all(e.id); w.ends = ends(e.id); routes[e.id] = way(e, w); }); }
    w.segs = all(); if (!g.quick) caps = name(g.caps, w); return { routes, caps, labels: label(edges, routes, Object.keys(caps).map(k => caps[k]), w) };
  };
  // the path as SVG, with rounded corners
  T.path = pts => pts.map((q, i) => { if (!i) return `M${q[0]} ${q[1]}`; if (i === pts.length - 1) return `L${q[0]} ${q[1]}`; const a = pts[i - 1], b = pts[i + 1], r = Math.min(7, Math.hypot(q[0] - a[0], q[1] - a[1]) / 2, Math.hypot(b[0] - q[0], b[1] - q[1]) / 2), d = (u, v) => [u[0] + Math.sign(v[0] - u[0]) * r, u[1] + Math.sign(v[1] - u[1]) * r], s = d(q, a), t = d(q, b); return `L${s[0]} ${s[1]}Q${q[0]} ${q[1]} ${t[0]} ${t[1]}`; }).join('');
})();
