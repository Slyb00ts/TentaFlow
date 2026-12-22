// ============ File: edge-routing.js - the way each cable of a flow takes between the blocks ============
//
// Cables are drawn under the blocks, so one that runs across a foreign block
// disappears behind it and cannot be followed. A cable keeps its curve as long as
// that curve is clear of every block and loop label; otherwise it goes round them
// in straight runs with rounded corners: a shortest path over the lines that lie
// a lane's width away from the obstacles, where a turn, a crossing and a run on
// top of another cable cost extra.

import { segmentHitsRect } from './label-layout.js';

// The nearest a cable passes to a block: the port dots stand 8 px out of its sides,
// while its top and bottom, like a loop label, are plain edges.
const SIDE_MARGIN = 8;
const EDGE_MARGIN = 5;
// The first lane beside a block leaves room for the "loop" badge that sits on the cable.
const FIRST_LANE = 16;
const LANE = 12;
const LANES = 4;
// Grid lines closer than this are one lane.
const LINE_GAP = 6;
const CORNER = 12;
const TURN_COST = 40;
const CROSSING_COST = 30;
// Keeps the cable that closes a loop inside its frame and other cables out of it.
const FRAME_CROSSING_COST = 40;
// Costs of a pixel, against 1 in the open. A path always exists: where blocks
// overlap, the cable crosses as little of them as it can.
const SHARED_LANE = 6;
const ALONG_FRAME = 3;
const CLOSE_TO_BLOCK = 2.5;
const NEAR_BLOCK = 12;
const INSIDE_BLOCK = 60;
// Taken off the cost of a pixel on the lane of a cable that starts or ends in the same port:
// enough to choose it among equal ways, so that such cables run as one.
const JOINED_LANE = 0.02;

const reach = (from, to) => Math.max(40, Math.abs(to.x - from.x) * 0.5);

/** The curve between two ports: out of the first to the right, into the second from the left. */
export function curvePath(from, to) {
  const dx = reach(from, to);
  return `M ${from.x} ${from.y} C ${from.x + dx} ${from.y}, ${to.x - dx} ${to.y}, ${to.x} ${to.y}`;
}

function curvePoint(from, to, t) {
  const dx = reach(from, to);
  const u = 1 - t;
  const [a, b, c, d] = [u * u * u, 3 * u * u * t, 3 * u * t * t, t * t * t];
  return {
    x: a * from.x + b * (from.x + dx) + c * (to.x - dx) + d * to.x,
    y: a * from.y + b * from.y + c * to.y + d * to.y,
  };
}

const inflate = (rect, x, y = x) => ({ left: rect.left - x, top: rect.top - y, right: rect.right + x, bottom: rect.bottom + y });
const surroundings = (rect) => inflate(rect, rect.id === undefined ? EDGE_MARGIN : SIDE_MARGIN, EDGE_MARGIN);

function curveIsClear({ from, to }, obstacles) {
  const rects = obstacles.map((rect) => {
    const box = surroundings(rect);
    // On the side of its own port the curve touches the block; everywhere else it keeps off it too.
    if (rect.id === from.node) box.right = rect.right - 1;
    if (rect.id === to.node) box.left = rect.left + 1;
    return box;
  });
  const steps = Math.min(64, Math.max(8, Math.ceil((Math.abs(to.x - from.x) + Math.abs(to.y - from.y)) / 24)));
  let last = from;
  for (let i = 1; i <= steps; i += 1) {
    const next = curvePoint(from, to, i / steps);
    if (rects.some((rect) => segmentHitsRect(last.x, last.y, next.x, next.y, rect))) return false;
    last = next;
  }
  return true;
}

// The free way straight out of a port: half of it when another block stands close.
function stubLength(port, direction, obstacles) {
  let free = Infinity;
  for (const rect of obstacles) {
    if (rect.id === port.node || port.y < rect.top || port.y > rect.bottom) continue;
    const distance = direction > 0 ? rect.left - port.x : port.x - rect.right;
    if (distance > 0) free = Math.min(free, distance);
  }
  return Math.min(FIRST_LANE, free / 2);
}

// Ascending grid lines; one that nearly coincides with its neighbour is dropped, a required one never.
function gridLines(required, optional) {
  const lines = [...new Set(required)].sort((a, b) => a - b);
  const taken = [...lines];
  for (const value of [...new Set(optional)].sort((a, b) => a - b)) {
    const at = lowerBound(taken, value);
    if (taken[at] - value < LINE_GAP || value - taken[at - 1] < LINE_GAP) continue;
    taken.splice(at, 0, value);
  }
  return Float64Array.from(taken);
}

/** Index of the first line that is not below `value`. */
function lowerBound(lines, value) {
  let low = 0; let high = lines.length;
  while (low < high) {
    const middle = (low + high) >> 1;
    if (lines[middle] < value) low = middle + 1; else high = middle;
  }
  return low;
}

// The lanes beside every obstacle on one axis, and the middle of each gap too narrow to hold a lane.
function laneLines(obstacles, near, far, crossNear, crossFar) {
  const lines = [];
  for (const rect of obstacles) {
    for (let lane = 0; lane < LANES; lane += 1) {
      const offset = FIRST_LANE + lane * LANE;
      lines.push(rect[near] - offset, rect[far] + offset);
    }
    for (const other of obstacles) {
      const gap = other[near] - rect[far];
      if (gap > 0 && gap < FIRST_LANE * 2 && other[crossNear] < rect[crossFar] + FIRST_LANE * 2 && rect[crossNear] < other[crossFar] + FIRST_LANE * 2) lines.push(rect[far] + gap / 2);
    }
  }
  return lines;
}

/**
 * The grid the cables run on. A step to the right from (column, row) has the index
 * of that point in the `across` arrays, a step down the same index in `down`.
 */
class Grid {
  constructor(xs, ys, obstacles, frames) {
    this.xs = xs;
    this.ys = ys;
    this.width = xs.length;
    const size = xs.length * ys.length;
    this.across = new Float32Array(size).fill(1);
    this.down = new Float32Array(size).fill(1);
    for (const frame of frames) {
      for (const y of [frame.top, frame.bottom]) this._raise(this.across, 'x', frame.left, frame.right, y - SIDE_MARGIN, y + SIDE_MARGIN, ALONG_FRAME);
      for (const x of [frame.left, frame.right]) this._raise(this.down, 'y', frame.top, frame.bottom, x - SIDE_MARGIN, x + SIDE_MARGIN, ALONG_FRAME);
    }
    for (const [boxes, cost] of [[obstacles.filter(({ id }) => id !== undefined).map((rect) => inflate(rect, FIRST_LANE - 2)), CLOSE_TO_BLOCK], [obstacles.map(surroundings), NEAR_BLOCK], [obstacles, INSIDE_BLOCK]]) {
      for (const box of boxes) {
        this._raise(this.across, 'x', box.left, box.right, box.top, box.bottom, cost);
        this._raise(this.down, 'y', box.top, box.bottom, box.left, box.right, cost);
      }
    }
    this.frames = frames.map(({ left, top, right, bottom }) => [
      { x: left, y: top }, { x: right, y: top }, { x: right, y: bottom }, { x: left, y: bottom }, { x: left, y: top },
    ]);
    this.shareAcross = new Float32Array(size);
    this.shareDown = new Float32Array(size);
    this.crossAcross = new Float32Array(size);
    this.crossDown = new Float32Array(size);
    this.costs = new Float64Array(size * 2);
    this.previous = new Int32Array(size * 2);
    this.settled = new Uint8Array(size * 2);
  }

  // Calls `visit` with every step along `axis` that overlaps (from, to) on a line strictly between low and high.
  _steps(axis, from, to, low, high, visit) {
    const along = axis === 'x' ? this.xs : this.ys;
    const lines = axis === 'x' ? this.ys : this.xs;
    const first = Math.max(0, lowerBound(along, from) - 1);
    for (let line = lowerBound(lines, low); line < lines.length && lines[line] < high; line += 1) {
      if (lines[line] <= low) continue;
      for (let step = first; step < along.length - 1 && along[step] < to; step += 1) {
        if (along[step + 1] <= from) continue;
        visit(axis === 'x' ? line * this.width + step : step * this.width + line);
      }
    }
  }

  _raise(costs, axis, from, to, low, high, cost) {
    this._steps(axis, from, to, low, high, (index) => { costs[index] = Math.max(costs[index], cost); });
  }

  /** Marks where the drawn cables run: the next one keeps off the `others` and joins the `joined`. */
  occupy(others, joined) {
    for (const list of [this.shareAcross, this.shareDown, this.crossAcross, this.crossDown]) list.fill(0);
    const mark = ({ level, line, from, to }, spread, cost) => {
      const share = level ? this.shareAcross : this.shareDown;
      this._steps(level ? 'x' : 'y', from, to, line - spread, line + spread, (index) => { share[index] = cost; });
    };
    for (const points of joined) this._eachRun(points, (run) => mark(run, 1, -JOINED_LANE));
    for (const points of others) {
      this._eachRun(points, (run) => {
        mark(run, LANE - 2, SHARED_LANE);
        this._charge(run, CROSSING_COST);
      });
    }
    for (const frame of this.frames) this._eachRun(frame, (run) => this._charge(run, FRAME_CROSSING_COST));
  }

  // The straight runs of a cable or a frame: the axis, the line they lie on and their two ends.
  _eachRun(points, visit) {
    for (let i = 1; i < points.length; i += 1) {
      const a = points[i - 1]; const b = points[i];
      const level = a.y === b.y;
      const [from, to] = level ? [a.x, b.x] : [a.y, b.y];
      visit({ level, line: level ? a.y : a.x, from: Math.min(from, to), to: Math.max(from, to) });
    }
  }

  // Adds a cost to every step that crosses the run.
  _charge({ level, line, from, to }, cost) {
    const costs = level ? this.crossDown : this.crossAcross;
    const along = level ? this.ys : this.xs;
    const others = level ? this.xs : this.ys;
    const next = lowerBound(along, line);
    const step = along[next] === line ? next : next - 1;
    if (step < 0 || step >= along.length - 1) return;
    for (let other = lowerBound(others, from); other < others.length && others[other] <= to; other += 1) {
      costs[level ? step * this.width + other : other * this.width + step] += cost;
    }
  }

  /**
   * The cheapest way from `start` to `end` (both on grid lines), leaving to the
   * right and arriving from the left. A state is a grid point and the axis of the
   * last step: `point * 2`, plus one when it was vertical.
   */
  find(start, end) {
    const { xs, ys, width, costs, previous, settled } = this;
    const pointAt = ({ x, y }) => lowerBound(ys, y) * width + lowerBound(xs, x);
    const source = pointAt(start) * 2;
    const target = pointAt(end) * 2;
    const [targetColumn, targetRow] = [(target >> 1) % width, Math.floor((target >> 1) / width)];
    costs.fill(Infinity);
    previous.fill(-1);
    settled.fill(0);
    const queue = new Queue();
    // `ahead` never exceeds what is left to pay: the distance and the turns that cannot be avoided.
    const reachState = (state, column, row, cost, from) => {
      if (cost >= costs[state]) return;
      costs[state] = cost;
      previous[state] = from;
      const turns = state & 1 ? (column <= targetColumn ? 1 : 3) : (row === targetRow && column <= targetColumn ? 0 : 2);
      const ahead = (Math.abs(xs[column] - end.x) + Math.abs(ys[row] - end.y)) * (1 - JOINED_LANE) + turns * TURN_COST;
      queue.push(state, cost + ahead);
    };
    reachState(source, (source >> 1) % width, Math.floor((source >> 1) / width), 0, -1);
    while (queue.size) {
      const state = queue.pop();
      if (settled[state]) continue;
      settled[state] = 1;
      if (state === target) break;
      const vertical = state & 1;
      const point = state >> 1;
      const column = point % width;
      const row = (point - column) / width;
      const level = costs[state] + (vertical ? TURN_COST : 0);
      const upright = costs[state] + (vertical ? 0 : TURN_COST);
      const across = (step, length) => level + length * (this.across[step] + this.shareAcross[step]) + this.crossAcross[step];
      const down = (step, length) => upright + length * (this.down[step] + this.shareDown[step]) + this.crossDown[step];
      // Out of the start and into the end a cable only runs to the right: the other way it would double back on itself.
      if (column < width - 1) reachState(state - vertical + 2, column + 1, row, across(point, xs[column + 1] - xs[column]), state);
      if (column > 0 && state !== source && state - vertical - 2 !== target) reachState(state - vertical - 2, column - 1, row, across(point - 1, xs[column] - xs[column - 1]), state);
      if (row < ys.length - 1) reachState((point + width) * 2 + 1, column, row + 1, down(point, ys[row + 1] - ys[row]), state);
      if (row > 0) reachState((point - width) * 2 + 1, column, row - 1, down(point - width, ys[row] - ys[row - 1]), state);
      // Arrived from above or below: the turn into the port is still to be paid.
      if (vertical && state - 1 === target) reachState(target, column, row, costs[state] + TURN_COST, state);
    }
    const points = [];
    for (let state = target; state >= 0; state = previous[state]) {
      const point = state >> 1;
      points.push({ x: xs[point % width], y: ys[Math.floor(point / width)] });
    }
    return points.reverse();
  }
}

/** A binary heap of states by estimated cost. */
class Queue {
  constructor() { this.states = []; this.keys = []; }

  get size() { return this.states.length; }

  push(state, key) {
    const { states, keys } = this;
    let at = states.length;
    while (at > 0) {
      const parent = (at - 1) >> 1;
      if (keys[parent] <= key) break;
      states[at] = states[parent]; keys[at] = keys[parent];
      at = parent;
    }
    states[at] = state; keys[at] = key;
  }

  pop() {
    const { states, keys } = this;
    const top = states[0];
    const state = states.pop(); const key = keys.pop();
    const { length } = states;
    if (length) {
      let at = 0;
      for (;;) {
        let child = at * 2 + 1;
        if (child >= length) break;
        if (child + 1 < length && keys[child + 1] < keys[child]) child += 1;
        if (keys[child] >= key) break;
        states[at] = states[child]; keys[at] = keys[child];
        at = child;
      }
      states[at] = state; keys[at] = key;
    }
    return top;
  }
}

// Only the ends and the corners.
function corners(points) {
  const kept = [];
  for (const point of points) {
    const last = kept[kept.length - 1];
    if (last && last.x === point.x && last.y === point.y) continue;
    const before = kept[kept.length - 2];
    if (before && ((before.x === last.x && last.x === point.x) || (before.y === last.y && last.y === point.y))) kept.pop();
    kept.push(point);
  }
  return kept;
}

function roundedPath(points) {
  let d = `M ${points[0].x} ${points[0].y}`;
  for (let i = 1; i < points.length - 1; i += 1) {
    const [before, corner, after] = [points[i - 1], points[i], points[i + 1]];
    const length = (a, b) => Math.abs(a.x - b.x) + Math.abs(a.y - b.y);
    const radius = Math.min(CORNER, length(before, corner) / 2, length(corner, after) / 2);
    const towards = (other) => `${corner.x + Math.sign(other.x - corner.x) * radius} ${corner.y + Math.sign(other.y - corner.y) * radius}`;
    d += ` L ${towards(before)} Q ${corner.x} ${corner.y}, ${towards(after)}`;
  }
  const end = points[points.length - 1];
  return `${d} L ${end.x} ${end.y}`;
}

// The middle of the longest run: a badge there never sits on a corner.
function middleOf(points) {
  let best = null; let longest = -1;
  for (let i = 1; i < points.length; i += 1) {
    const a = points[i - 1]; const b = points[i];
    const length = Math.abs(a.x - b.x) + Math.abs(a.y - b.y);
    if (length > longest) { longest = length; best = { x: (a.x + b.x) / 2, y: (a.y + b.y) / 2 }; }
  }
  return best;
}

// Cables of one port may share a lane, since they part or meet there anyway; the
// dashed one that closes a loop stays apart from the others.
function joins(a, b) {
  const samePort = (left, right) => left.node === right.node && left.port === right.port;
  return a.kind === b.kind && (samePort(a.from, b.from) || samePort(a.to, b.to));
}

// Whether a route found earlier still joins the same two places without touching a block.
function stillFits(points, { from, to }, obstacles) {
  const end = points[points.length - 1];
  if (points[0].x !== from.x || points[0].y !== from.y || end.x !== to.x || end.y !== to.y) return false;
  // The first and the last run touch the cable's own blocks at the port.
  return points.every((point, i) => i === 0 || obstacles.every((rect) => (i === 1 && rect.id === from.node) || (i === points.length - 1 && rect.id === to.node)
    || !segmentHitsRect(points[i - 1].x, points[i - 1].y, point.x, point.y, surroundings(rect))));
}

/**
 * Routes the cables of a flow.
 *
 * `obstacles`: blocks (with `id`) and loop labels as { left, top, right, bottom }.
 * `frames`: loop frames, which a cable may cross but should not run along.
 * `cables`: { id, kind, from: { node, port, x, y }, to: { node, port, x, y } }.
 *
 * Returns a Map from cable id to { d, middle, points }: the SVG path, the place of
 * its badge or button, and the corners of a cable that goes round something
 * (null for one drawn as a curve).
 *
 * `earlier`: routes to hold on to while a block is being dragged. Only the cables it
 * pulls along or pushes away find a new way then, so the rest of the drawing stands
 * still and every move costs little.
 */
export function routeCables({ obstacles, frames, cables }, earlier = null) {
  const routes = new Map();
  const detours = [];
  const drawn = [];
  for (const cable of cables) {
    const { id, from, to } = cable;
    const held = earlier?.get(id);
    if (held?.points && stillFits(held.points, cable, obstacles)) {
      routes.set(id, held);
      drawn.push({ cable, points: held.points });
    } else if (curveIsClear(cable, obstacles)) {
      routes.set(id, { d: curvePath(from, to), middle: curvePoint(from, to, 0.5), points: null });
      const half = (from.x + to.x) / 2;
      drawn.push({ cable, points: corners([from, { x: half, y: from.y }, { x: half, y: to.y }, to]) });
    } else {
      const start = { x: from.x + stubLength(from, 1, obstacles), y: from.y };
      const end = { x: to.x - stubLength(to, -1, obstacles), y: to.y };
      detours.push({ cable, start, end, distance: Math.abs(start.x - end.x) + Math.abs(start.y - end.y) });
    }
  }
  if (!detours.length) return routes;

  const ends = detours.flatMap(({ start, end }) => [start, end]);
  const around = frames.map((frame) => inflate(frame, LANE));
  const grid = new Grid(
    gridLines(ends.map((point) => point.x), [...laneLines(obstacles, 'left', 'right', 'top', 'bottom'), ...around.flatMap((frame) => [frame.left, frame.right])]),
    gridLines(ends.map((point) => point.y), [...laneLines(obstacles, 'top', 'bottom', 'left', 'right'), ...around.flatMap((frame) => [frame.top, frame.bottom])]),
    obstacles,
    frames,
  );
  // Short cables first: they get the lanes next to the blocks they join.
  for (const { cable, start, end } of detours.sort((a, b) => a.distance - b.distance)) {
    const { id, from, to } = cable;
    const joined = drawn.filter(({ cable: other }) => joins(other, cable));
    grid.occupy(drawn.filter((other) => !joined.includes(other)).map(({ points }) => points), joined.map(({ points }) => points));
    const points = corners([from, ...grid.find(start, end), to]);
    drawn.push({ cable, points });
    routes.set(id, { d: roundedPath(points), middle: middleOf(points), points });
  }
  return routes;
}
