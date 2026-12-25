// ===== File: flows-builder/route.js - where the arrows and captions of a diagram go =====
//
// Pure geometry in drawing units, worked out before anything is drawn:
//   boxes  steps {id, x, y, w, h, host?, slide?}; host = the step an event sits on,
//          slide = an arrow may move along the side of this step
//   edges  {id, from, to, a: [port], z: [port], label}; port = {x, y, d: 'r'|'l'|'t'|'b', c?: extra cost}
//   caps   captions written beside small steps {id, w, h}
//   lines  heights of lane borders a caption should not lie on
//   marks  fixed boxes an arrow keeps away from (the name of a loop)
//   keep   routes that stay as they are; quick = one pass, for a drag
// Result: { routes: {id: [[x, y]...]}, caps: {id: {x, y, w, h, al}}, labels: {id: {x, y, w, h}} }.

const DIRECTION = { r: [1, 0], l: [-1, 0], t: [0, -1], b: [0, 1] };
// How far an arrow leaves a step before it may turn, and the longer run the
// arrowhead needs on the other end.
const STUB = 12;
const HEAD = 16;
const NEAR = 9;
const FORBIDDEN = 1e5;
const TURN = 28;
const CORNER = 7;
export const LABEL_HEIGHT = 13;

let measure = null;
const widths = new Map();

/** Width of a caption in the diagram's label font; an estimate in a document without a canvas. */
export function textWidth(text, size = 11) {
  const key = `${size} ${text}`;
  const known = widths.get(key);
  if (known !== undefined) return known;
  measure ??= document.createElement('canvas').getContext?.('2d') ?? false;
  let width = Math.ceil(text.length * size * 0.58);
  if (measure) {
    measure.font = `700 ${size}px Manrope, sans-serif`;
    width = Math.ceil(measure.measureText(text).width) + 1;
  }
  widths.set(key, width);
  return width;
}

/** Forgets measured widths: a web font that arrives late changes them. */
export function resetTextWidths() { widths.clear(); }

/** Breaks a caption into lines no wider than `max`; a single longer word is cut into pieces. */
export function wrapText(text, max, size = 11) {
  const lines = [''];
  for (let word of String(text ?? '').split(/\s+/).filter(Boolean)) {
    const joined = `${lines.at(-1)} ${word}`.trim();
    if (lines.at(-1) === '' || textWidth(joined, size) <= max) lines[lines.length - 1] = joined;
    else lines.push(word);
    while (textWidth(lines.at(-1), size) > max && [...lines.at(-1)].length > 1) {
      word = [...lines.at(-1)];
      let count = word.length - 1;
      while (count > 1 && textWidth(word.slice(0, count).join(''), size) > max) count -= 1;
      lines[lines.length - 1] = word.slice(0, count).join('');
      lines.push(word.slice(count).join(''));
    }
  }
  return lines.filter(Boolean);
}

export const boxesMeet = (a, b, margin) => a.x < b.x + b.w + margin && a.x + a.w > b.x - margin
  && a.y < b.y + b.h + margin && a.y + a.h > b.y - margin;

// A straight piece of an arrow: h = it lies flat, c = its fixed coordinate, a..b = its extent.
const piece = (p, q) => (p[1] === q[1]
  ? { h: true, c: p[1], a: Math.min(p[0], q[0]), b: Math.max(p[0], q[0]) }
  : { h: false, c: p[0], a: Math.min(p[1], q[1]), b: Math.max(p[1], q[1]) });
export const routePieces = (points, edgeId) => points.slice(1).map((q, index) => ({ ...piece(points[index], q), e: edgeId }));
export const pieceBox = (s) => (s.h ? { x: s.a, y: s.c, w: s.b - s.a, h: 0 } : { x: s.c, y: s.a, w: 0, h: s.b - s.a });

const runsThrough = (s, box, margin) => (s.h
  ? s.c > box.y - margin && s.c < box.y + box.h + margin && s.b > box.x - margin && s.a < box.x + box.w + margin
  : s.c > box.x - margin && s.c < box.x + box.w + margin && s.b > box.y - margin && s.a < box.y + box.h + margin);

/** Whether a stored route can stay: right-angled, and clear of every step it does not belong to. */
export function routeIsClean(points, boxes, from, to) {
  if (points.length < 2) return false;
  for (let index = 1; index < points.length; index += 1) {
    if (points[index - 1][0] !== points[index][0] && points[index - 1][1] !== points[index][1]) return false;
  }
  const host = new Map(boxes.map((box) => [box.id, box.host]));
  const pieces = routePieces(points, '');
  return boxes.every((box) => {
    const own = [from, to].some((id) => box.id === id || box.id === host.get(id) || box.host === id);
    return pieces.every((s) => !runsThrough(s, box, own ? -3 : 1));
  });
}

function withoutRepeats(points) {
  const out = [];
  for (const point of points) {
    const last = out.at(-1);
    const before = out.at(-2);
    if (last && last[0] === point[0] && last[1] === point[1]) continue;
    if (before && ((last[0] === point[0] && before[0] === point[0]) || (last[1] === point[1] && before[1] === point[1]))) {
      out[out.length - 1] = point;
    } else {
      out.push(point);
    }
  }
  return out;
}

// What one straight piece costs: its length, the steps and names it would run
// over, the arrows it would lie on or cross.
function pieceCost(s, world, skip = []) {
  let cost = s.b - s.a;
  for (const box of world.boxes) {
    if (skip.some((id) => box.id === id || box.id === world.host.get(id) || box.host === id)) continue;
    if (runsThrough(s, box, box.host ? 3 : 8)) cost += FORBIDDEN;
  }
  for (const name of world.names) if (runsThrough(s, name, 3)) cost += 700;
  for (const line of world.lines) if (s.h && Math.abs(s.c - line) < 6) cost += 20 + (s.b - s.a);
  for (const other of world.pieces) {
    const edge = world.edges.get(other.e);
    if (other.h === s.h) {
      const distance = Math.abs(other.c - s.c);
      if (distance >= NEAR) continue;
      const shared = Math.min(s.b, other.b) - Math.max(s.a, other.a);
      if (shared > 0) {
        const joined = world.now && distance < 1 ? edge : null;
        if (joined && joined.to === world.now.to) continue;
        cost += joined && joined.from === world.now.from ? 50 + shared * 3 : 60 + shared * 7;
      } else if (shared === 0 && distance < 3) {
        cost += 60;
      }
    } else if (other.c > s.a && other.c <= s.b && s.c >= other.a && s.c <= other.b) {
      if (world.now && edge?.to === world.now.to) cost += 6;
      else cost += s.c - other.a < 2 || other.b - s.c < 2 ? 160 : 44;
    }
  }
  return cost;
}

// A port where another arrow already runs the opposite way would put one arrow on the other.
const portCost = (port, into, world) => world.ends.reduce((cost, end) => {
  if (Math.abs(end.x - port.x) >= 7 || Math.abs(end.y - port.y) >= 7) return cost;
  if (end.into !== into) return cost + 900;
  return cost + (into ? 10 : 90);
}, 0);

function routeCost(points, edge, world) {
  const pieces = routePieces(points, '');
  const last = pieces.length - 1;
  const bends = last * TURN;
  return pieces.reduce((cost, s, index) => cost
    + pieceCost(s, world, [index === 0 && edge.from, index === last && edge.to].filter(Boolean)), bends)
    + portCost({ x: points[0][0], y: points[0][1] }, false, world)
    + portCost({ x: points[last + 1][0], y: points[last + 1][1] }, true, world);
}

// Two steps standing face to face are joined with a straight line, also when
// they are too close for a bend.
function straightRoute(edge, world) {
  let best = null;
  for (const a of edge.a) for (const z of edge.z) {
    const [dx, dy] = DIRECTION[a.d];
    const flat = dx !== 0;
    if (DIRECTION[z.d][0] !== -dx || DIRECTION[z.d][1] !== -dy) continue;
    if (flat ? a.y !== z.y : a.x !== z.x) continue;
    if ((flat ? (z.x - a.x) * dx : (z.y - a.y) * dy) < 6) continue;
    const points = [[a.x, a.y], [z.x, z.y]];
    const cost = routeCost(points, edge, world) + (a.c || 0) + (z.c || 0);
    if (cost < FORBIDDEN && (!best || cost < best.cost)) best = { cost, points };
  }
  return best;
}

// Two steps side by side with less room between them than an arrow needs to leave one and
// point at the other: one bend halfway, not a way around both. The same for two that touch.
function narrowRoute(edge, world) {
  let best = null;
  for (const a of edge.a) for (const z of edge.z) {
    const [dx, dy] = DIRECTION[a.d];
    if (DIRECTION[z.d][0] !== -dx || DIRECTION[z.d][1] !== -dy) continue;
    const room = dx ? (z.x - a.x) * dx : (z.y - a.y) * dy;
    if (room >= STUB + HEAD || room < -HEAD) continue;
    const middle = dx ? Math.round((a.x + z.x) / 2) : Math.round((a.y + z.y) / 2);
    const points = withoutRepeats(dx
      ? [[a.x, a.y], [middle, a.y], [middle, z.y], [z.x, z.y]]
      : [[a.x, a.y], [a.x, middle], [z.x, middle], [z.x, z.y]]);
    // A port exactly on the other leaves nothing to draw between them.
    if (points.length < 2) continue;
    const cost = routePieces(points, '').reduce((sum, s) => sum + pieceCost(s, world, [edge.from, edge.to]), (points.length - 2) * TURN)
      + portCost(a, false, world) + portCost(z, true, world) + (a.c || 0) + (z.c || 0);
    if (cost < FORBIDDEN && (!best || cost < best.cost)) best = { cost, points };
  }
  return best;
}

// A small sidestep in a long line is taken out by moving one of its two halves,
// along the side of a step when it has to be.
function withoutSidesteps(points, edge, world) {
  const room = (id, axis, value) => {
    const box = world.at.get(id);
    return box.slide && (axis ? value >= box.y + 12 && value <= box.y + box.h - 12 : value >= box.x + 14 && value <= box.x + box.w - 14);
  };
  for (let round = 0; round < 6; round += 1) {
    let improved = null;
    for (let i = 1; i + 2 < points.length && !improved; i += 1) {
      const a = points[i];
      const b = points[i + 1];
      const axis = a[1] === b[1] ? 0 : 1;
      if (Math.abs(a[axis] - b[axis]) > 22) continue;
      const now = routeCost(points, edge, world) + 8;
      const middle = Math.round((a[axis] + b[axis]) / 2);
      let best = null;
      const attempt = (moves) => {
        const moved = points.map((point) => point.slice());
        for (const [m, n, value] of moves) { moved[m][axis] = value; moved[n][axis] = value; }
        const clean = withoutRepeats(moved);
        const cost = routeCost(clean, edge, world);
        if (cost < now && (!best || cost < best.cost)) best = { cost, points: clean };
      };
      for (const [m, n, value] of [[i - 1, i, b[axis]], [i + 1, i + 2, a[axis]]]) {
        if (m === 0 && !room(edge.from, axis, value)) continue;
        if (n === points.length - 1 && !room(edge.to, axis, value)) continue;
        attempt([[m, n, value]]);
      }
      if (i > 1 && i + 3 < points.length) attempt([[i - 1, i, middle], [i + 1, i + 2, middle]]);
      improved = best;
    }
    if (!improved) return points;
    points = improved.points;
  }
  return points;
}

class Heap {
  constructor() { this.items = []; }
  get size() { return this.items.length; }
  push(priority, value) {
    const { items } = this;
    let index = items.length;
    items.push(null);
    while (index > 0) {
      const parent = (index - 1) >> 1;
      if (items[parent][0] <= priority) break;
      items[index] = items[parent];
      index = parent;
    }
    items[index] = [priority, value];
  }
  pop() {
    const { items } = this;
    const top = items[0];
    const last = items.pop();
    if (items.length) {
      let index = 0;
      for (;;) {
        let child = 2 * index + 1;
        if (child >= items.length) break;
        if (child + 1 < items.length && items[child + 1][0] < items[child][0]) child += 1;
        if (items[child][0] >= last[0]) break;
        items[index] = items[child];
        index = child;
      }
      items[index] = last;
    }
    return top;
  }
}

const STEPS = [[1, 0], [-1, 0], [0, 1], [0, -1]];
const STEP_OF = { r: 0, l: 1, b: 2, t: 3 };
const stubbed = (port, length) => [port.x + DIRECTION[port.d][0] * length, port.y + DIRECTION[port.d][1] * length];

// The cheapest way over a net of lines drawn around the steps: A* where a state
// is a crossing of the net together with the direction of travel.
function netRoute(edge, world) {
  const starts = edge.a.map((port) => ({ port, at: stubbed(port, STUB) }));
  const goals = edge.z.map((port) => ({ port, at: stubbed(port, HEAD) }));
  const axisLines = (base, axis, low, high) => {
    const own = [...starts, ...goals].map((entry) => entry.at[axis]);
    const lines = base.filter((value) => value >= low && value <= high && !own.some((o) => Math.abs(o - value) < 3));
    return [...new Set([...lines, ...own])].sort((a, b) => a - b);
  };
  const xs = axisLines(world.xs, 0, world.x0, world.x1);
  const ys = axisLines(world.ys, 1, world.y0, world.y1);
  const rows = ys.length;
  const xIndex = new Map(xs.map((value, index) => [value, index]));
  const yIndex = new Map(ys.map((value, index) => [value, index]));
  const crossings = xs.length * rows;
  const distance = new Float64Array(crossings * 4).fill(Infinity);
  const previous = new Int32Array(crossings * 4).fill(-1);
  const settled = new Uint8Array(crossings * 4);
  const flatCost = new Float32Array(crossings).fill(-1);
  const steepCost = new Float32Array(crossings).fill(-1);
  const stepCost = (i, j, d) => {
    if (d < 2) {
      const a = d ? i - 1 : i;
      const key = a * rows + j;
      if (flatCost[key] < 0) flatCost[key] = pieceCost({ h: true, c: ys[j], a: xs[a], b: xs[a + 1] }, world);
      return flatCost[key];
    }
    const a = d === 3 ? j - 1 : j;
    const key = i * rows + a;
    if (steepCost[key] < 0) steepCost[key] = pieceCost({ h: false, c: xs[i], a: ys[a], b: ys[a + 1] }, world);
    return steepCost[key];
  };
  const finish = new Map();
  for (const entry of goals) {
    const key = xIndex.get(entry.at[0]) * rows + yIndex.get(entry.at[1]);
    if (!finish.has(key)) finish.set(key, []);
    finish.get(key).push({ entry, d: STEP_OF[entry.port.d] ^ 1,
      cost: (entry.port.c || 0) + portCost(entry.port, true, world)
        + pieceCost(piece(entry.at, [entry.port.x, entry.port.y]), world, [edge.to]) });
  }
  const estimate = (i, j) => goals.reduce((least, { at }) =>
    Math.min(least, Math.abs(xs[i] - at[0]) + Math.abs(ys[j] - at[1])), Infinity);
  const heap = new Heap();
  const origin = new Map();
  for (const entry of starts) {
    const i = xIndex.get(entry.at[0]);
    const j = yIndex.get(entry.at[1]);
    const state = (i * rows + j) * 4 + STEP_OF[entry.port.d];
    const cost = (entry.port.c || 0) + portCost(entry.port, false, world)
      + pieceCost(piece([entry.port.x, entry.port.y], entry.at), world, [edge.from]);
    if (cost >= distance[state]) continue;
    distance[state] = cost;
    origin.set(state, entry);
    heap.push(cost + estimate(i, j), state);
  }
  let best = Infinity;
  let end = null;
  while (heap.size) {
    const [priority, state] = heap.pop();
    if (priority >= best) break;
    if (settled[state]) continue;
    settled[state] = 1;
    const key = state >> 2;
    const d = state & 3;
    const i = Math.floor(key / rows);
    const j = key % rows;
    for (const target of finish.get(key) ?? []) {
      if ((target.d ^ 1) === d) continue;
      const cost = distance[state] + target.cost + (target.d === d ? 0 : TURN);
      if (cost < best) { best = cost; end = { state, port: target.entry.port }; }
    }
    for (let n = 0; n < 4; n += 1) {
      if ((n ^ 1) === d) continue;
      const a = i + STEPS[n][0];
      const b = j + STEPS[n][1];
      if (a < 0 || b < 0 || a >= xs.length || b >= rows) continue;
      const next = (a * rows + b) * 4 + n;
      if (settled[next]) continue;
      const cost = distance[state] + stepCost(i, j, n) + (n === d ? 0 : TURN);
      if (cost >= distance[next]) continue;
      distance[next] = cost;
      previous[next] = state;
      heap.push(cost + estimate(a, b), next);
    }
  }
  if (!end) {
    const a = edge.a[0];
    const z = edge.z[0];
    return withoutRepeats([[a.x, a.y], [z.x, a.y], [z.x, z.y]]);
  }
  const points = [[end.port.x, end.port.y]];
  let first = end.state;
  for (let state = end.state; state >= 0; state = previous[state]) {
    const key = state >> 2;
    points.push([xs[Math.floor(key / rows)], ys[key % rows]]);
    first = state;
  }
  const { port } = origin.get(first);
  points.push([port.x, port.y]);
  return withoutRepeats(points.reverse());
}

function findRoute(edge, world) {
  world.now = edge;
  const straight = straightRoute(edge, world);
  const net = withoutSidesteps(netRoute(edge, world), edge, world);
  const around = routeCost(net, edge, world);
  const narrow = narrowRoute(edge, world);
  const chosen = straight && straight.cost <= around + 40 ? straight.points
    : narrow && narrow.cost <= around ? narrow.points : net;
  world.now = null;
  return chosen;
}

// Places for the name of a small step, best first: below, above, beside, in a corner.
function captionPlaces(box, cap) {
  const mx = box.x + box.w / 2;
  const my = box.y + box.h / 2;
  const right = box.x + box.w;
  const bottom = box.y + box.h;
  return [
    [mx - cap.w / 2, bottom + 3, 'c', 0], [mx - cap.w / 2, box.y - cap.h - 3, 'c', 5],
    [right + 5, bottom - 6, 'l', 9], [box.x - cap.w - 5, bottom - 6, 'r', 10],
    [right + 5, box.y - cap.h + 6, 'l', 11], [box.x - cap.w - 5, box.y - cap.h + 6, 'r', 12],
    [right + 6, my - cap.h / 2, 'l', 14], [box.x - cap.w - 6, my - cap.h / 2, 'r', 15],
    [mx + 5, bottom + 3, 'l', 16], [mx - cap.w - 5, bottom + 3, 'r', 17],
    [mx + 5, box.y - cap.h - 3, 'l', 18], [mx - cap.w - 5, box.y - cap.h - 3, 'r', 19],
    // further along the arrow, where a neighbour's name has taken the places beside the step
    ...[14, 28].flatMap((far) => [
      [mx + 6, bottom + 3 + far, 'l', 20 + far], [mx - cap.w - 6, bottom + 3 + far, 'r', 21 + far],
      [mx + 6, box.y - cap.h - 3 - far, 'l', 22 + far], [mx - cap.w - 6, box.y - cap.h - 3 - far, 'r', 23 + far]]),
  ];
}

function coverCost(place, world, own) {
  let cost = 0;
  for (const box of world.boxes) if (box.id !== own && boxesMeet(place, box, 2)) cost += 1000;
  for (const s of world.pieces) if (boxesMeet(place, pieceBox(s), 1.5)) cost += 500;
  if (place.x < world.x0 + 2 || place.y < world.y0 - 3 || place.y + place.h > world.y1 + 6) cost += 900;
  for (const line of world.lines) if (place.y < line + 1 && place.y + place.h > line - 1) cost += 40;
  return cost;
}

const namesCost = (place, placed) => placed.reduce((cost, other) => cost + (boxesMeet(place, other, 2) ? 1000 : 0), 0);

function placeCaptions(caps, world) {
  const placed = new Map();
  // The first names take the best places; looked at again, they make room for the later ones.
  for (let round = 0; round < 3; round += 1) {
    let moved = false;
    for (const cap of caps) {
      const others = [...placed.values()].filter((place) => place.id !== cap.id);
      let best = null;
      for (const [x, y, al, preference] of captionPlaces(world.at.get(cap.id), cap)) {
        const place = { id: cap.id, x: Math.round(x), y: Math.round(y), w: cap.w, h: cap.h, al };
        const cost = preference + coverCost(place, world, cap.id) + namesCost(place, others);
        if (!best || cost < best.cost) best = { cost, place };
      }
      const now = placed.get(cap.id);
      moved ||= !now || now.x !== best.place.x || now.y !== best.place.y;
      placed.set(cap.id, best.place);
    }
    if (!moved) break;
  }
  return Object.fromEntries(placed);
}

// The text of an arrow stands as near its beginning as it can stand clear of everything.
function placeLabels(edges, routes, captions, world) {
  const out = {};
  const placed = [...captions, ...world.marks];
  for (const edge of edges) {
    if (!edge.label || !routes[edge.id]) continue;
    const w = textWidth(edge.label);
    const h = LABEL_HEIGHT;
    const points = routes[edge.id];
    let best = null;
    let gone = 0;
    for (let i = 1; i < points.length; i += 1) {
      const [x1, y1] = points[i - 1];
      const [x2, y2] = points[i];
      const length = Math.abs(x2 - x1) + Math.abs(y2 - y1);
      const sx = Math.sign(x2 - x1);
      const sy = Math.sign(y2 - y1);
      for (let t = 0; t <= length; t += 6) {
        const x = x1 + sx * t;
        const y = y1 + sy * t;
        const left = sx > 0 ? x + 4 : x - 4 - w;
        const top = sy > 0 ? y + 3 : y - h - 3;
        const spots = sx ? [[left, y - h - 3], [left, y + 4]] : [[x + 6, top], [x - 6 - w, top]];
        // Between two steps closer than the text is long it stands over or under both, in the middle of the arrow.
        if (sx && !t && length < w + 8) for (const off of [20, 34]) spots.push([(x1 + x2 - w) / 2, y - h - 3 - off], [(x1 + x2 - w) / 2, y + 4 + off]);
        for (const [n, [px, py]] of spots.entries()) {
          const place = { id: edge.id, x: Math.round(px), y: Math.round(py), w, h };
          const shared = world.pieces.some((s) => s.e !== edge.id && s.h === !!sx && Math.abs(s.c - (sx ? y : x)) < 5
            && s.a <= (sx ? Math.max(place.x, x1) : place.y + h) && s.b >= (sx ? place.x : place.y));
          let cost = (gone + t) * 0.3 + n * 4 + (shared ? 80 : 0);
          if (best && cost >= best.cost) continue;
          cost += coverCost(place, world) + namesCost(place, placed);
          if (!best || cost < best.cost) best = { cost, place };
        }
      }
      gone += length;
    }
    if (!best) continue;
    out[edge.id] = best.place;
    placed.push(best.place);
  }
  return out;
}

const spaced = (values) => {
  const out = [];
  for (const value of values.sort((a, b) => a - b)) if (!out.length || value - out.at(-1) >= 4) out.push(value);
  return out;
};
// A line of the net halfway through every gap wide enough to run in.
const between = (values) => {
  const sorted = values.sort((a, b) => a - b);
  const out = [];
  for (let i = 1; i < sorted.length; i += 1) {
    if (sorted[i] - sorted[i - 1] > 26) out.push((sorted[i] + sorted[i - 1]) / 2);
  }
  return out;
};

export function layoutDiagram({ boxes, edges, caps = [], lines = [], marks = [], keep = {}, quick = false, x0, y0, x1, y1 }) {
  const world = { boxes, marks, names: marks, lines, pieces: [], ends: [], x0, y0, x1, y1, now: null,
    at: new Map(boxes.map((box) => [box.id, box])),
    host: new Map(boxes.filter((box) => box.host).map((box) => [box.id, box.host])),
    edges: new Map(edges.map((edge) => [edge.id, edge])) };
  world.xs = spaced([...boxes.flatMap((b) => [b.x - 15, b.x + b.w + 15, b.x - 27, b.x + b.w + 27]),
    ...between(boxes.flatMap((b) => [b.x, b.x + b.w]))].map(Math.round));
  world.ys = spaced([...boxes.flatMap((b) => [b.y - 15, b.y + b.h + 15, b.y - 27, b.y + b.h + 27, b.y - 39, b.y + b.h + 39]),
    ...between(boxes.flatMap((b) => [b.y, b.y + b.h]))].map(Math.round));

  const routes = {};
  const span = (edge) => {
    const a = world.at.get(edge.from);
    const b = world.at.get(edge.to);
    return Math.abs(a.x - b.x) + Math.abs(a.y - b.y);
  };
  // Short arrows first: they have the least room to go around anything.
  const order = [...edges].sort((a, b) => span(a) - span(b));
  const others = (skip) => {
    const ids = Object.keys(routes).filter((id) => id !== skip);
    world.pieces = ids.flatMap((id) => routePieces(routes[id], id));
    world.ends = ids.flatMap((id) => {
      const [first] = routes[id];
      const last = routes[id].at(-1);
      return [{ x: first[0], y: first[1], into: false }, { x: last[0], y: last[1], into: true }];
    });
  };
  for (const edge of order) if (keep[edge.id]) routes[edge.id] = keep[edge.id];
  const free = order.filter((edge) => !keep[edge.id]);
  for (const edge of free) { others(null); routes[edge.id] = findRoute(edge, world); }
  let captions = {};
  if (quick) {
    others(null);
    captions = placeCaptions(caps, world);
  } else {
    // The names and the arrows make room for each other, so they are settled in turns.
    for (let round = 0; round < 3; round += 1) {
      others(null);
      captions = placeCaptions(caps, world);
      world.names = [...marks, ...Object.values(captions)];
      for (const edge of free) { others(edge.id); routes[edge.id] = findRoute(edge, world); }
    }
    others(null);
    captions = placeCaptions(caps, world);
  }
  return { routes, caps: captions, labels: placeLabels(edges, routes, Object.values(captions), world) };
}

/** An SVG path along the points, with rounded corners. */
export function routePath(points) {
  return points.map((q, index) => {
    if (index === 0) return `M${q[0]} ${q[1]}`;
    if (index === points.length - 1) return `L${q[0]} ${q[1]}`;
    const a = points[index - 1];
    const b = points[index + 1];
    const radius = Math.min(CORNER, Math.hypot(q[0] - a[0], q[1] - a[1]) / 2, Math.hypot(b[0] - q[0], b[1] - q[1]) / 2);
    const towards = (target) => {
      const length = Math.hypot(target[0] - q[0], target[1] - q[1]) || 1;
      return [q[0] + (target[0] - q[0]) / length * radius, q[1] + (target[1] - q[1]) / length * radius];
    };
    const s = towards(a);
    const t = towards(b);
    return `L${s[0]} ${s[1]}Q${q[0]} ${q[1]} ${t[0]} ${t[1]}`;
  }).join('');
}

/** The route without the last `by` units, so an arrowhead stops before the ring of a port. */
export function shortenRoute(points, by) {
  const [a, b] = points.slice(-2);
  return [...points.slice(0, -1), [b[0] - Math.sign(b[0] - a[0]) * by, b[1] - Math.sign(b[1] - a[1]) * by]];
}
