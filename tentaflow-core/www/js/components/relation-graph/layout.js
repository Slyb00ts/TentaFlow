// ============ File: layout.js - Barnes-Hut force layout for relation graphs ============

const MAX_DEPTH = 24;
const MAX_TICKS = 160;

// Child slots contain 0 (empty), an internal cell, or -(body + 1). The
// fixed depth bounds work and stack space even for coincident coordinates.
class BarnesHut {
  constructor(count) {
    const capacity = count * 4 + MAX_DEPTH;
    this.children = new Int32Array(4 * capacity);
    this.width = new Float32Array(capacity);
    this.mass = new Float32Array(capacity);
    this.leafMass = new Float32Array(count);
    this.cx = new Float32Array(capacity);
    this.cy = new Float32Array(capacity);
    this.stack = new Uint32Array(4 * (MAX_DEPTH + 1));
  }

  build(xy, masses) {
    const { children, width, mass, leafMass, cx, cy } = this;
    leafMass.set(masses);
    let x = Infinity, y = Infinity, right = -Infinity, bottom = -Infinity;
    for (let j = 0; j < xy.length; j += 2) {
      x = Math.min(x, xy[j]);
      y = Math.min(y, xy[j + 1]);
      right = Math.max(right, xy[j]);
      bottom = Math.max(bottom, xy[j + 1]);
    }
    let count = 1;
    width[0] = Math.max(right - x, bottom - y) + 1;
    children.fill(0, 0, 4);
    for (let i = 0; i < masses.length; i++) {
      let left = x, top = y, size = width[0], cell = 0;
      const px = xy[i * 2], py = xy[i * 2 + 1];
      for (let depth = 0; depth < MAX_DEPTH; depth++) {
        const half = size * 0.5;
        let quadrant = 0;
        if (px >= left + half) { quadrant = 1; left += half; }
        if (py >= top + half) { quadrant |= 2; top += half; }
        const slot = cell * 4 + quadrant;
        const child = children[slot];
        if (child === 0) {
          children[slot] = -(i + 1);
          break;
        }
        if (child > 0) {
          cell = child;
        } else {
          // A subpixel cluster needs no deeper split. Its bodies receive
          // a deterministic separation below so they can spread again.
          if (count === width.length || depth === MAX_DEPTH - 1) {
            leafMass[-child - 1] += masses[i];
            break;
          }
          cell = count++;
          width[cell] = half;
          children.fill(0, cell * 4, cell * 4 + 4);
          const j = (-child - 1) * 2;
          const previous = (xy[j] >= left + half * 0.5 ? 1 : 0)
            | (xy[j + 1] >= top + half * 0.5 ? 2 : 0);
          children[cell * 4 + previous] = child;
          children[slot] = cell;
        }
        size = half;
      }
    }
    // Children have larger indices than their parents, so one reverse
    // pass produces all centres of mass without recursion or allocation.
    for (let cell = count - 1; cell >= 0; cell--) {
      let m = 0, sx = 0, sy = 0;
      for (let k = cell * 4; k < cell * 4 + 4; k++) {
        const c = children[k];
        if (c === 0) continue;
        const i = -c - 1;
        const w = c > 0 ? mass[c] : leafMass[i];
        m += w;
        sx += w * (c > 0 ? cx[c] : xy[i * 2]);
        sy += w * (c > 0 ? cy[c] : xy[i * 2 + 1]);
      }
      cx[cell] = sx / m;
      cy[cell] = sy / m;
      mass[cell] = m;
    }
  }

  repel(i, xy, velocity, alpha) {
    const { children, width, mass, leafMass, cx, cy, stack } = this;
    const px = xy[i * 2], py = xy[i * 2 + 1];
    let ax = 0, ay = 0, top = 1;
    stack[0] = 0;
    while (top > 0) {
      const cell = stack[--top];
      let dx = px - cx[cell], dy = py - cy[cell];
      let d2 = dx * dx + dy * dy;
      if (width[cell] * width[cell] < 0.85 * d2) {
        const gain = mass[cell] / Math.max(12, d2);
        ax += dx * gain;
        ay += dy * gain;
        continue;
      }
      for (let k = cell * 4; k < cell * 4 + 4; k++) {
        const c = children[k];
        if (c >= 0) {
          if (c !== 0) stack[top++] = c;
          continue;
        }
        const j = -c - 1;
        if (i === j) continue;
        dx = px - xy[j * 2];
        dy = py - xy[j * 2 + 1];
        d2 = dx * dx + dy * dy;
        if (d2 < 0.001) {
          const angle = (i - j) * 2.399963229728653;
          dx = Math.cos(angle);
          dy = Math.sin(angle);
        }
        const gain = leafMass[j] / Math.max(12, d2);
        ax += dx * gain;
        ay += dy * gain;
      }
    }
    velocity[i * 2] += ax * 82 * alpha;
    velocity[i * 2 + 1] += ay * 82 * alpha;
  }
}

export class GraphLayout {
  constructor({ positions, groups, pairs, pinned, warm }) {
    const n = groups.length;
    this.positions = positions;
    this.pinned = pinned;
    this.groups = groups;
    this.pairs = pairs;
    this.active = warm;
    this.velocity = new Float32Array(n * 2);
    this.tree = new BarnesHut(n);
    this.mass = new Float32Array(n);
    this.strength = new Float32Array(pairs.length / 2);
    this.bias = new Float32Array(pairs.length / 2);
    this.length = new Float32Array(pairs.length / 2);
    this.tick = 0;
    const degree = new Uint32Array(n);
    let count = 0;
    for (const endpoint of pairs) degree[endpoint]++;
    for (let i = 0; i < n; i++) {
      this.mass[i] = 1 + 0.45 * Math.sqrt(degree[i]);
      count = Math.max(count, groups[i] + 1);
    }
    this.sizes = new Uint32Array(count);
    this.centers = new Float64Array(count * 2);
    for (const g of groups) this.sizes[g]++;
    for (let e = 0; e < this.strength.length; e++) {
      const a = pairs[e * 2], b = pairs[e * 2 + 1];
      const da = degree[a], db = degree[b];
      const cross = groups[a] !== groups[b];
      this.strength[e] = (cross ? 0.14 : 0.75) / Math.min(da, db);
      this.bias[e] = da / (da + db);
      this.length[e] = (cross ? 136 : 74) + 2 * Math.sqrt(Math.max(da, db));
    }
  }

  step() {
    if (this.tick >= MAX_TICKS) return false;
    const { positions: xy, velocity, groups, centers, sizes, pinned, pairs, active } = this;
    const n = groups.length;
    const alpha = (1 - this.tick / MAX_TICKS) ** 2;
    centers.fill(0);
    for (let i = 0; i < n; i++) {
      const g = 2 * groups[i];
      centers[g] += xy[i * 2];
      centers[g + 1] += xy[i * 2 + 1];
    }
    for (let g = 0; g < sizes.length; g++) {
      centers[g * 2] /= sizes[g];
      centers[g * 2 + 1] /= sizes[g];
    }
    this.tree.build(xy, this.mass);
    for (let i = 0; i < n; i++) {
      if (pinned[i] || !active[i]) continue;
      this.tree.repel(i, xy, velocity, alpha);
      const g = groups[i] * 2;
      const x = xy[i * 2], y = xy[i * 2 + 1];
      velocity[i * 2] += ((centers[g] - x) * 0.043 - x * 0.006) * alpha;
      velocity[i * 2 + 1] += ((centers[g + 1] - y) * 0.043 - y * 0.006) * alpha;
    }
    for (let e = 0; e < this.strength.length; e++) {
      const a = pairs[e * 2], b = pairs[e * 2 + 1];
      if (!active[a] && !active[b]) continue;
      const i = a * 2, j = b * 2;
      const dx = xy[j] + velocity[j] - xy[i] - velocity[i];
      const dy = xy[j + 1] + velocity[j + 1] - xy[i + 1] - velocity[i + 1];
      const distance = Math.sqrt(dx * dx + dy * dy) || 1;
      const pull = (1 - this.length[e] / distance) * this.strength[e] * alpha;
      const gainA = pull * (1 - this.bias[e]);
      const gainB = pull * this.bias[e];
      if (active[a] && !pinned[a]) {
        velocity[i] += dx * gainA;
        velocity[i + 1] += dy * gainA;
      }
      if (active[b] && !pinned[b]) {
        velocity[j] -= dx * gainB;
        velocity[j + 1] -= dy * gainB;
      }
    }
    let movement = 0;
    let moving = 0;
    for (let i = 0; i < xy.length; i++) {
      if (pinned[i >> 1] || !active[i >> 1]) continue;
      const delta = Math.min(70, Math.max(-70, velocity[i] * 0.61));
      velocity[i] = delta;
      xy[i] += delta;
      movement += Math.abs(delta);
      moving++;
    }
    this.tick++;
    return this.tick < MAX_TICKS && moving > 0 && (this.tick < 16 || movement / moving > 0.012);
  }
}
